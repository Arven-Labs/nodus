//! `nodusctl history undo <n>` de uma adoção ou ligação de dotfile (ADRs 0023 e 0025). Desfazer uma
//! adoção troca o symlink do HOME por uma cópia do conteúdo atual da pasta-fonte; desfazer uma
//! ligação remove só o symlink. A pasta-fonte não é alterada nos dois casos. Tudo o que pode ser recusado é
//! recusado **antes** da pergunta. O histórico não é assinado (T5): `path` e `dir` vêm dele e são
//! revalidados pelo core (contra o HOME real) e aqui (contra o texto cru do `$HOME`). A troca é atômica: cópia para um temporário ao lado do symlink, conferida
//! byte a byte, e `rename` por cima.

use crate::CaminhoSeguro;
use crate::dotfiles::{check_source_dir_inside, observe};
use crate::dotfiles_adopt::{check_parents_with, snapshot};
use anyhow::{Context, Result, anyhow, bail};
use nodus_core::dotfiles::{
    Observed, UndoAdoptError, UndoAdoptPlan, UndoLinkPlan, plan_undo_adopt, plan_undo_link,
    validate_dir, validate_path,
};
use nodus_core::history::{HistoryEntry, entry_for_dotfile_undo};
use nodus_core::undo::{DotfileKind, select_dotfile_entry};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// O texto da recusa de uma pasta em symlink, no HOME ou na pasta-fonte.
const RECUSA_DE_PASTA: &str = "o nodus só desfaz arquivo que está em pastas comuns";

/// Se a conferência das pastas parou porque uma delas não existe (e não por outro erro).
fn nao_encontrado(erro: &anyhow::Error) -> bool {
    erro.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
}

/// Tudo o que o undo precisa saber, já resolvido pelo `main`.
pub struct Request<'a> {
    /// O HOME real (`canonicalize`), onde o undo observa e desfaz.
    pub home: &'a Path,
    /// O `$HOME` como o ambiente o escreveu (pode ser um symlink). O `dir` do histórico é
    /// revalidado contra `home` (real) e contra este texto: um histórico escrito à mão pode usar
    /// qualquer uma das formas (P-29 a1).
    pub raw_home: &'a Path,
    pub entries: &'a [HistoryEntry],
    /// Número da entrada, como `nodusctl history` mostra (a partir de 1).
    pub n: u32,
    /// A entrada é um terminal: sem ele não há confirmação possível.
    pub interactive: bool,
    pub history_path: &'a Path,
    pub now_unix: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Declined,
    Undone,
}

/// O que vai ser feito, já validado pelo core: restaurar a cópia (desfaz uma adoção) ou remover o
/// symlink (desfaz uma ligação).
enum Plan {
    Restore(UndoAdoptPlan),
    Unlink(UndoLinkPlan),
}

fn render_plan(plan: &Plan) -> String {
    match plan {
        Plan::Restore(plan) => format!(
            "Desfazer a adoção do dotfile: {} ({} bytes, permissão {:o})\n  copiar de: {}\n  trocar o symlink {} por um arquivo comum com esse conteúdo\nA pasta-fonte não é alterada: a cópia continua lá.\n",
            plan.path,
            plan.size,
            plan.mode,
            plan.source.seguro(),
            plan.link.seguro()
        ),
        Plan::Unlink(plan) => format!(
            "Desfazer a ligação do dotfile: {}\n  remover o symlink {} -> {}\nA pasta-fonte não é alterada; as pastas que o link tenha criado no HOME ficam.\n",
            plan.path,
            plan.link.seguro(),
            plan.target.seguro()
        ),
    }
}

