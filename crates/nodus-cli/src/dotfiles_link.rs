//! `nodusctl dotfiles link <caminho>` (ADR 0024): cria no HOME o symlink para um arquivo que já está
//! na pasta-fonte (máquina nova com o repo clonado). Nunca sobrescreve: o destino não pode existir
//! e o `symlink(2)` direto falha com `EEXIST` se algo aparecer no meio (um `rename` sobrescreveria).
//! Tudo o que pode ser recusado é recusado **antes** da pergunta; as pastas-pai do link só são criadas
//! depois da confirmação. A conferência do histórico, antes da pergunta, cria a pasta dele (no
//! layout padrão, dentro de `~/.local/state`) e um arquivo vazio, mesmo que a resposta seja não.

use crate::CaminhoSeguro;
use crate::dotfiles::{check_not_history, observe};
use crate::dotfiles_adopt::{check_parents_with, ensure_dirs};
use anyhow::{Context, Result, bail};
use nodus_core::dotfiles::{LinkError, LinkPlan, Observed, plan_link, validate_path};
use nodus_core::history::{HistoryEntry, entry_from_link};
use std::fs;
use std::io::{BufRead, ErrorKind, Write};
use std::os::unix::fs::symlink;
use std::path::Path;

/// Tudo o que o `link` precisa saber, já resolvido pelo `main` (como no `adopt`).
pub struct Request<'a> {
    pub home: &'a Path,
    /// A pasta-fonte já resolvida por `canonicalize`: o symlink aponta para dentro dela.
    pub dir: &'a Path,
    /// Caminho relativo ao HOME, como o usuário digitou.
    pub path: &'a str,
    /// A entrada é um terminal: sem ele não há confirmação possível.
    pub interactive: bool,
    pub history_path: &'a Path,
    pub now_unix: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Declined,
    Linked,
}

fn render_plan(plan: &LinkPlan, missing_dirs: &[String]) -> String {
    let dirs = if missing_dirs.is_empty() {
        String::new()
    } else {
        format!("  criar pastas: {}\n", missing_dirs.join(", "))
    };
    format!(
        "Ligar dotfile: {} ({} bytes)\n{dirs}  criar symlink: {} -> {}\nO destino não existe e o nodus nunca sobrescreve; a pasta-fonte não é alterada.\nAtenção: ligar um arquivo de shell (.bashrc, .profile) faz o shell executar o conteúdo dele no próximo login. Só ligue de uma pasta-fonte em que você confia; o nodus não olha o conteúdo.\n",
        plan.path,
        plan.size,
        plan.link.seguro(),
        plan.target.seguro()
    )
}

/// Confere as pastas do caminho dentro do HOME sem seguir symlink e devolve as que faltam (a
/// partir da primeira ausente, tudo abaixo dela também falta). Pasta que é symlink ou não é pasta
/// recusa (T2): o link sairia do HOME.
fn missing_home_dirs(home: &Path, path: &str) -> Result<Vec<String>> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut current = home.to_path_buf();
    let mut relative = String::new();
    let mut missing = Vec::new();
    for part in &parts[..parts.len() - 1] {
        current.push(part);
        if !relative.is_empty() {
            relative.push('/');
        }
        relative.push_str(part);
        if !missing.is_empty() {
            missing.push(relative.clone());
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => bail!(
                "{} é um symlink; o nodus só liga em pastas comuns do HOME",
                current.seguro()
            ),
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => bail!("{} existe e não é uma pasta", current.seguro()),
            Err(erro) if erro.kind() == ErrorKind::NotFound => missing.push(relative.clone()),
            Err(erro) => {
                return Err(erro).with_context(|| format!("lendo {}", current.seguro()));
            }
        }
    }
    Ok(missing)
}

/// O que a fase de leitura descobriu sobre um caminho: o plano, as pastas que faltam no HOME e a
/// observação da fonte (para reconferir antes do `symlink`). Nada foi alterado até aqui.
struct Prepared {
    plan: LinkPlan,
    missing_dirs: Vec<String>,
    source: Observed,
}

/// Fase só de leitura: valida o caminho, as pastas e o estado da fonte e do destino. Tudo o que
/// pode ser recusado é recusado aqui.
fn prepare(home: &Path, dir: &Path, path: &str, history_path: &Path) -> Result<Prepared> {
    let context = || format!("dotfile {path:?}");
    validate_path(path).with_context(context)?;
    // Antes das outras recusas: a de destino existente manda apagar o arquivo à mão.
    check_not_history(home, dir, path, history_path).with_context(context)?;
    if let Err(erro) = check_parents_with(
        dir,
        path,
        "o nodus só liga arquivo que está em pastas comuns",
    ) {
        // Pasta ausente na fonte é o mesmo que arquivo ausente (P-32); o resto segue como veio.
        let ausente = erro
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == ErrorKind::NotFound);
        let erro = if ausente {
            LinkError::SourceMissing.into()
        } else {
            erro
        };
        return Err(erro).with_context(context);
    }
    let missing_dirs = missing_home_dirs(home, path).with_context(context)?;
    let source = observe(dir, path)?;
    let dest = observe(home, path)?;
    let plan = plan_link(home, dir, path, &source, &dest).with_context(context)?;
    Ok(Prepared {
        plan,
        missing_dirs,
        source,
    })
}

/// Fase de escrita, só depois da confirmação: cria as pastas, reconfere a fonte, `symlink(2)` e
/// histórico. Se o histórico falhar, o erro diz que o link já existe, para o dono não repetir.
fn execute(
    home: &Path,
    dir: &Path,
    dir_text: &str,
    prepared: &Prepared,
    history_path: &Path,
    now_unix: u64,
) -> Result<()> {
    let plan = &prepared.plan;
    ensure_dirs(home, &plan.path)?;
    if observe(dir, &plan.path)? != prepared.source {
        bail!("a fonte mudou desde o plano; nada foi ligado");
    }
    match symlink(&plan.target, &plan.link) {
        Ok(()) => {}
        Err(erro) if erro.kind() == ErrorKind::AlreadyExists => bail!(
            "o destino {} apareceu durante a ligação; o nodus nunca sobrescreve",
            plan.link.seguro()
        ),
        Err(erro) => {
            return Err(erro).with_context(|| format!("criando o link {}", plan.link.seguro()));
        }
    }

    let entry = link_entry(&plan.path, dir_text, now_unix);
    crate::history::append(history_path, &entry).context(
        "a ligação foi feita (o symlink foi criado), mas não consegui gravar o histórico",
    )?;
    Ok(())
}

/// A linha que uma ligação grava, usada para conferir o espaço antes e para gravar depois.
fn link_entry(path: &str, dir_text: &str, now_unix: u64) -> HistoryEntry {
    let command = ["nodusctl", "dotfiles", "link", "--", path].map(String::from);
    entry_from_link(path, dir_text, &command, now_unix)
}

fn dir_as_text(dir: &Path) -> Result<&str> {
    dir.to_str()
        .context("a pasta-fonte não é UTF-8; o histórico não consegue registrá-la")
}

/// Valida, mostra o plano, pergunta `Executar? [s/N]`, cria as pastas e o symlink e grava o
/// histórico. Sem terminal, recusa.
pub fn link(
    request: &Request,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Outcome> {
    let prepared = prepare(
        request.home,
        request.dir,
        request.path,
        request.history_path,
    )?;
    let dir_text = dir_as_text(request.dir)?;

    write!(
        output,
        "{}",
        render_plan(&prepared.plan, &prepared.missing_dirs)
    )
    .context("escrevendo o plano")?;
    if !request.interactive {
        bail!("sem terminal interativo não há como confirmar; nada foi alterado");
    }
    crate::history::check_before(
        request.history_path,
        "dotfiles link",
        &[link_entry(&prepared.plan.path, dir_text, request.now_unix)],
        "Nada foi alterado.",
    )?;
    if !crate::apply::confirm(input, output).context("lendo a resposta")? {
        writeln!(output, "Nada foi alterado.").context("escrevendo a saída")?;
        return Ok(Outcome::Declined);
    }

    execute(
        request.home,
        request.dir,
        dir_text,
        &prepared,
        request.history_path,
        request.now_unix,
    )?;
    writeln!(
        output,
        "Ligado: {} -> {}",
        prepared.plan.link.seguro(),
        prepared.plan.target.seguro()
    )
    .context("escrevendo a saída")?;
    Ok(Outcome::Linked)
}

/// Tudo o que o `link --all` precisa saber (ADR 0030). `paths` é a lista curada que o `main`
/// monta (a mesma do `nodusctl dotfiles`); o lote nunca liga nada fora dela.
pub struct BatchRequest<'a> {
    pub home: &'a Path,
    pub dir: &'a Path,
    pub paths: &'a [String],
    pub interactive: bool,
    pub history_path: &'a Path,
    pub now_unix: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BatchOutcome {
    Declined,
    NothingToDo,
    /// Quantos symlinks foram criados.
    Linked(usize),
}

fn render_batch_plan(ready: &[Prepared], skipped: &[(String, String)]) -> String {
    let mut text = String::new();
    if !ready.is_empty() {
        text.push_str(&format!("Ligar {} dotfile(s):\n", ready.len()));
        let mut dirs: Vec<&str> = Vec::new();
        for item in ready {
            text.push_str(&format!(
                "  {} ({} bytes): {} -> {}\n",
                item.plan.path,
                item.plan.size,
                item.plan.link.seguro(),
                item.plan.target.seguro()
            ));
            for dir in &item.missing_dirs {
                if !dirs.contains(&dir.as_str()) {
                    dirs.push(dir);
                }
            }
        }
        if !dirs.is_empty() {
            text.push_str(&format!("  criar pastas: {}\n", dirs.join(", ")));
        }
        text.push_str("Nenhum destino existe e o nodus nunca sobrescreve; a pasta-fonte não é alterada.\nAtenção: ligar um arquivo de shell (.bashrc, .profile) faz o shell executar o conteúdo dele no próximo login. Só ligue de uma pasta-fonte em que você confia; o nodus não olha o conteúdo.\n");
    }
    if !skipped.is_empty() {
        text.push_str(&format!("Pulados ({}):\n", skipped.len()));
        for (path, reason) in skipped {
            text.push_str(&format!("  {path}: pulado: {reason}\n"));
        }
    }
    text
}

/// Liga em lote os itens da lista que podem ser ligados: observa todos (só leitura), mostra um plano
/// com o que liga e o que pula (com o motivo), pergunta uma vez e liga um a um, com uma linha de
/// histórico por item. O que não pode ser ligado é pulado; um erro de execução para o lote.
pub fn link_all(
    request: &BatchRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<BatchOutcome> {
    let dir_text = dir_as_text(request.dir)?;
    crate::dotfiles::check_history_limit(request.history_path)?;
    let mut ready = Vec::new();
    let mut skipped = Vec::new();
    for path in request.paths {
        match prepare(request.home, request.dir, path, request.history_path) {
            Ok(prepared) => ready.push(prepared),
            Err(erro) => skipped.push((path.clone(), format!("{erro:#}"))),
        }
    }

    write!(output, "{}", render_batch_plan(&ready, &skipped)).context("escrevendo o plano")?;
    if ready.is_empty() {
        writeln!(output, "Nada a ligar.").context("escrevendo a saída")?;
        return Ok(BatchOutcome::NothingToDo);
    }
    if !request.interactive {
        bail!("sem terminal interativo não há como confirmar; nada foi alterado");
    }
    let expected: Vec<_> = ready
        .iter()
        .map(|item| link_entry(&item.plan.path, dir_text, request.now_unix))
        .collect();
    crate::history::check_before(
        request.history_path,
        "dotfiles link --all",
        &expected,
        "Nada foi alterado.",
    )?;
    if !crate::apply::confirm(input, output).context("lendo a resposta")? {
        writeln!(output, "Nada foi alterado.").context("escrevendo a saída")?;
        return Ok(BatchOutcome::Declined);
    }

    let mut linked: Vec<&str> = Vec::new();
    for item in &ready {
        execute(
            request.home,
            request.dir,
            dir_text,
            item,
            request.history_path,
            request.now_unix,
        )
        .with_context(|| {
            format!(
                "o lote parou em {} (ligados antes: {})",
                item.plan.path,
                if linked.is_empty() {
                    "nenhum".to_string()
                } else {
                    linked.join(", ")
                }
            )
        })?;
        linked.push(&item.plan.path);
        writeln!(
            output,
            "Ligado: {} -> {}",
            item.plan.link.seguro(),
            item.plan.target.seguro()
        )
        .context("escrevendo a saída")?;
    }
    Ok(BatchOutcome::Linked(linked.len()))
}

#[cfg(test)]
mod tests {
    //! `dotfiles link` (ADR 0024): o fluxo inteiro (plano, pergunta, pastas, symlink, histórico) com
    //! entrada e saída injetadas. O HOME começa vazio e a pasta-fonte já tem os arquivos, como numa
    //! máquina nova com o repo de dotfiles clonado.
    use super::*;
    use crate::testutil::{
        RespondeEEstraga, RespondeEFaz, TmpDir, bytes_das_linhas, confere_recusa,
        historico_com_espaco, historico_impossivel, linhas_depois_do_enchimento,
        recusa_do_proprio_historico, recusa_pelo_teto, trocar_por_symlink,
    };
    use nodus_core::history::{Action, Manager};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    struct Cenario {
        tmp: TmpDir,
        home: PathBuf,
        dir: PathBuf,
        history: PathBuf,
    }

    /// Prepara um estado do HOME ou da pasta-fonte antes de rodar o `link`.
    type Preparo = fn(&Cenario);

    fn cenario() -> Cenario {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("dot");
        let state = tmp.path().join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(dir.join(".config/git")).unwrap();
        fs::write(dir.join(".bashrc"), b"alias x=y\n").unwrap();
        fs::write(dir.join(".config/git/config"), b"[user]\n").unwrap();
        Cenario {
            history: state.join("nodus/history.jsonl"),
            tmp,
            home,
            dir,
        }
    }

    fn pedido<'a>(c: &'a Cenario, path: &'a str, interactive: bool) -> Request<'a> {
        Request {
            home: &c.home,
            dir: &c.dir,
            path,
            interactive,
            history_path: &c.history,
            now_unix: 1_700_000_500,
        }
    }

    fn roda(
        c: &Cenario,
        path: &str,
        interactive: bool,
        resposta: &str,
    ) -> (Result<Outcome>, String) {
        let mut saida = Vec::new();
        let resultado = link(
            &pedido(c, path, interactive),
            &mut resposta.as_bytes(),
            &mut saida,
        );
        (resultado, String::from_utf8(saida).unwrap())
    }

    fn home_vazio(c: &Cenario) {
        let nomes: Vec<_> = fs::read_dir(&c.home).unwrap().collect();
        assert!(nomes.is_empty(), "o HOME devia estar vazio: {nomes:?}");
        // O histórico pode ter sido criado vazio pela checagem (P-26).
        assert!(crate::history::read(&c.history).unwrap().is_empty());
    }

    // --- o que muda com a pergunta aberta (P-35) ---

    const NESTED: &str = ".config/git/config";

    /// Roda o `link` de `NESTED`, faz a `acao` na hora do `s` e devolve o texto da recusa.
    fn recusa_depois_do_s(c: &Cenario, acao: impl FnOnce() + 'static) -> String {
        let mut saida = Vec::new();
        let resultado = link(
            &pedido(c, NESTED, true),
            &mut RespondeEFaz::novo("s\n", acao),
            &mut saida,
        );
        let saida = String::from_utf8(saida).unwrap();
        assert!(saida.contains("Executar?"), "{saida}");
        assert!(fs::symlink_metadata(c.home.join(NESTED)).is_err());
        assert!(crate::history::read(&c.history).unwrap().is_empty());
        format!("{:#}", resultado.unwrap_err())
    }

    #[test]
    fn pasta_da_fonte_que_vira_symlink_com_a_pergunta_aberta_e_recusada() {
        for nome in [".config", ".config/git"] {
            let c = cenario();
            let pasta = c.dir.join(nome);
            let (alvo, fora) = (pasta.clone(), c.tmp.path().join("fora"));
            let erro = recusa_depois_do_s(&c, move || trocar_por_symlink(&alvo, &fora));
            assert_eq!(
                erro,
                format!(
                    "dotfile {NESTED:?}: {} é um symlink; o nodus só liga arquivo que está em pastas comuns",
                    pasta.display()
                )
            );
        }
    }

    #[test]
    fn pasta_do_home_que_vira_symlink_com_a_pergunta_aberta_diz_que_e_do_home() {
        let c = cenario();
        let pasta = c.home.join(".config");
        let fora = c.tmp.path().join("fora");
        fs::create_dir(&fora).unwrap();
        let (alvo, destino) = (pasta.clone(), fora.clone());
        let erro = recusa_depois_do_s(&c, move || symlink(destino, alvo).unwrap());
        assert_eq!(
            erro,
            format!(
                "dotfile {NESTED:?}: {} é um symlink; o nodus só liga em pastas comuns do HOME",
                pasta.display()
            )
        );
        assert_eq!(fs::read_dir(&fora).unwrap().count(), 0);
    }

    #[test]
    fn pasta_da_fonte_que_vira_arquivo_com_a_pergunta_aberta_e_recusada() {
        let c = cenario();
        let pasta = c.dir.join(".config/git");
        let alvo = pasta.clone();
        let erro = recusa_depois_do_s(&c, move || {
            fs::remove_dir_all(&alvo).unwrap();
            fs::write(&alvo, "x").unwrap();
        });
        assert_eq!(
            erro,
            format!("dotfile {NESTED:?}: {} não é uma pasta", pasta.display())
        );
    }

    #[test]
    fn fonte_apagada_ou_de_outro_tamanho_com_a_pergunta_aberta_diz_que_mudou() {
        let preparos: [fn(&Path); 3] = [
            |dir| fs::remove_dir_all(dir.join(".config/git")).unwrap(),
            |dir| fs::remove_file(dir.join(NESTED)).unwrap(),
            |dir| fs::write(dir.join(NESTED), b"[user]\nmais\n").unwrap(),
        ];
        for preparo in preparos {
            let c = cenario();
            let dir = c.dir.clone();
            let erro = recusa_depois_do_s(&c, move || preparo(&dir));
            assert_eq!(erro, "a fonte mudou desde o plano; nada foi ligado");
        }
    }

    // --- o próprio histórico não é ligável (P-26) ---

    #[test]
    fn ligar_por_cima_do_historico_que_ja_existe_diz_o_motivo_e_nao_manda_apagar() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/history.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        c.history = c.home.join(alvo);
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        let (resultado, _) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert_eq!(fs::read(&c.history).unwrap(), antes);
    }

    #[test]
    fn ligar_destino_com_hardlink_do_historico_diz_o_motivo_e_nao_manda_apagar() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/espelho.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        let alvo_path = c.home.join(alvo);
        fs::hard_link(&c.history, &alvo_path).unwrap();
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert_eq!(fs::read(&c.history).unwrap(), antes);
        assert_eq!(fs::read(&alvo_path).unwrap(), antes);
        assert!(!saida.contains("apague"), "{saida}");
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn ligar_destino_symlink_para_hardlink_do_historico_diz_o_motivo_e_nao_manda_apagar() {
        let mut c = cenario();
        let espelho = ".local/state/nodus/espelho.jsonl";
        let alvo = ".local/state/nodus/atalho.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        let espelho_path = c.home.join(espelho);
        fs::hard_link(&c.history, &espelho_path).unwrap();
        symlink(&espelho_path, c.home.join(alvo)).unwrap();
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert_eq!(fs::read(&c.history).unwrap(), antes);
        assert_eq!(fs::read(&espelho_path).unwrap(), antes);
        assert_eq!(fs::read_link(c.home.join(alvo)).unwrap(), espelho_path);
        assert!(!saida.contains("apague"), "{saida}");
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn ligar_fonte_hardlink_do_historico_e_recusada_sem_plano_nem_escrita() {
        let mut c = cenario();
        c.history = c.tmp.path().join("state/nodus/history.jsonl");
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        fs::remove_file(c.dir.join(".bashrc")).unwrap();
        fs::hard_link(&c.history, c.dir.join(".bashrc")).unwrap();
        let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(".bashrc"));
        assert_eq!(fs::read(&c.history).unwrap(), antes);
        assert!(
            fs::symlink_metadata(c.dir.join(".bashrc"))
                .unwrap()
                .file_type()
                .is_file()
        );
        assert!(!c.home.join(".bashrc").exists());
        assert!(saida.trim().is_empty(), "{saida}");
    }

    #[test]
    fn ligar_fonte_no_proprio_caminho_do_historico_e_recusada() {
        let mut c = cenario();
        let alvo = "history.jsonl";
        c.dir = c.tmp.path().join("state/nodus");
        c.history = c.dir.join(alvo);
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert_eq!(fs::read(&c.history).unwrap(), antes);
        assert!(!c.home.join(alvo).exists());
        assert!(saida.trim().is_empty(), "{saida}");
    }

    #[test]
    fn destino_que_e_symlink_em_laco_continua_dizendo_que_ja_existe() {
        let mut c = cenario();
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        symlink(c.home.join(".bashrc"), c.home.join(".bashrc")).unwrap();
        let (resultado, _) = roda(&c, ".bashrc", true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("o destino já existe no HOME"), "{erro}");
    }

    #[test]
    fn ligar_o_historico_num_home_novo_alcancado_por_symlink_de_pasta_e_recusado() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/history.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        let atalho = c.tmp.path().join("atalho");
        symlink(&c.home, &atalho).unwrap();
        c.history = atalho.join(alvo);
        let (resultado, _) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert!(!c.home.join(".local").exists());
    }

    #[test]
    fn ligar_o_proprio_historico_num_home_novo_e_recusado_sem_criar_nada() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/history.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        c.history = c.home.join(alvo);
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        let criado = c.home.join(".local").exists();
        assert_eq!((dito, criado), (recusa_do_proprio_historico(alvo), false));
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn ligar_arquivo_com_o_nome_da_pasta_acima_do_historico_e_recusado_sem_criar_nada() {
        let mut c = cenario();
        let alvo = ".local/state/nodus";
        c.history = c.home.join(alvo).join("history.jsonl");
        fs::create_dir_all(c.dir.join(".local/state")).unwrap();
        fs::write(c.dir.join(alvo), b"alias x=y\n").unwrap();
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert!(!c.home.join(".local").exists());
        assert!(saida.trim().is_empty(), "{saida}");
    }

    #[test]
    fn ligar_destino_que_e_pasta_acima_do_historico_diz_que_ja_existe() {
        let mut c = cenario();
        let alvo = ".local/state";
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        fs::create_dir_all(c.home.join(alvo)).unwrap();
        fs::create_dir_all(c.dir.join(".local")).unwrap();
        fs::write(c.dir.join(alvo), b"alias x=y\n").unwrap();
        let (resultado, _) = roda(&c, alvo, true, "s\n");
        let erro = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert!(erro.contains("o destino já existe no HOME"), "{erro}");
        assert!(!erro.contains("grava o próprio histórico"), "{erro}");
    }

    #[test]
    fn ligar_fonte_que_e_arquivo_com_o_nome_de_pasta_acima_do_historico_e_recusada() {
        let mut c = cenario();
        let alvo = "nodus";
        let base = c.home.join(".local/state");
        fs::create_dir_all(&base).unwrap();
        c.dir = std::fs::canonicalize(&base).unwrap();
        c.history = c.dir.join("nodus/history.jsonl");
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert!(!c.home.join(alvo).exists());
        assert!(saida.trim().is_empty(), "{saida}");
    }

    #[test]
    fn ligar_o_historico_com_dois_pontos_depois_de_pasta_ausente_e_recusado_sem_criar_nada() {
        let mut c = cenario();
        let alvo = "state/nodus/history.jsonl";
        c.history = c.home.join("missing/../state/nodus/history.jsonl");
        fs::create_dir_all(c.dir.join("state/nodus")).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        assert!(!c.home.join("missing").exists());
        let (resultado, saida) = roda(&c, alvo, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, recusa_do_proprio_historico(alvo));
        assert!(!c.home.join("missing").exists());
        assert!(!c.home.join("state").exists());
        assert!(saida.trim().is_empty(), "{saida}");
    }

    #[test]
    fn ligar_o_vizinho_do_historico_liga_e_grava() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/outro.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        let (resultado, _) = roda(&c, alvo, true, "s\n");
        assert_eq!(resultado.unwrap(), Outcome::Linked);
        assert_eq!(crate::history::read(&c.history).unwrap().len(), 1);
    }

    // --- teto de resolução na checagem do próprio histórico (P-29, Sessão 173) ---

    /// Caminho relativo ao HOME com mais de `MAX_RESOLVE_DEPTH` (64) componentes, para o
    /// `resolve_secret_dir` não conseguir resolver a cauda inexistente.
    fn caminho_profundo_demais() -> String {
        let mut partes: Vec<String> = (0..70).map(|i| format!("d{i:02}")).collect();
        partes.push("history.jsonl".to_string());
        partes.join("/")
    }

    fn frase_do_teto(caminho: &std::path::Path) -> String {
        format!(
            "resolvendo {}: limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)",
            caminho.display()
        )
    }

    /// Antes o erro de teto era engolido: o plano saía, o histórico era criado e o `link`
    /// morria com `EEXIST`; agora recusa antes de mostrar o plano e não cria nada.
    #[test]
    fn ligar_caminho_profundo_demais_igual_ao_historico_recusa_sem_criar_nada() {
        let mut c = cenario();
        let alvo = caminho_profundo_demais();
        let origem = c.dir.join(&alvo);
        fs::create_dir_all(origem.parent().unwrap()).unwrap();
        fs::write(&origem, b"").unwrap();
        c.history = c.home.join(&alvo);
        let (resultado, saida) = roda(&c, &alvo, true, "s\n");
        let dito = format!("{:#}", resultado.unwrap_err());
        assert!(dito.contains(&frase_do_teto(&c.home.join(&alvo))), "{dito}");
        assert!(dito.contains("dotfile"), "{dito}");
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(
            fs::read_dir(&c.home).unwrap().next().is_none(),
            "criou algo no HOME"
        );
        assert!(!c.history.exists());
    }

    /// Sem conseguir resolver o alvo, a checagem não pode afirmar que ele não é o histórico:
    /// falha fechado mesmo quando o histórico está noutro lugar (e não cria a pasta profunda).
    #[test]
    fn ligar_caminho_profundo_demais_que_nao_e_o_historico_falha_fechado() {
        let mut c = cenario();
        let alvo = caminho_profundo_demais();
        let origem = c.dir.join(&alvo);
        fs::create_dir_all(origem.parent().unwrap()).unwrap();
        fs::write(&origem, b"").unwrap();
        c.history = c.tmp.path().join("state/nodus/history.jsonl");
        let (resultado, saida) = roda(&c, &alvo, true, "s\n");
        let dito = format!("{:#}", resultado.unwrap_err());
        assert!(dito.contains(&frase_do_teto(&c.home.join(&alvo))), "{dito}");
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(
            fs::read_dir(&c.home).unwrap().next().is_none(),
            "criou algo no HOME"
        );
        assert!(!c.history.exists());
    }

    /// O teto só na pasta-fonte falha fechado antes do plano, mesmo com o alvo do HOME existente
    /// (que resolve em uma chamada): sem resolver a origem não dá para afirmar que ela não é o
    /// histórico.
    #[test]
    fn ligar_com_origem_na_pasta_fonte_profunda_demais_falha_fechado_sem_plano_nem_escrita() {
        let c = cenario();
        let alvo = caminho_profundo_demais();
        let alvo_home = c.home.join(&alvo);
        fs::create_dir_all(alvo_home.parent().unwrap()).unwrap();
        fs::write(&alvo_home, b"x\n").unwrap();
        let origem = c.dir.join(&alvo);
        let (resultado, saida) = roda(&c, &alvo, true, "s\n");
        let dito = format!("{:#}", resultado.unwrap_err());
        assert!(dito.contains(&frase_do_teto(&origem)), "{dito}");
        assert!(dito.contains("dotfile"), "{dito}");
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(!origem.exists());
        assert_eq!(fs::read(&alvo_home).unwrap(), b"x\n");
    }

    /// O teto do histórico também falha fechado antes do plano, mesmo com alvo simples: sem
    /// resolver o histórico não dá para afirmar que o alvo não é ele (alias/symlink pendurado).
    #[test]
    fn ligar_com_historico_profundo_demais_falha_fechado_sem_plano_nem_escrita() {
        let mut c = cenario();
        c.history = c.home.join(caminho_profundo_demais());
        let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
        let dito = format!("{:#}", resultado.unwrap_err());
        assert!(dito.contains(&frase_do_teto(&c.history)), "{dito}");
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(
            fs::read_dir(&c.home).unwrap().next().is_none(),
            "criou algo no HOME"
        );
        assert!(!c.history.exists());
    }

    // --- o histórico é conferido antes da pergunta (P-26) ---

    fn pior_caso_da_ligacao(c: &Cenario, path: &str) -> u64 {
        let comando = ["nodusctl", "dotfiles", "link", "--", path].map(String::from);
        bytes_das_linhas(&[entry_from_link(
            path,
            c.dir.to_str().unwrap(),
            &comando,
            1_700_000_500,
        )])
    }

    fn nada_no_home(c: &Cenario) {
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
    }

    #[test]
    fn historico_que_nao_grava_recusa_antes_da_pergunta_sem_criar_nada() {
        let mut c = cenario();
        c.history = historico_impossivel(c.tmp.path());
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");
        nada_no_home(&c);
        confere_recusa(
            &format!("{:#}", resultado.unwrap_err()),
            "dotfiles link",
            "Nada foi alterado.",
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn falta_um_byte_para_a_linha_da_ligacao_recusa_sem_criar_nada() {
        let c = cenario();
        let livre = pior_caso_da_ligacao(&c, ".config/git/config") - 1;
        historico_com_espaco(&c.history, livre);
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");
        nada_no_home(&c);
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_pelo_teto("dotfiles link", &c.history, "Nada foi alterado.")
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn espaco_exato_para_a_linha_da_ligacao_liga_e_grava() {
        let c = cenario();
        let livre = pior_caso_da_ligacao(&c, ".bashrc");
        historico_com_espaco(&c.history, livre);
        let (resultado, _) = roda(&c, ".bashrc", true, "s\n");
        assert_eq!(resultado.unwrap(), Outcome::Linked);
        assert_eq!(linhas_depois_do_enchimento(&c.history, livre).len(), 1);
    }

    fn fonte_intacta(c: &Cenario) {
        let meta = fs::symlink_metadata(c.dir.join(".bashrc")).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(fs::read(c.dir.join(".bashrc")).unwrap(), b"alias x=y\n");
    }

    #[test]
    fn confirmando_com_s_liga_e_grava_uma_linha_v4_link() {
        let c = cenario();
        let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");

        assert_eq!(resultado.unwrap(), Outcome::Linked);
        assert_eq!(
            fs::read_link(c.home.join(".bashrc")).unwrap(),
            c.dir.join(".bashrc")
        );
        assert_eq!(fs::read(c.home.join(".bashrc")).unwrap(), b"alias x=y\n");
        assert!(saida.contains("Executar? [s/N]"), "{saida}");
        assert!(saida.contains("Ligado:"), "{saida}");
        fonte_intacta(&c);

        let historico = crate::history::read(&c.history).unwrap();
        assert_eq!(historico.len(), 1);
        let e = &historico[0];
        assert_eq!(e.version, 4);
        assert_eq!(e.action, Action::Link);
        assert_eq!(e.manager, Manager::Dotfiles);
        assert_eq!(e.requested, [".bashrc"]);
        assert_eq!(e.installed, [".bashrc"]);
        assert_eq!(e.dir.as_deref(), c.dir.to_str());
        assert_eq!(e.at_unix, 1_700_000_500);
    }

    #[test]
    fn o_plano_mostra_destino_alvo_tamanho_e_o_aviso_de_execucao_de_codigo() {
        let c = cenario();
        let (_, saida) = roda(&c, ".bashrc", true, "n\n");
        assert!(
            saida.contains("Ligar dotfile: .bashrc (10 bytes"),
            "{saida}"
        );
        assert!(
            saida.contains(&format!(
                "criar symlink: {} -> {}",
                c.home.join(".bashrc").display(),
                c.dir.join(".bashrc").display()
            )),
            "{saida}"
        );
        assert!(saida.contains("confia"), "{saida}");
        assert!(saida.contains("nunca sobrescreve"), "{saida}");
        assert!(!saida.contains("criar pastas"), "{saida}");
    }

    #[test]
    fn caminho_aninhado_cria_as_pastas_do_home_com_0700_e_avisa_no_plano() {
        let c = cenario();
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");

        assert_eq!(resultado.unwrap(), Outcome::Linked);
        assert!(saida.contains("criar pastas"), "{saida}");
        for pasta in [".config", ".config/git"] {
            let meta = fs::symlink_metadata(c.home.join(pasta)).unwrap();
            assert!(meta.is_dir(), "{pasta}");
            assert_eq!(meta.permissions().mode() & 0o777, 0o700, "{pasta}");
        }
        assert_eq!(
            fs::read_link(c.home.join(".config/git/config")).unwrap(),
            c.dir.join(".config/git/config")
        );
    }

    #[test]
    fn pasta_que_ja_existe_no_home_e_reaproveitada_sem_mexer_no_resto() {
        let c = cenario();
        fs::create_dir_all(c.home.join(".config")).unwrap();
        fs::set_permissions(c.home.join(".config"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(c.home.join(".config/outro"), b"meu\n").unwrap();

        roda(&c, ".config/git/config", true, "s\n").0.unwrap();

        assert_eq!(fs::read(c.home.join(".config/outro")).unwrap(), b"meu\n");
        let modo = fs::metadata(c.home.join(".config")).unwrap().permissions();
        assert_eq!(modo.mode() & 0o777, 0o755);
    }

    #[test]
    fn qualquer_resposta_que_nao_seja_s_ou_sim_nao_cria_nada_nem_pasta() {
        for resposta in ["n\n", "\n", "", "talvez\n", "y\n", "ss\n"] {
            let c = cenario();
            let (resultado, saida) = roda(&c, ".config/git/config", true, resposta);
            assert_eq!(resultado.unwrap(), Outcome::Declined, "{resposta:?}");
            assert!(saida.contains("Nada foi alterado."), "{saida}");
            home_vazio(&c);
        }
    }

    #[test]
    fn sem_terminal_recusa_depois_de_mostrar_o_plano_e_sem_criar_nada() {
        let c = cenario();
        let (resultado, saida) = roda(&c, ".config/git/config", false, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("terminal"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        home_vazio(&c);
        assert!(!c.history.exists());
    }

    #[test]
    fn destino_que_existe_e_recusado_antes_da_pergunta_e_nada_muda() {
        // arquivo comum (o `.bashrc` padrão da distro), pasta e symlink para outro lugar
        let preparos: [(&str, Preparo); 3] = [
            ("arquivo", |c| {
                fs::write(c.home.join(".bashrc"), b"da distro\n").unwrap()
            }),
            ("pasta", |c| fs::create_dir(c.home.join(".bashrc")).unwrap()),
            ("symlink", |c| {
                symlink("/etc/profile", c.home.join(".bashrc")).unwrap()
            }),
        ];
        for (nome, prepara) in preparos {
            let c = cenario();
            prepara(&c);
            let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
            assert!(resultado.is_err(), "{nome}");
            assert!(!saida.contains("Executar?"), "{nome}: {saida}");
            assert!(!c.history.exists(), "{nome}");
            fonte_intacta(&c);
        }
        let c = cenario();
        fs::write(c.home.join(".bashrc"), b"da distro\n").unwrap();
        roda(&c, ".bashrc", true, "s\n").0.unwrap_err();
        assert_eq!(fs::read(c.home.join(".bashrc")).unwrap(), b"da distro\n");
    }

    // --- pasta ausente na pasta-fonte (P-32) ---

    const ANINHADO: &str = ".config/git/config";

    #[test]
    fn ligar_com_pasta_ausente_na_fonte_diz_que_o_arquivo_nao_existe() {
        let errados: Vec<String> = [".config", ".config/git"]
            .into_iter()
            .filter_map(|ausente| {
                let c = cenario();
                fs::remove_dir_all(c.dir.join(ausente)).unwrap();
                let (resultado, _) = roda(&c, ANINHADO, true, "s\n");
                let erro = format!("{:#}", resultado.unwrap_err());
                home_vazio(&c);
                let esperado = format!("dotfile {ANINHADO:?}: o arquivo na pasta-fonte não existe");
                (erro != esperado).then(|| format!("sem {ausente}: {erro}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn ligar_com_pasta_ilegivel_na_fonte_nao_diz_que_o_arquivo_nao_existe() {
        let c = cenario();
        let pasta = c.dir.join(".config");
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o000)).unwrap();
        let (resultado, _) = roda(&c, ANINHADO, true, "s\n");
        fs::set_permissions(&pasta, fs::Permissions::from_mode(0o755)).unwrap();
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(
            erro.contains(&format!("lendo {}", c.dir.join(".config/git").display())),
            "{erro}"
        );
        assert!(!erro.contains("não existe"), "{erro}");
        home_vazio(&c);
    }

    #[test]
    fn ligar_com_arquivo_no_lugar_de_pasta_da_fonte_diz_que_nao_e_pasta() {
        let c = cenario();
        let pasta = c.dir.join(".config");
        fs::remove_dir_all(&pasta).unwrap();
        fs::write(&pasta, b"x").unwrap();
        let (resultado, _) = roda(&c, ANINHADO, true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(
            erro.contains(&format!("{} não é uma pasta", pasta.display())),
            "{erro}"
        );
        home_vazio(&c);
    }

    #[test]
    fn ligar_duas_vezes_diz_que_ja_esta_ligado_e_nao_grava_de_novo() {
        let c = cenario();
        roda(&c, ".bashrc", true, "s\n").0.unwrap();
        let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("já está ligado"), "{erro}");
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(crate::history::read(&c.history).unwrap().len(), 1);
    }

    #[test]
    fn fonte_ausente_pasta_symlink_ou_acima_de_1_mib_e_recusada() {
        let preparos: [(&str, Preparo); 4] = [
            ("ausente", |c| {
                fs::remove_file(c.dir.join(".bashrc")).unwrap()
            }),
            ("pasta", |c| {
                fs::remove_file(c.dir.join(".bashrc")).unwrap();
                fs::create_dir(c.dir.join(".bashrc")).unwrap();
            }),
            ("symlink", |c| {
                fs::remove_file(c.dir.join(".bashrc")).unwrap();
                symlink("/etc/passwd", c.dir.join(".bashrc")).unwrap();
            }),
            ("grande", |c| {
                fs::write(c.dir.join(".bashrc"), vec![b'a'; (1 << 20) + 1]).unwrap()
            }),
        ];
        for (nome, prepara) in preparos {
            let c = cenario();
            prepara(&c);
            let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
            assert!(resultado.is_err(), "{nome}");
            assert!(!saida.contains("Executar?"), "{nome}: {saida}");
            home_vazio(&c);
            assert!(!c.history.exists(), "{nome}");
        }
    }

    #[test]
    fn fonte_ausente_diz_que_e_a_fonte() {
        let c = cenario();
        fs::remove_file(c.dir.join(".bashrc")).unwrap();
        let erro = format!("{:#}", roda(&c, ".bashrc", true, "s\n").0.unwrap_err());
        assert!(erro.contains("fonte"), "{erro}");
    }

    #[test]
    fn pasta_do_home_que_e_symlink_ou_arquivo_e_recusada_e_nada_e_criado_fora() {
        let c = cenario();
        let fora = c.tmp.path().join("fora");
        fs::create_dir_all(&fora).unwrap();
        symlink(&fora, c.home.join(".config")).unwrap();
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(fs::read_dir(&fora).unwrap().count(), 0, "nada fora do HOME");

        let c = cenario();
        fs::write(c.home.join(".config"), b"sou arquivo\n").unwrap();
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");
        assert!(resultado.is_err());
        assert!(!saida.contains("Executar?"), "{saida}");
        assert_eq!(fs::read(c.home.join(".config")).unwrap(), b"sou arquivo\n");
    }

    #[test]
    fn pasta_da_fonte_que_e_symlink_e_recusada() {
        let c = cenario();
        let fora = c.tmp.path().join("fora");
        fs::create_dir_all(fora.join("git")).unwrap();
        fs::write(fora.join("git/config"), b"fora\n").unwrap();
        fs::remove_dir_all(c.dir.join(".config")).unwrap();
        symlink(&fora, c.dir.join(".config")).unwrap();
        let (resultado, saida) = roda(&c, ".config/git/config", true, "s\n");
        let erro = format!("{:#}", resultado.unwrap_err());
        assert_eq!(
            erro,
            format!(
                "dotfile \".config/git/config\": {} é um symlink; o nodus só liga arquivo que está em pastas comuns",
                c.dir.join(".config").display()
            )
        );
        assert!(!saida.contains("Executar?"), "{saida}");
        home_vazio(&c);
        assert!(!c.history.exists());
    }

    #[test]
    fn caminhos_invalidos_e_de_segredo_sao_recusados_antes_da_pergunta() {
        for path in [".ssh/config", "../x", "/etc/passwd", ""] {
            let c = cenario();
            fs::create_dir_all(c.dir.join(".ssh")).unwrap();
            fs::write(c.dir.join(".ssh/config"), b"segredo\n").unwrap();
            let (resultado, saida) = roda(&c, path, true, "s\n");
            assert!(resultado.is_err(), "{path:?}");
            assert!(!saida.contains("Executar?"), "{path:?}: {saida}");
            home_vazio(&c);
            assert!(!c.history.exists(), "{path:?}");
        }
    }

    #[test]
    fn pasta_fonte_dentro_de_um_caminho_de_segredo_e_recusada() {
        let c = cenario();
        let dentro = c.home.join(".ssh/dot");
        fs::create_dir_all(&dentro).unwrap();
        fs::write(dentro.join(".bashrc"), b"x\n").unwrap();
        let pedido = Request {
            dir: &dentro,
            ..pedido(&c, ".bashrc", true)
        };
        let mut saida = Vec::new();
        let erro = link(&pedido, &mut "s\n".as_bytes(), &mut saida).unwrap_err();
        assert!(format!("{erro:#}").contains("pasta-fonte"), "{erro:#}");
        assert!(!String::from_utf8(saida).unwrap().contains("Executar?"));
        assert!(fs::symlink_metadata(c.home.join(".bashrc")).is_err());
    }

    #[test]
    fn nao_deixa_temporario_nem_mexe_na_fonte() {
        let c = cenario();
        roda(&c, ".bashrc", true, "s\n").0.unwrap();
        let nomes: Vec<String> = fs::read_dir(&c.home)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(nomes, [".bashrc"], "{nomes:?}");
        fonte_intacta(&c);
    }

    #[test]
    fn falha_ao_gravar_o_historico_diz_que_a_ligacao_ja_foi_feita() {
        let c = cenario();
        // O histórico estraga depois da checagem, na hora da resposta.
        let resultado = link(
            &pedido(&c, ".bashrc", true),
            &mut RespondeEEstraga::novo("s\n", &c.history),
            &mut Vec::new(),
        );

        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("a ligação foi feita"), "{erro}");
        assert!(
            fs::symlink_metadata(c.home.join(".bashrc"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn ligar_com_home_controle_escapa_o_caminho_na_saida() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home\u{1b}[31m");
        let dir = tmp.path().join("dot");
        let state = tmp.path().join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".bashrc"), b"alias x=y\n").unwrap();
        let c = Cenario {
            history: state.join("nodus/history.jsonl"),
            tmp,
            home,
            dir,
        };
        let (resultado, saida) = roda(&c, ".bashrc", true, "s\n");
        assert_eq!(resultado.unwrap(), Outcome::Linked);
        assert!(saida.contains("home?[31m/.bashrc"), "{saida:?}");
        assert!(
            !saida.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{saida:?}"
        );
    }
}

#[cfg(test)]
mod tests_lote {
    //! `dotfiles link --all` (ADR 0030): um plano, uma pergunta, uma linha de histórico por item.
    //! `paths` já é a lista curada que o `main` monta; aqui o lote recebe a lista e decide o que
    //! liga e o que pula.
    use super::*;
    use crate::testutil::{
        RespondeEEstraga, RespondeEFaz, TmpDir, bytes_das_linhas, confere_recusa,
        historico_com_espaco, historico_impossivel, linhas_depois_do_enchimento,
        recusa_do_proprio_historico, recusa_pelo_teto, trocar_por_symlink,
    };
    use nodus_core::history::{Action, Manager};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    struct Cenario {
        _tmp: TmpDir,
        home: PathBuf,
        dir: PathBuf,
        history: PathBuf,
        paths: Vec<String>,
    }

    /// HOME vazio; pasta-fonte com três arquivos da lista e um segredo que nunca pode ser ligado.
    fn cenario() -> Cenario {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("dot");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(dir.join(".config/git")).unwrap();
        fs::create_dir_all(dir.join(".ssh")).unwrap();
        fs::write(dir.join(".bashrc"), b"alias x=y\n").unwrap();
        fs::write(dir.join(".gitconfig"), b"[user]\n").unwrap();
        fs::write(dir.join(".config/git/config"), b"[core]\n").unwrap();
        fs::write(dir.join(".ssh/config"), b"Host x\n").unwrap();
        Cenario {
            history: tmp.path().join("state/nodus/history.jsonl"),
            _tmp: tmp,
            home,
            dir,
            paths: [".bashrc", ".gitconfig", ".config/git/config"]
                .map(String::from)
                .to_vec(),
        }
    }

    fn roda(c: &Cenario, interactive: bool, resposta: &str) -> (Result<BatchOutcome>, String) {
        let request = BatchRequest {
            home: &c.home,
            dir: &c.dir,
            paths: &c.paths,
            interactive,
            history_path: &c.history,
            now_unix: 1_700_000_600,
        };
        let mut saida = Vec::new();
        let resultado = link_all(&request, &mut resposta.as_bytes(), &mut saida);
        (resultado, String::from_utf8(saida).unwrap())
    }

    fn eh_link(c: &Cenario, path: &str) -> bool {
        fs::read_link(c.home.join(path)).is_ok_and(|alvo| alvo == c.dir.join(path))
    }

    #[test]
    fn um_s_liga_os_tres_e_grava_uma_linha_v4_link_por_arquivo() {
        let c = cenario();
        let (resultado, saida) = roda(&c, true, "s\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(3));
        for path in &c.paths {
            assert!(eh_link(&c, path), "{path}");
        }
        assert_eq!(saida.matches("Executar? [s/N]").count(), 1, "{saida}");
        assert!(saida.contains("criar pastas"), "{saida}");

        let historico = crate::history::read(&c.history).unwrap();
        assert_eq!(historico.len(), 3);
        for (entrada, path) in historico.iter().zip(&c.paths) {
            assert_eq!(entrada.version, 4);
            assert_eq!(entrada.action, Action::Link);
            assert_eq!(entrada.manager, Manager::Dotfiles);
            assert_eq!(entrada.requested, [path.as_str()]);
            assert_eq!(entrada.dir.as_deref(), c.dir.to_str());
        }
    }

    #[test]
    fn o_plano_lista_o_que_liga_e_o_aviso_de_shell_aparece_uma_vez() {
        let c = cenario();
        let (_, saida) = roda(&c, true, "n\n");
        for path in &c.paths {
            assert!(saida.contains(path.as_str()), "{path}: {saida}");
        }
        assert_eq!(saida.matches("confia").count(), 1, "{saida}");
    }

    #[test]
    fn o_lote_pula_item_com_pasta_ausente_na_fonte_e_liga_o_resto() {
        let c = cenario();
        fs::remove_dir_all(c.dir.join(".config")).unwrap();
        let (resultado, saida) = roda(&c, true, "s\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(2));
        assert!(eh_link(&c, ".bashrc"), "{saida}");
        assert!(eh_link(&c, ".gitconfig"), "{saida}");
        let linha = saida
            .lines()
            .find(|l| l.contains(".config/git/config: pulado:"));
        assert_eq!(
            linha,
            Some(
                "  .config/git/config: pulado: dotfile \".config/git/config\": o arquivo na pasta-fonte não existe"
            ),
            "{saida}"
        );
    }

    #[test]
    fn responder_n_nao_altera_nada() {
        let c = cenario();
        let (resultado, saida) = roda(&c, true, "n\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Declined);
        assert!(saida.contains("Nada foi alterado."), "{saida}");
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
        assert!(crate::history::read(&c.history).unwrap().is_empty());
    }

    // --- o próprio histórico não é ligável (P-26) ---

    #[test]
    fn o_lote_pula_o_historico_que_ja_existe_com_o_motivo() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/history.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        c.history = c.home.join(alvo);
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        c.paths = [".bashrc", alvo].map(String::from).to_vec();
        let (resultado, saida) = roda(&c, true, "s\n");
        let pulado = format!("  {alvo}: pulado: {}\n", recusa_do_proprio_historico(alvo));
        assert!(saida.contains(&pulado), "{saida}");
        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(1));
        let historico = crate::history::read(&c.history).unwrap();
        let pedidos: Vec<_> = historico.iter().map(|e| e.requested[0].as_str()).collect();
        assert_eq!(pedidos, [".profile", ".bashrc"]);
    }

    #[test]
    fn historico_que_nao_resolve_recusa_o_lote_com_erro_e_nao_pula_os_itens() {
        let mut c = cenario();
        let laco = c._tmp.path().join("laco");
        symlink(&laco, &laco).unwrap();
        c.history = laco.join("nodus/history.jsonl");
        let (resultado, saida) = roda(&c, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        confere_recusa(&dito, "dotfiles link --all", "Nada foi alterado.");
        assert!(!saida.contains("pulado"), "{saida}");
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
    }

    /// O teto do histórico recusa o lote inteiro antes do plano, sem virar "pulado" em todos nem
    /// criar a pasta profunda do histórico.
    #[test]
    fn historico_no_teto_de_resolucao_recusa_o_lote_com_erro_e_nao_pula_os_itens() {
        let mut c = cenario();
        let mut partes: Vec<String> = (0..70).map(|i| format!("d{i:02}")).collect();
        partes.push("history.jsonl".to_string());
        c.history = c.home.join(partes.join("/"));
        let (resultado, saida) = roda(&c, true, "s\n");
        let dito = format!("{:#}", resultado.unwrap_err());
        assert!(
            dito.contains(&format!(
                "resolvendo {}: limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)",
                c.history.display()
            )),
            "{dito}"
        );
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(!saida.contains("pulado"), "{saida}");
        assert!(
            fs::read_dir(&c.home).unwrap().next().is_none(),
            "criou algo no HOME"
        );
        assert!(!c.history.exists());
    }

    #[test]
    fn o_lote_pula_o_proprio_historico_e_liga_o_resto() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/history.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"").unwrap();
        c.history = c.home.join(alvo);
        c.paths = [".bashrc", alvo].map(String::from).to_vec();
        let (resultado, saida) = roda(&c, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, "Linked(1)", "{saida}");
        let pulado = format!("  {alvo}: pulado: {}\n", recusa_do_proprio_historico(alvo));
        assert!(saida.contains(&pulado), "{saida}");
        assert!(eh_link(&c, ".bashrc"));
        assert!(!eh_link(&c, alvo));
        let historico = crate::history::read(&c.history).unwrap();
        assert_eq!(historico.len(), 1);
        assert_eq!(historico[0].requested, [".bashrc"]);
    }

    #[test]
    fn o_lote_pula_arquivo_com_o_nome_da_pasta_acima_do_historico_e_liga_o_resto() {
        let mut c = cenario();
        let alvo = ".local/state/nodus";
        c.history = c.home.join(alvo).join("history.jsonl");
        fs::create_dir_all(c.dir.join(".local/state")).unwrap();
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        c.paths = [".bashrc", alvo].map(String::from).to_vec();
        let (resultado, saida) = roda(&c, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(dito, "Linked(1)", "{saida}");
        let pulado = format!("  {alvo}: pulado: {}\n", recusa_do_proprio_historico(alvo));
        assert!(saida.contains(&pulado), "{saida}");
        assert!(eh_link(&c, ".bashrc"));
        assert!(!eh_link(&c, alvo));
        let historico = crate::history::read(&c.history).unwrap();
        assert_eq!(historico.len(), 1);
        assert_eq!(historico[0].requested, [".bashrc"]);
    }

    #[test]
    fn historico_com_dois_pontos_depois_de_pasta_ausente_no_teto_recusa_o_lote_com_erro() {
        let mut c = cenario();
        let mut partes: Vec<String> = (0..61).map(|i| format!("d{i:02}")).collect();
        partes.push("history.jsonl".to_string());
        c.history = c.home.join("missing/../").join(partes.join("/"));
        let (resultado, saida) = roda(&c, true, "s\n");
        let dito = match resultado {
            Ok(outcome) => format!("{outcome:?}"),
            Err(erro) => format!("{erro:#}"),
        };
        assert!(
            dito.contains(&format!(
                "resolvendo {}: limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)",
                c.history.display()
            )),
            "{dito}"
        );
        assert!(saida.trim().is_empty(), "{saida}");
        assert!(!saida.contains("pulado"), "{saida}");
        assert!(!c.home.join("missing").exists());
    }

    #[test]
    fn o_lote_pula_o_hardlink_do_historico_com_o_motivo_e_liga_o_resto() {
        let mut c = cenario();
        let alvo = ".local/state/nodus/espelho.jsonl";
        fs::create_dir_all(c.dir.join(alvo).parent().unwrap()).unwrap();
        fs::write(c.dir.join(alvo), b"x\n").unwrap();
        c.history = c.home.join(".local/state/nodus/history.jsonl");
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        let alvo_path = c.home.join(alvo);
        fs::hard_link(&c.history, &alvo_path).unwrap();
        c.paths = [".bashrc", alvo].map(String::from).to_vec();
        let (resultado, saida) = roda(&c, true, "s\n");
        let pulado = format!("  {alvo}: pulado: {}\n", recusa_do_proprio_historico(alvo));
        assert!(saida.contains(&pulado), "{saida}");
        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(1));
        assert!(eh_link(&c, ".bashrc"));
        assert!(
            fs::symlink_metadata(&alvo_path)
                .unwrap()
                .file_type()
                .is_file()
        );
        let historico = crate::history::read(&c.history).unwrap();
        let pedidos: Vec<_> = historico.iter().map(|e| e.requested[0].as_str()).collect();
        assert_eq!(pedidos, [".profile", ".bashrc"]);
        assert!(fs::read(&c.history).unwrap().len() > antes.len());
    }

    #[test]
    fn o_lote_pula_fonte_hardlink_do_historico_com_o_motivo_e_liga_o_resto() {
        let mut c = cenario();
        c.history = c._tmp.path().join("state/nodus/history.jsonl");
        let comando = ["nodusctl", "dotfiles", "link", "--", ".profile"].map(String::from);
        let entrada = entry_from_link(".profile", "/tmp/dot", &comando, 1_700_000_000);
        crate::history::append(&c.history, &entrada).unwrap();
        let antes = fs::read(&c.history).unwrap();
        fs::remove_file(c.dir.join(".bashrc")).unwrap();
        fs::hard_link(&c.history, c.dir.join(".bashrc")).unwrap();
        c.paths = [".bashrc", ".gitconfig"].map(String::from).to_vec();
        let (resultado, saida) = roda(&c, true, "s\n");
        let pulado = format!(
            "  .bashrc: pulado: {}\n",
            recusa_do_proprio_historico(".bashrc")
        );
        assert!(saida.contains(&pulado), "{saida}");
        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(1));
        assert!(!eh_link(&c, ".bashrc"));
        assert!(eh_link(&c, ".gitconfig"));
        assert!(fs::symlink_metadata(c.home.join(".bashrc")).is_err());
        let historico = crate::history::read(&c.history).unwrap();
        let pedidos: Vec<_> = historico.iter().map(|e| e.requested[0].as_str()).collect();
        assert_eq!(pedidos, [".profile", ".gitconfig"]);
        assert!(fs::read(&c.history).unwrap().len() > antes.len());
    }

    // --- o histórico é conferido antes da pergunta (P-26) ---

    fn pior_caso_do_lote(c: &Cenario) -> u64 {
        let entradas: Vec<_> = [".bashrc", ".gitconfig", ".config/git/config"]
            .iter()
            .map(|path| {
                let comando = ["nodusctl", "dotfiles", "link", "--", path].map(String::from);
                entry_from_link(path, c.dir.to_str().unwrap(), &comando, 1_700_000_600)
            })
            .collect();
        bytes_das_linhas(&entradas)
    }

    #[test]
    fn historico_que_nao_grava_recusa_o_lote_antes_da_pergunta() {
        let mut c = cenario();
        c.history = historico_impossivel(c._tmp.path());
        let (resultado, saida) = roda(&c, true, "s\n");
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
        confere_recusa(
            &format!("{:#}", resultado.unwrap_err()),
            "dotfiles link --all",
            "Nada foi alterado.",
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn falta_um_byte_para_o_lote_inteiro_nenhum_e_ligado() {
        let c = cenario();
        historico_com_espaco(&c.history, pior_caso_do_lote(&c) - 1);
        let (resultado, saida) = roda(&c, true, "s\n");
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            recusa_pelo_teto("dotfiles link --all", &c.history, "Nada foi alterado.")
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn espaco_exato_para_o_lote_conta_so_o_que_vai_ligar() {
        let mut c = cenario();
        let livre = pior_caso_do_lote(&c);
        c.paths.push(".ssh/config".to_string());
        historico_com_espaco(&c.history, livre);
        let (resultado, _) = roda(&c, true, "s\n");
        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(3));
        assert_eq!(linhas_depois_do_enchimento(&c.history, livre).len(), 3);
    }

    #[test]
    fn sem_terminal_recusa_depois_do_plano_sem_alterar() {
        let c = cenario();
        let (resultado, saida) = roda(&c, false, "s\n");

        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("sem terminal"), "{erro}");
        assert!(saida.contains(".bashrc"), "{saida}");
        assert!(fs::read_dir(&c.home).unwrap().next().is_none());
        assert!(!c.history.exists());
    }

    #[test]
    fn destino_que_ja_existe_e_pulado_com_o_motivo_e_os_outros_ligam() {
        let c = cenario();
        fs::write(c.home.join(".bashrc"), b"de fabrica\n").unwrap();

        let (resultado, saida) = roda(&c, true, "s\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(2));
        assert_eq!(fs::read(c.home.join(".bashrc")).unwrap(), b"de fabrica\n");
        assert!(eh_link(&c, ".gitconfig"));
        assert!(eh_link(&c, ".config/git/config"));
        assert!(saida.contains("pulado"), "{saida}");
        assert!(saida.contains("já existe"), "{saida}");
        assert_eq!(crate::history::read(&c.history).unwrap().len(), 2);
    }

    #[test]
    fn ja_ligado_e_fonte_ausente_sao_pulados_sem_erro() {
        let c = cenario();
        symlink(c.dir.join(".bashrc"), c.home.join(".bashrc")).unwrap();
        fs::remove_file(c.dir.join(".gitconfig")).unwrap();

        let (resultado, saida) = roda(&c, true, "s\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(1));
        assert!(saida.contains("já está ligado"), "{saida}");
        assert!(saida.contains("não existe"), "{saida}");
        assert!(eh_link(&c, ".config/git/config"));
        assert!(!c.home.join(".gitconfig").exists());
    }

    #[test]
    fn nada_a_ligar_diz_isso_e_nao_pergunta() {
        let c = cenario();
        for path in &c.paths {
            let destino = c.home.join(path);
            fs::create_dir_all(destino.parent().unwrap()).unwrap();
            symlink(c.dir.join(path), destino).unwrap();
        }

        let (resultado, saida) = roda(&c, true, "");

        assert_eq!(resultado.unwrap(), BatchOutcome::NothingToDo);
        assert!(!saida.contains("Executar?"), "{saida}");
        assert!(saida.contains("Nada a ligar"), "{saida}");
        assert!(!c.history.exists());
    }

    #[test]
    fn caminho_da_denylist_na_lista_e_pulado_e_nunca_ligado() {
        let mut c = cenario();
        c.paths.push(".ssh/config".to_string());

        let (resultado, saida) = roda(&c, true, "s\n");

        assert_eq!(resultado.unwrap(), BatchOutcome::Linked(3));
        assert!(!c.home.join(".ssh").exists());
        assert!(saida.contains(".ssh/config"), "{saida}");
        assert!(saida.contains("pulado"), "{saida}");
    }

    #[test]
    fn erro_de_execucao_para_o_lote_e_o_item_ja_ligado_fica_com_historico() {
        let c = cenario();
        // O histórico estraga depois da checagem, na hora da resposta.
        let request = BatchRequest {
            home: &c.home,
            dir: &c.dir,
            paths: &c.paths,
            interactive: true,
            history_path: &c.history,
            now_unix: 1_700_000_600,
        };
        let resultado = link_all(
            &request,
            &mut RespondeEEstraga::novo("s\n", &c.history),
            &mut Vec::new(),
        );

        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("a ligação foi feita"), "{erro}");
        assert!(eh_link(&c, ".bashrc"), "o primeiro item já estava ligado");
        assert!(!c.home.join(".gitconfig").exists(), "o lote devia parar");
        assert!(!c.home.join(".config").exists(), "o lote devia parar");
    }

    #[test]
    fn pasta_da_fonte_que_vira_symlink_com_a_pergunta_aberta_para_o_lote() {
        let c = cenario();
        let pasta = c.dir.join(".config/git");
        let (alvo, fora) = (pasta.clone(), c._tmp.path().join("fora"));
        let request = BatchRequest {
            home: &c.home,
            dir: &c.dir,
            paths: &c.paths,
            interactive: true,
            history_path: &c.history,
            now_unix: 1_700_000_600,
        };
        let resultado = link_all(
            &request,
            &mut RespondeEFaz::novo("s\n", move || trocar_por_symlink(&alvo, &fora)),
            &mut Vec::new(),
        );

        assert_eq!(
            format!("{:#}", resultado.unwrap_err()),
            format!(
                "o lote parou em .config/git/config (ligados antes: .bashrc, .gitconfig): dotfile \".config/git/config\": {} é um symlink; o nodus só liga arquivo que está em pastas comuns",
                pasta.display()
            )
        );
        assert!(fs::symlink_metadata(c.home.join(".config/git/config")).is_err());
    }
}