/// Só leitura: valida e observa o disco para montar o plano. O histórico não é confiável, então
/// `path` e `dir` são revalidados (aqui e dentro do `plan_*` do core).
fn make_plan(request: &Request, kind: DotfileKind, path: &str, dir: &Path) -> Result<Plan> {
    let context = || format!("dotfile {path:?}");
    validate_path(path).with_context(context)?;
    // O core valida contra `home` (real); a forma crua do HOME também vale para um `dir` escrito à mão.
    validate_dir(request.raw_home, dir)
        .map_err(|e| crate::dotfiles::erro_validate_dir(request.raw_home, e))
        .with_context(context)?;
    // O `dir` do histórico pode ser um atalho: o destino canônico dele é revalidado contra o HOME real
    // (um atalho para `~/.ssh` comum) e contra o destino das pastas de segredo que são symlink
    // (P-29 a4), só o lado "dentro": "contém" (a4b) não vale aqui, porque desfazer não grava na
    // pasta-fonte e o `dir` vem do histórico. Sem a pasta-fonte (apagada) não há o que resolver: desfazer uma ligação só remove o
    // symlink, e a camada de texto acima continua valendo. Outro erro ao resolver o `dir` falha
    // fechado.
    match fs::canonicalize(dir) {
        Ok(resolved) => {
            validate_dir(request.home, &resolved)
                .map_err(|e| crate::dotfiles::erro_validate_dir(request.home, e))
                .with_context(context)?;
            check_source_dir_inside(request.home, request.raw_home, &resolved)
                .with_context(context)?;
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(e) => {
            return Err(e)
                .with_context(|| format!("resolvendo a pasta-fonte {}", dir.seguro()))
                .with_context(context);
        }
    }
    let link = match check_parents_with(request.home, path, RECUSA_DE_PASTA) {
        Ok(()) => observe(request.home, path).unwrap_or(Observed::Missing),
        Err(erro) if nao_encontrado(&erro) => Observed::Missing,
        Err(erro) => return Err(erro).with_context(context),
    };
    // Vale para os dois tipos, com a pasta ou só o arquivo apagado.
    if matches!(link, Observed::Missing) {
        return Err(anyhow!("o caminho no HOME não existe mais")).with_context(context);
    }
    match kind {
        DotfileKind::Adopt => {
            if let Err(erro) = check_parents_with(dir, path, RECUSA_DE_PASTA) {
                // Pasta ausente na fonte é o mesmo que arquivo ausente, como no `link` (P-32).
                let erro = if nao_encontrado(&erro) {
                    UndoAdoptError::SourceMissing.into()
                } else {
                    erro
                };
                return Err(erro).with_context(context);
            }
            let source = observe(dir, path)?;
            let mode = fs::symlink_metadata(dir.join(path))
                .map(|meta| meta.mode())
                .unwrap_or(0);
            plan_undo_adopt(request.home, dir, path, &link, &source, mode)
                .map(Plan::Restore)
                .with_context(context)
        }
        DotfileKind::Link => plan_undo_link(request.home, dir, path, &link)
            .map(Plan::Unlink)
            .with_context(context),
    }
}

/// Valida, mostra o plano, pergunta `Executar? [s/N]`, desfaz (copia de volta ou remove o symlink)
/// e grava o histórico. Sem terminal, recusa.
pub fn undo_dotfile(
    request: &Request,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Outcome> {
    let (entry, kind) = select_dotfile_entry(request.entries, request.n)?;
    let path = entry
        .requested
        .first()
        .context("a entrada não tem caminho")?;
    let dir_text = entry
        .dir
        .as_deref()
        .context("a entrada não tem pasta-fonte")?;
    let plan = make_plan(request, kind, path, Path::new(dir_text))?;

    write!(output, "{}", render_plan(&plan)).context("escrevendo o plano")?;
    if !request.interactive {
        bail!("sem terminal interativo não há como confirmar; nada foi alterado");
    }
    let command = [
        "nodusctl".to_string(),
        "history".to_string(),
        "undo".to_string(),
        request.n.to_string(),
    ];
    let record = entry_for_dotfile_undo(request.n, path, dir_text, &command, request.now_unix);
    // Na adoção o destino ainda é um symlink para a fonte: copiar por cima dele pode esvaziá-la.
    let by_hand = match &plan {
        Plan::Restore(_) => {
            "remova o symlink no HOME e só depois copie para lá o arquivo da pasta-fonte"
        }
        Plan::Unlink(_) => "rode à mão o que o plano acima mostra",
    };
    crate::history::check_before_undo(
        request.history_path,
        std::slice::from_ref(&record),
        by_hand,
        "Nada foi alterado.",
    )?;
    if !crate::apply::confirm(input, output).context("lendo a resposta")? {
        writeln!(output, "Nada foi alterado.").context("escrevendo a saída")?;
        return Ok(Outcome::Declined);
    }

    let (done, summary) = match &plan {
        Plan::Restore(plan) => (
            restore_file(plan),
            format!(
                "Desfeito: {} agora é um arquivo comum (cópia de {}; a pasta-fonte não foi alterada)",
                plan.link.seguro(),
                plan.source.seguro()
            ),
        ),
        Plan::Unlink(plan) => (
            remove_link(plan),
            format!(
                "Desfeito: {} removido (o arquivo na pasta-fonte não foi alterado)",
                plan.link.seguro()
            ),
        ),
    };
    done?;

    // A reversão já aconteceu; se o histórico falhar, o erro diz isso, para o dono não repetir.
    crate::history::append(request.history_path, &record)
        .context("a reversão foi feita (o HOME já mudou), mas não consegui gravar o histórico")?;
    writeln!(output, "{summary}").context("escrevendo a saída")?;
    Ok(Outcome::Undone)
}

/// Remove o symlink do HOME, só se ainda apontar exatamente para a fonte (comparação byte a byte
/// do texto). Nunca segue o link nem toca no alvo.
fn remove_link(plan: &UndoLinkPlan) -> Result<()> {
    let target = fs::read_link(&plan.link)
        .with_context(|| format!("o symlink {} mudou durante a reversão", plan.link.seguro()))?;
    if target.as_os_str() != plan.target.as_os_str() {
        bail!(
            "o symlink {} mudou durante a reversão; nada foi removido",
            plan.link.seguro()
        );
    }
    fs::remove_file(&plan.link).with_context(|| format!("removendo {}", plan.link.seguro()))
}

/// Copia a fonte para um temporário ao lado do symlink, confere, reconfere o symlink e troca por
/// `rename`. Falha antes do `rename` remove só o temporário (`create_new`) e deixa o symlink.
fn restore_file(plan: &UndoAdoptPlan) -> Result<()> {
    let before = snapshot(&plan.source)?;
    if before.size != plan.size {
        bail!(
            "a fonte mudou desde o plano: tem {} bytes, eram {}",
            before.size,
            plan.size
        );
    }
    let mut source =
        File::open(&plan.source).with_context(|| format!("abrindo {}", plan.source.seguro()))?;
    let opened = source.metadata().context("lendo a fonte aberta")?;
    if opened.dev() != before.dev || opened.ino() != before.ino {
        bail!("a fonte mudou: foi trocada enquanto era aberta");
    }
    // No máximo um byte além do plano: uma fonte que cresceu é detectada sem ler tudo.
    let mut data = Vec::new();
    (&mut source)
        .take(plan.size + 1)
        .read_to_end(&mut data)
        .with_context(|| format!("lendo {}", plan.source.seguro()))?;
    if data.len() as u64 != plan.size {
        bail!(
            "a fonte mudou: tem mais de {} bytes, eram {}",
            data.len(),
            plan.size
        );
    }

    let name = plan
        .link
        .file_name()
        .context("caminho sem nome de arquivo")?
        .to_string_lossy();
    let tmp = plan
        .link
        .with_file_name(format!(".{name}.nodus-{}", std::process::id()));
    let out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("criando {}", tmp.seguro()))?;
    // O temporário é nosso (`create_new`): se algo falhar até o `rename`, só ele é removido.
    let outcome = write_verify_swap(plan, out, &data, &tmp);
    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome
}

fn write_verify_swap(plan: &UndoAdoptPlan, mut out: File, data: &[u8], tmp: &Path) -> Result<()> {
    out.write_all(data)
        .with_context(|| format!("gravando {}", tmp.seguro()))?;
    // Permissão exata (fchmod ignora o umask), só os 9 bits que o plano trouxe.
    out.set_permissions(fs::Permissions::from_mode(plan.mode))
        .context("ajustando a permissão da cópia")?;
    out.sync_all().context("gravando a cópia no disco")?;
    drop(out);

    let copied = fs::read(tmp).with_context(|| format!("relendo {}", tmp.seguro()))?;
    if copied != data {
        bail!("a cópia não confere com a fonte; nada foi trocado");
    }

    // O symlink não pode ter mudado desde o plano: só se troca o que o nodus criou.
    let target = fs::read_link(&plan.link)
        .with_context(|| format!("o symlink {} mudou durante a reversão", plan.link.seguro()))?;
    if target != plan.source {
        bail!(
            "o symlink {} mudou durante a reversão; nada foi trocado",
            plan.link.seguro()
        );
    }
    fs::rename(tmp, &plan.link).with_context(|| format!("trocando {}", plan.link.seguro()))
}

#[cfg(test)]
mod tests {
    //! `history undo` de uma adoção de dotfile (ADR 0023), com entrada e saída injetadas. Cada teste
    //! adota um arquivo de verdade (`dotfiles_adopt::adopt`) e depois desfaz.
    use super::*;
    use crate::dotfiles_adopt;
    use crate::testutil::{
        RespondeEEstraga, TmpDir, bytes_das_linhas, confere_causa_sem_teto, confere_recusa,
        historico_com_espaco, linhas_depois_do_enchimento, recusa_do_undo_de_adocao_pelo_teto,
        recusa_do_undo_pelo_teto,
    };
    use nodus_core::history::{Action, HistoryEntry, Manager, entry_from_adopt};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    struct Cenario {
        _tmp: TmpDir,
        home: PathBuf,
        dir: PathBuf,
        history: PathBuf,
    }

    /// Um HOME com `.bashrc` já adotado: o HOME tem o symlink e a pasta-fonte tem o conteúdo.
    fn adotado() -> Cenario {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("dot");
        let state = tmp.path().join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(home.join(".bashrc"), b"alias x=y\n").unwrap();
        fs::set_permissions(home.join(".bashrc"), fs::Permissions::from_mode(0o640)).unwrap();
        let c = Cenario {
            history: state.join("nodus/history.jsonl"),
            _tmp: tmp,
            home,
            dir,
        };
        adotar(&c, ".bashrc");
        c
    }

    fn adotar(c: &Cenario, path: &str) {
        let pedido = dotfiles_adopt::Request {
            home: &c.home,
            dir: &c.dir,
            path,
            interactive: true,
            history_path: &c.history,
            now_unix: 1_700_000_300,
        };
        let resultado = dotfiles_adopt::adopt(&pedido, &mut "s\n".as_bytes(), &mut Vec::new());
        assert_eq!(resultado.unwrap(), dotfiles_adopt::Outcome::Adopted);
    }

    fn historico(c: &Cenario) -> Vec<HistoryEntry> {
        crate::history::read(&c.history).unwrap()
    }

    fn roda_com(
        c: &Cenario,
        entries: &[HistoryEntry],
        n: u32,
        interactive: bool,
        resposta: &str,
    ) -> (Result<Outcome>, String) {
        let pedido = Request {
            home: &c.home,
            raw_home: &c.home,
            entries,
            n,
            interactive,
            history_path: &c.history,
            now_unix: 1_700_000_400,
        };
        let mut saida = Vec::new();
        let resultado = undo_dotfile(&pedido, &mut resposta.as_bytes(), &mut saida);
        (resultado, String::from_utf8(saida).unwrap())
    }

    fn roda(c: &Cenario, n: u32, interactive: bool, resposta: &str) -> (Result<Outcome>, String) {
        roda_com(c, &historico(c), n, interactive, resposta)
    }

    fn continua_symlink(c: &Cenario) {
        assert_eq!(
            fs::read_link(c.home.join(".bashrc")).unwrap(),
            c.dir.join(".bashrc")
        );
        assert_eq!(fs::read(c.dir.join(".bashrc")).unwrap(), b"alias x=y\n");
        assert_eq!(historico(c).len(), 1, "nada novo no histórico");
    }

    #[test]
    fn confirmando_com_s_troca_o_symlink_por_copia_e_mantem_a_fonte() {
        let c = adotado();
        let (resultado, saida) = roda(&c, 1, true, "s\n");

        assert_eq!(resultado.unwrap(), Outcome::Undone);
        let meta = fs::symlink_metadata(c.home.join(".bashrc")).unwrap();
        assert!(meta.file_type().is_file(), "voltou a ser arquivo comum");
        assert_eq!(fs::read(c.home.join(".bashrc")).unwrap(), b"alias x=y\n");
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read(c.dir.join(".bashrc")).unwrap(), b"alias x=y\n");
        assert!(saida.contains("Executar? [s/N]"), "{saida}");
        assert!(saida.contains("Desfeito:"), "{saida}");
    }

    #[test]
    fn grava_uma_linha_v4_remove_ligada_a_adocao() {
        let c = adotado();
        roda(&c, 1, true, "s\n").0.unwrap();

        let h = historico(&c);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].action, Action::Adopt, "a adoção não é editada");
        let e = &h[1];
        assert_eq!(e.version, 4);
        assert_eq!(e.action, Action::Remove);
        assert_eq!(e.manager, Manager::Dotfiles);
        assert_eq!(e.undoes, Some(1));
        assert_eq!(e.requested, [".bashrc"]);
        assert!(e.installed.is_empty());
        assert_eq!(e.still_missing, [".bashrc"]);
        assert_eq!(e.dir.as_deref(), c.dir.to_str());
        assert_eq!(e.at_unix, 1_700_000_400);
    }

    #[test]
    fn o_plano_mostra_caminho_fonte_tamanho_e_o_que_acontece_com_a_fonte() {
        let c = adotado();
        let (_, saida) = roda(&c, 1, true, "n\n");
        assert!(
            saida.contains("Desfazer a adoção do dotfile: .bashrc (10 bytes"),
            "{saida}"
        );
        assert!(
            saida.contains(&format!("copiar de: {}", c.dir.join(".bashrc").display())),
            "{saida}"
        );
        assert!(saida.contains("trocar o symlink"), "{saida}");
        assert!(saida.contains("pasta-fonte não é alterada"), "{saida}");
    }

    #[test]
    fn a_copia_leva_o_conteudo_atual_da_fonte_nao_o_da_adocao() {
        let c = adotado();
        fs::write(c.dir.join(".bashrc"), b"alias x=y\nalias z=w\n").unwrap();
        roda(&c, 1, true, "s\n").0.unwrap();
        assert_eq!(
            fs::read(c.home.join(".bashrc")).unwrap(),
            b"alias x=y\nalias z=w\n"
        );
    }

    #[test]
    fn qualquer_resposta_que_nao_seja_s_ou_sim_nao_altera_nada() {
        for resposta in ["n\n", "\n", "", "talvez\n", "y\n", "ss\n"] {
            let c = adotado();
            let (resultado, saida) = roda(&c, 1, true, resposta);
            assert_eq!(resultado.unwrap(), Outcome::Declined, "{resposta:?}");
            assert!(saida.contains("Nada foi alterado."), "{saida}");
            continua_symlink(&c);
        }
    }

    #[test]
    fn sem_terminal_recusa_depois_de_mostrar_o_plano_e_sem_alterar_nada() {
        let c = adotado();
        let (resultado, saida) = roda(&c, 1, false, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("terminal"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        continua_symlink(&c);
    }

    #[test]
    fn sem_terminal_com_o_historico_cheio_recusa_pelo_terminal() {
        let c = adotado();
        let entradas = historico(&c);
        historico_com_espaco(&c.history, 0);
        let (resultado, saida) = roda_com(&c, &entradas, 1, false, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("terminal"), "{erro}");
        assert!(saida.contains("Desfazer a adoção"), "{saida}");
    }

    #[test]
    fn recusa_se_o_symlink_virou_arquivo_comum_e_nao_toca_nele() {
        let c = adotado();
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        fs::write(c.home.join(".bashrc"), b"editado no HOME\n").unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            "dotfile \".bashrc\": o caminho no HOME não é mais um symlink; o nodus não toca em arquivo comum"
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(
            fs::read(c.home.join(".bashrc")).unwrap(),
            b"editado no HOME\n"
        );
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn recusa_se_o_symlink_aponta_para_outro_lugar() {
        let c = adotado();
        let outro = c.dir.join("outro");
        fs::write(&outro, b"outro\n").unwrap();
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        symlink(&outro, c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(fs::read_link(c.home.join(".bashrc")).unwrap(), outro);
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn recusa_se_o_arquivo_sumiu_do_home() {
        let c = adotado();
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            "dotfile \".bashrc\": o caminho no HOME não existe mais"
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(fs::symlink_metadata(c.home.join(".bashrc")).is_err());
        assert_eq!(historico(&c).len(), 1);
    }

    /// Uma entrada de adoção ou de ligação de `.config/git/config` plantada no histórico.
    fn aninhada(c: &Cenario, ligacao: bool) -> HistoryEntry {
        let dir = c.dir.to_str().unwrap();
        let comando = ["nodusctl".to_string()];
        if ligacao {
            nodus_core::history::entry_from_link(".config/git/config", dir, &comando, 1)
        } else {
            entry_from_adopt(".config/git/config", dir, &comando, 1)
        }
    }

    #[test]
    fn pasta_ausente_no_home_diz_que_o_caminho_nao_existe_mais() {
        // Adoção e ligação; a primeira pasta do caminho ausente, só a segunda, ou só o arquivo. A
        // pasta-fonte também não tem as pastas, e o HOME é conferido antes dela.
        for ligacao in [false, true] {
            for pasta in ["", ".config", ".config/git"] {
                let c = adotado();
                fs::create_dir_all(c.home.join(pasta)).unwrap();
                let (resultado, saida) = roda_com(&c, &[aninhada(&c, ligacao)], 1, true, "s\n");
                assert_eq!(
                    format!("{:#}", resultado.unwrap_err()),
                    "dotfile \".config/git/config\": o caminho no HOME não existe mais",
                    "ligação: {ligacao}, criada: {pasta:?}"
                );
                assert!(!saida.contains("Executar?"), "{saida}");
            }
        }
    }

    // Pasta que deixa listar e não deixa olhar dentro: o erro vem da observação do arquivo.
    #[test]
    fn erro_ao_olhar_o_arquivo_do_home_nao_vira_caminho_inexistente() {
        let c = adotado();
        let pasta = c.home.join("notas");
        fs::create_dir_all(&pasta).unwrap();
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o600)).unwrap();
        let plantada = entry_from_adopt(
            "notas/config",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, _) = roda_com(&c, &[plantada], 1, true, "s\n");
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "lendo {}: Permission denied (os error 13)",
                pasta.join("config").display()
            )
        );
    }

    // Nome longo demais, e não pasta sem permissão: a conferência das pastas de segredo lista o
    // HOME antes e falharia primeiro.
    #[test]
    fn erro_ao_ler_pasta_do_home_nao_vira_caminho_inexistente() {
        let c = adotado();
        let longo = "a".repeat(300);
        let path = format!("{longo}/config");
        let plantada =
            entry_from_adopt(&path, c.dir.to_str().unwrap(), &["nodusctl".to_string()], 1);
        let (resultado, _) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "dotfile {path:?}: lendo {}: File name too long (os error 36)",
                c.home.join(&longo).display()
            )
        );
    }

    #[test]
    fn recusa_se_a_fonte_sumiu_e_deixa_o_symlink() {
        let c = adotado();
        fs::remove_file(c.dir.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("fonte"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn recusa_fonte_acima_de_1_mib() {
        let c = adotado();
        fs::write(c.dir.join(".bashrc"), vec![b'a'; (1 << 20) + 1]).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn recusa_adocao_ja_desfeita_e_nao_grava_de_novo() {
        let c = adotado();
        roda(&c, 1, true, "s\n").0.unwrap();
        // Volta a ser um symlink "certo" para provar que o motivo da recusa é o histórico.
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        symlink(c.dir.join(".bashrc"), c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("desfeita"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(historico(&c).len(), 2);
    }

    #[test]
    fn recusa_entrada_que_nao_e_adocao_e_numero_fora_do_intervalo() {
        let c = adotado();
        roda(&c, 1, true, "s\n").0.unwrap();
        for n in [2, 3, 0] {
            let (resultado, _) = roda(&c, n, true, "s\n");
            assert!(resultado.is_err(), "n={n}");
        }
        assert_eq!(historico(&c).len(), 2);
    }

    #[test]
    fn linha_plantada_com_caminho_de_segredo_nao_escreve_nada() {
        // O histórico não é assinado: mesmo que a entrada chegue (aqui montada em memória, já que a
        // leitura a recusaria), o plano revalida o caminho e o nodus não escreve.
        let c = adotado();
        fs::create_dir_all(c.home.join(".ssh")).unwrap();
        fs::write(c.home.join(".ssh/authorized_keys"), b"chave\n").unwrap();
        let plantada = entry_from_adopt(
            ".ssh/authorized_keys",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(
            fs::read(c.home.join(".ssh/authorized_keys")).unwrap(),
            b"chave\n"
        );
    }

    #[test]
    fn pasta_fonte_do_historico_dentro_de_segredo_e_recusada() {
        let c = adotado();
        let dentro = c.home.join(".ssh/dot");
        fs::create_dir_all(&dentro).unwrap();
        fs::write(dentro.join(".bashrc"), b"x\n").unwrap();
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        symlink(dentro.join(".bashrc"), c.home.join(".bashrc")).unwrap();
        let plantada = entry_from_adopt(
            ".bashrc",
            dentro.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn recusa_se_uma_pasta_do_caminho_e_symlink() {
        let c = adotado();
        // `.config` é um symlink para fora: escrever em `.config/git/config` sairia do HOME (T2).
        let fora = c._tmp.path().join("fora");
        fs::create_dir_all(fora.join("git")).unwrap();
        fs::create_dir_all(c.dir.join(".config/git")).unwrap();
        fs::write(c.dir.join(".config/git/config"), b"cfg\n").unwrap();
        symlink(&fora, c.home.join(".config")).unwrap();
        symlink(c.dir.join(".config/git/config"), fora.join("git/config")).unwrap();
        let plantada = entry_from_adopt(
            ".config/git/config",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_de_pasta_em_symlink(&c.home.join(".config"))
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(fora.join("git/config"))
                .unwrap()
                .is_symlink()
        );
    }

    fn recusa_de_pasta_em_symlink(pasta: &Path) -> String {
        format!(
            "dotfile \".config/git/config\": {} é um symlink; o nodus só desfaz arquivo que está em pastas comuns",
            pasta.display()
        )
    }

    /// Uma adoção de `.config/git/config` plantada no histórico: o HOME tem o symlink, e a
    /// pasta-fonte fica como o teste a preparar.
    fn adocao_aninhada(c: &Cenario) -> HistoryEntry {
        fs::create_dir_all(c.home.join(".config/git")).unwrap();
        symlink(
            c.dir.join(".config/git/config"),
            c.home.join(".config/git/config"),
        )
        .unwrap();
        entry_from_adopt(
            ".config/git/config",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        )
    }

    #[test]
    fn recusa_se_uma_pasta_da_fonte_e_symlink() {
        let c = adotado();
        let plantada = adocao_aninhada(&c);
        let fora = c._tmp.path().join("fora");
        fs::create_dir_all(fora.join("git")).unwrap();
        fs::write(fora.join("git/config"), b"fora\n").unwrap();
        symlink(&fora, c.dir.join(".config")).unwrap();
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_de_pasta_em_symlink(&c.dir.join(".config"))
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".config/git/config"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn pasta_ausente_na_fonte_diz_que_o_arquivo_nao_existe_mais() {
        // A pasta-fonte inteira apagada, ou só uma pasta dentro dela.
        for apagada in ["", ".config", ".config/git"] {
            let c = adotado();
            let plantada = adocao_aninhada(&c);
            if !apagada.is_empty() {
                fs::create_dir_all(c.dir.join(".config/git")).unwrap();
            }
            fs::remove_dir_all(c.dir.join(apagada)).unwrap();
            let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
            assert_eq!(
                format!("{:#}", resultado.unwrap_err()),
                "dotfile \".config/git/config\": o arquivo na pasta-fonte não existe mais",
                "apagada: {apagada:?}"
            );
            assert!(!saida.contains("Executar?"), "{saida}");
            assert!(
                fs::symlink_metadata(c.home.join(".config/git/config"))
                    .unwrap()
                    .is_symlink()
            );
        }
    }

    // A recusa vem de seguir o symlink do HOME, antes de as pastas da fonte serem conferidas.
    #[test]
    fn pasta_ilegivel_na_fonte_nao_diz_que_o_arquivo_nao_existe() {
        let c = adotado();
        let plantada = adocao_aninhada(&c);
        let pasta = c.dir.join(".config");
        fs::create_dir_all(pasta.join("git")).unwrap();
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o000)).unwrap();
        let (resultado, _) = roda_com(&c, &[plantada], 1, true, "s\n");
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "dotfile \".config/git/config\": resolvendo {}: Permission denied (os error 13)",
                c.home.join(".config/git/config").display()
            )
        );
    }

    // Com o symlink do HOME trocado por arquivo comum, nada o segue até a fonte: a pasta ilegível
    // chega à conferência das pastas, e só o "não encontrado" pode virar "não existe mais".
    #[test]
    fn pasta_ilegivel_na_fonte_com_arquivo_comum_no_home_diz_que_nao_conseguiu_ler() {
        let c = adotado();
        let plantada = adocao_aninhada(&c);
        let no_home = c.home.join(".config/git/config");
        fs::remove_file(&no_home).unwrap();
        fs::write(&no_home, b"x").unwrap();
        let pasta = c.dir.join(".config");
        fs::create_dir_all(pasta.join("git")).unwrap();
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o000)).unwrap();
        let (resultado, _) = roda_com(&c, &[plantada], 1, true, "s\n");
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "dotfile \".config/git/config\": lendo {}: Permission denied (os error 13)",
                pasta.join("git").display()
            )
        );
    }

    #[test]
    fn arquivo_no_lugar_de_pasta_da_fonte_diz_que_nao_e_pasta() {
        let c = adotado();
        let plantada = adocao_aninhada(&c);
        let pasta = c.dir.join(".config");
        fs::write(&pasta, b"x").unwrap();
        let (resultado, _) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "dotfile \".config/git/config\": {} não é uma pasta",
                pasta.display()
            )
        );
    }

    #[test]
    fn nao_deixa_temporario_para_tras_depois_de_desfazer() {
        let c = adotado();
        roda(&c, 1, true, "s\n").0.unwrap();
        let nomes: Vec<String> = fs::read_dir(&c.home)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(nomes, [".bashrc"], "{nomes:?}");
    }

    // ---- desfazer uma ligação (ADR 0025) ----

    /// Uma máquina nova: o HOME está vazio e a pasta-fonte tem os arquivos. A ligação é feita de
    /// verdade por `dotfiles_link::link`, então a entrada 1 do histórico é um `link`.
    fn ligado(path: &str) -> Cenario {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("dot");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(dir.join(".config/git")).unwrap();
        fs::write(dir.join(".bashrc"), b"alias x=y\n").unwrap();
        fs::write(dir.join(".config/git/config"), b"[user]\n").unwrap();
        let c = Cenario {
            history: tmp.path().join("state/nodus/history.jsonl"),
            _tmp: tmp,
            home,
            dir,
        };
        let pedido = crate::dotfiles_link::Request {
            home: &c.home,
            dir: &c.dir,
            path,
            interactive: true,
            history_path: &c.history,
            now_unix: 1_700_000_500,
        };
        let resultado = crate::dotfiles_link::link(&pedido, &mut "s\n".as_bytes(), &mut Vec::new());
        assert_eq!(resultado.unwrap(), crate::dotfiles_link::Outcome::Linked);
        c
    }

    fn continua_ligado(c: &Cenario, path: &str) {
        assert_eq!(
            fs::read_link(c.home.join(path)).unwrap(),
            c.dir.join(path),
            "o symlink devia continuar"
        );
        assert_eq!(historico(c).len(), 1, "nada novo no histórico");
    }

    fn fonte_continua(c: &Cenario, path: &str, conteudo: &[u8]) {
        let meta = fs::symlink_metadata(c.dir.join(path)).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(fs::read(c.dir.join(path)).unwrap(), conteudo);
    }

    #[test]
    fn desfazer_a_ligacao_com_s_remove_so_o_symlink_e_mantem_a_fonte() {
        let c = ligado(".bashrc");
        let (resultado, saida) = roda(&c, 1, true, "s\n");

        assert_eq!(resultado.unwrap(), Outcome::Undone);
        assert!(fs::symlink_metadata(c.home.join(".bashrc")).is_err());
        fonte_continua(&c, ".bashrc", b"alias x=y\n");
        assert!(saida.contains("Executar? [s/N]"), "{saida}");
        assert!(saida.contains("Desfeito:"), "{saida}");
    }

    #[test]
    fn grava_a_mesma_linha_v4_remove_do_undo_da_adocao() {
        let c = ligado(".bashrc");
        roda(&c, 1, true, "s\n").0.unwrap();

        let h = historico(&c);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].action, Action::Link, "a ligação não é editada");
        let e = &h[1];
        assert_eq!(e.version, 4);
        assert_eq!(e.action, Action::Remove);
        assert_eq!(e.manager, Manager::Dotfiles);
        assert_eq!(e.undoes, Some(1));
        assert_eq!(e.requested, [".bashrc"]);
        assert!(e.installed.is_empty());
        assert_eq!(e.still_missing, [".bashrc"]);
        assert_eq!(e.dir.as_deref(), c.dir.to_str());
        assert_eq!(e.at_unix, 1_700_000_400);
    }

    #[test]
    fn o_plano_da_ligacao_mostra_o_symlink_o_alvo_e_que_a_fonte_nao_muda() {
        let c = ligado(".bashrc");
        let (_, saida) = roda(&c, 1, true, "n\n");
        assert!(
            saida.contains("Desfazer a ligação do dotfile: .bashrc"),
            "{saida}"
        );
        assert!(
            saida.contains(&format!(
                "remover o symlink {} -> {}",
                c.home.join(".bashrc").display(),
                c.dir.join(".bashrc").display()
            )),
            "{saida}"
        );
        assert!(saida.contains("pasta-fonte não é alterada"), "{saida}");
        // não é o plano de restaurar cópia
        assert!(!saida.contains("copiar de:"), "{saida}");
    }

    #[test]
    fn as_pastas_criadas_pelo_link_ficam() {
        let c = ligado(".config/git/config");
        roda(&c, 1, true, "s\n").0.unwrap();

        assert!(fs::symlink_metadata(c.home.join(".config/git/config")).is_err());
        assert!(c.home.join(".config/git").is_dir());
        assert!(c.home.join(".config").is_dir());
        fonte_continua(&c, ".config/git/config", b"[user]\n");
    }

    #[test]
    fn desfazer_a_ligacao_nao_toca_em_outro_arquivo_do_home() {
        let c = ligado(".bashrc");
        fs::write(c.home.join(".profile"), b"meu\n").unwrap();
        roda(&c, 1, true, "s\n").0.unwrap();
        assert_eq!(fs::read(c.home.join(".profile")).unwrap(), b"meu\n");
    }

    #[test]
    fn ligacao_qualquer_resposta_que_nao_seja_s_ou_sim_nao_altera_nada() {
        for resposta in ["n\n", "\n", "", "talvez\n", "y\n", "ss\n"] {
            let c = ligado(".bashrc");
            let (resultado, saida) = roda(&c, 1, true, resposta);
            assert_eq!(resultado.unwrap(), Outcome::Declined, "{resposta:?}");
            assert!(saida.contains("Nada foi alterado."), "{saida}");
            continua_ligado(&c, ".bashrc");
        }
    }

    #[test]
    fn ligacao_sem_terminal_recusa_depois_do_plano_e_sem_alterar_nada() {
        let c = ligado(".bashrc");
        let (resultado, saida) = roda(&c, 1, false, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("terminal"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        continua_ligado(&c, ".bashrc");
    }

    #[test]
    fn ligacao_recusa_se_o_caminho_virou_arquivo_comum_e_nao_toca_nele() {
        let c = ligado(".bashrc");
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        fs::write(c.home.join(".bashrc"), b"editado no HOME\n").unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            "dotfile \".bashrc\": o caminho no HOME não é um symlink; o nodus só remove o que o `link` criou"
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(
            fs::read(c.home.join(".bashrc")).unwrap(),
            b"editado no HOME\n"
        );
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn ligacao_recusa_se_o_caminho_sumiu() {
        let c = ligado(".bashrc");
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            "dotfile \".bashrc\": o caminho no HOME não existe mais"
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn ligacao_recusa_se_o_symlink_aponta_para_outro_lugar() {
        let c = ligado(".bashrc");
        let outro = c.dir.join("outro");
        fs::write(&outro, b"outro\n").unwrap();
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        symlink(&outro, c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(fs::read_link(c.home.join(".bashrc")).unwrap(), outro);
        assert_eq!(fs::read(&outro).unwrap(), b"outro\n");
        assert_eq!(historico(&c).len(), 1);
    }

    #[test]
    fn ligacao_recusa_alvo_com_barra_final_porque_o_texto_nao_e_o_que_o_nodus_gravou() {
        let c = ligado(".bashrc");
        let com_barra = format!("{}/", c.dir.join(".bashrc").display());
        fs::remove_file(c.home.join(".bashrc")).unwrap();
        symlink(&com_barra, c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn ligacao_ja_desfeita_recusa_e_nao_grava_de_novo() {
        let c = ligado(".bashrc");
        roda(&c, 1, true, "s\n").0.unwrap();
        // Recria um symlink "certo" para provar que o motivo da recusa é o histórico.
        symlink(c.dir.join(".bashrc"), c.home.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("desfeita"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(historico(&c).len(), 2);
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn linha_de_ligacao_plantada_com_caminho_de_segredo_nao_remove_nada() {
        let c = ligado(".bashrc");
        fs::create_dir_all(c.home.join(".ssh")).unwrap();
        fs::create_dir_all(c.dir.join(".ssh")).unwrap();
        fs::write(c.dir.join(".ssh/authorized_keys"), b"chave\n").unwrap();
        symlink(
            c.dir.join(".ssh/authorized_keys"),
            c.home.join(".ssh/authorized_keys"),
        )
        .unwrap();
        let plantada = nodus_core::history::entry_from_link(
            ".ssh/authorized_keys",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".ssh/authorized_keys"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn linha_de_ligacao_plantada_com_pasta_fonte_dentro_de_segredo_nao_remove_nada() {
        let c = ligado(".bashrc");
        let dentro = c.home.join(".ssh/dot");
        fs::create_dir_all(&dentro).unwrap();
        fs::write(dentro.join(".profile"), b"x\n").unwrap();
        symlink(dentro.join(".profile"), c.home.join(".profile")).unwrap();
        let plantada = nodus_core::history::entry_from_link(
            ".profile",
            dentro.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(c.home.join(".profile"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn ligacao_recusa_se_uma_pasta_do_caminho_e_symlink() {
        let c = ligado(".bashrc");
        let fora = c._tmp.path().join("fora");
        fs::create_dir_all(fora.join("git")).unwrap();
        symlink(&fora, c.home.join(".config")).unwrap();
        symlink(c.dir.join(".config/git/config"), fora.join("git/config")).unwrap();
        let plantada = nodus_core::history::entry_from_link(
            ".config/git/config",
            c.dir.to_str().unwrap(),
            &["nodusctl".to_string()],
            1,
        );
        let (resultado, saida) = roda_com(&c, &[plantada], 1, true, "s\n");
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_de_pasta_em_symlink(&c.home.join(".config"))
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(
            fs::symlink_metadata(fora.join("git/config"))
                .unwrap()
                .is_symlink()
        );
    }

    /// Desfaz a entrada 1 com o histórico estragando depois da checagem, na hora da resposta.
    fn desfaz_estragando_o_historico(c: &Cenario) -> Result<Outcome> {
        let entradas = historico(c);
        let pedido = Request {
            home: &c.home,
            raw_home: &c.home,
            entries: &entradas,
            n: 1,
            interactive: true,
            history_path: &c.history,
            now_unix: 1_700_000_400,
        };
        undo_dotfile(
            &pedido,
            &mut RespondeEEstraga::novo("s\n", &c.history),
            &mut Vec::new(),
        )
    }

    // --- o histórico é conferido antes da pergunta (P-26) ---

    fn pior_caso_da_reversao(c: &Cenario) -> u64 {
        let comando = ["nodusctl", "history", "undo", "1"].map(String::from);
        bytes_das_linhas(&[entry_for_dotfile_undo(
            1,
            ".bashrc",
            c.dir.to_str().unwrap(),
            &comando,
            1_700_000_400,
        )])
    }

    /// Roda o undo com o histórico só de leitura. `None` como root, onde a escrita passaria.
    fn desfaz_com_historico_so_leitura(c: &Cenario) -> Option<(Result<Outcome>, String)> {
        let entradas = historico(c);
        fs::set_permissions(&c.history, fs::Permissions::from_mode(0o400)).unwrap();
        if fs::OpenOptions::new().append(true).open(&c.history).is_ok() {
            fs::set_permissions(&c.history, fs::Permissions::from_mode(0o600)).unwrap();
            return None;
        }
        let rodada = roda_com(c, &entradas, 1, true, "s\n");
        fs::set_permissions(&c.history, fs::Permissions::from_mode(0o600)).unwrap();
        Some(rodada)
    }

    #[test]
    fn historico_so_leitura_recusa_antes_da_pergunta_e_a_adocao_fica() {
        let c = adotado();
        let Some((resultado, saida)) = desfaz_com_historico_so_leitura(&c) else {
            return;
        };
        continua_symlink(&c);
        let erro = format!("{:#}", resultado.unwrap_err());
        confere_recusa(&erro, "history undo", "Nada foi alterado.");
        confere_causa_sem_teto(&erro, "abrindo");
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn historico_so_leitura_recusa_antes_da_pergunta_e_a_ligacao_fica() {
        let c = ligado(".bashrc");
        let Some((resultado, saida)) = desfaz_com_historico_so_leitura(&c) else {
            return;
        };
        continua_ligado(&c, ".bashrc");
        let erro = format!("{:#}", resultado.unwrap_err());
        confere_recusa(&erro, "history undo", "Nada foi alterado.");
        confere_causa_sem_teto(&erro, "abrindo");
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn falta_um_byte_para_a_linha_da_reversao_recusa_e_o_home_fica() {
        let c = adotado();
        let entradas = historico(&c);
        historico_com_espaco(&c.history, pior_caso_da_reversao(&c) - 1);
        let (resultado, saida) = roda_com(&c, &entradas, 1, true, "s\n");
        assert_eq!(
            fs::read_link(c.home.join(".bashrc")).unwrap(),
            c.dir.join(".bashrc")
        );
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_do_undo_de_adocao_pelo_teto(&c.history, "Nada foi alterado.")
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn ligacao_com_o_historico_cheio_manda_fazer_o_que_o_plano_mostra() {
        let c = ligado(".bashrc");
        let entradas = historico(&c);
        historico_com_espaco(&c.history, pior_caso_da_reversao(&c) - 1);
        let (resultado, _) = roda_com(&c, &entradas, 1, true, "s\n");
        assert_eq!(
            fs::read_link(c.home.join(".bashrc")).unwrap(),
            c.dir.join(".bashrc")
        );
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_do_undo_pelo_teto(&c.history, "Nada foi alterado.")
        );
    }

    #[test]
    fn espaco_exato_para_a_linha_da_reversao_desfaz_e_grava() {
        let c = adotado();
        let entradas = historico(&c);
        let livre = pior_caso_da_reversao(&c);
        historico_com_espaco(&c.history, livre);
        let (resultado, _) = roda_com(&c, &entradas, 1, true, "s\n");
        assert_eq!(resultado.unwrap(), Outcome::Undone);
        assert_eq!(linhas_depois_do_enchimento(&c.history, livre).len(), 1);
    }

    #[test]
    fn falha_ao_gravar_o_historico_diz_que_a_reversao_da_ligacao_ja_foi_feita() {
        let c = ligado(".bashrc");
        let resultado = desfaz_estragando_o_historico(&c);

        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("a reversão foi feita"), "{erro}");
        assert!(fs::symlink_metadata(c.home.join(".bashrc")).is_err());
    }

    #[test]
    fn falha_ao_gravar_o_historico_diz_que_a_reversao_ja_foi_feita() {
        let c = adotado();
        let resultado = desfaz_estragando_o_historico(&c);

        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("a reversão foi feita"), "{erro}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .file_type()
                .is_file()
        );
    }

    #[test]
    fn desfazer_com_home_controle_escapa_o_caminho_na_saida() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home\u{1b}[31m");
        let dir = tmp.path().join("dot");
        let state = tmp.path().join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(home.join(".bashrc"), b"alias x=y\n").unwrap();
        let c = Cenario {
            history: state.join("nodus/history.jsonl"),
            _tmp: tmp,
            home,
            dir,
        };
        adotar(&c, ".bashrc");
        let (resultado, saida) = roda(&c, 1, true, "s\n");
        assert_eq!(resultado.unwrap(), Outcome::Undone);
        assert!(saida.contains("home?[31m/.bashrc"), "{saida:?}");
        assert!(
            !saida.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{saida:?}"
        );
    }
}
