//! Arquivo do histórico: `$XDG_STATE_HOME/nodus/history.jsonl` (ou `~/.local/state/...`), uma
//! entrada por linha, só acrescenta. É estado do usuário e entrada externa na leitura
//! (SECURITY.md T5): diretório 0700, arquivo 0600, sem symlink, leitura estrita.

use crate::CaminhoSeguro;
use anyhow::{Context, Result, bail};
use nodus_core::history::{ExecResult, HistoryEntry, parse_line, to_line};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// A maioria das linhas tem ~200 bytes; a v6 (`updates apply`) chega a ~2 a 3 KB com 50 nomes. 8 MiB
/// cabem milhares de execuções e barram arquivo gigante: `read` recusa arquivo maior, e `append` e
/// `check_writable` recusam passar disso (P-26).
pub const MAX_HISTORY_BYTES: u64 = 8 * 1024 * 1024;

/// Onde fica o histórico. Função pura: as variáveis de ambiente entram como argumento. Só valem
/// caminhos absolutos (o XDG manda ignorar os relativos).
pub fn history_path(xdg_state_home: Option<&str>, home: Option<&str>) -> Result<PathBuf> {
    let absolute = |s: &&str| !s.is_empty() && Path::new(s).is_absolute();
    if let Some(xdg) = xdg_state_home.filter(absolute) {
        return Ok(Path::new(xdg).join("nodus/history.jsonl"));
    }
    if let Some(home) = home.filter(absolute) {
        return Ok(Path::new(home).join(".local/state/nodus/history.jsonl"));
    }
    bail!(
        "não achei onde guardar o histórico: defina XDG_STATE_HOME ou HOME com um caminho absoluto"
    )
}

/// `false` se o arquivo não existe. Recusa symlink, o que não é arquivo comum e permissão mais larga
/// que 0600 (outro usuário não pode ler nem alterar o histórico).
pub(crate) fn check_file(path: &Path) -> Result<bool> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("examinando {}", path.seguro())),
    };
    if meta.file_type().is_symlink() {
        bail!("{} é um symlink; recuso seguir", path.seguro());
    }
    if !meta.file_type().is_file() {
        bail!("{} não é um arquivo comum", path.seguro());
    }
    let mode = meta.mode() & 0o777;
    if mode & 0o077 != 0 {
        bail!(
            "{} tem permissão {mode:o}, mais larga que 600; corrija com `chmod 600`",
            path.seguro()
        );
    }
    Ok(true)
}

/// Abre o histórico para acrescentar, criando a pasta (0700) e o arquivo (0600) se faltarem,
/// recusando o que `check_file` recusa e um arquivo que já está no teto de 8 MiB (nenhuma entrada
/// caberia). É o que `append` faz antes de escrever; `check_writable` o usa para descobrir o
/// problema antes de um comando que mexe no sistema.
fn open_for_append(path: &Path) -> Result<File> {
    let dir = path.parent().context("caminho do histórico sem pasta")?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("criando {}", dir.seguro()))?;
    check_file(path)?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("abrindo {}", path.seguro()))?;
    let tamanho = file
        .metadata()
        .with_context(|| format!("examinando {}", path.seguro()))?
        .len();
    if tamanho >= MAX_HISTORY_BYTES {
        return Err(erro_de_limite(path));
    }
    Ok(file)
}

/// Confere, sem acrescentar linha nenhuma, que o histórico pode receber mais `bytes` (linha +
/// `\n`): pasta, permissão, symlink, abertura para escrita e teto de 8 MiB (`bytes` acima do
/// espaço livre). Cria a pasta e um arquivo vazio se faltarem, como o `append` criaria; o arquivo
/// vazio é um histórico vazio válido.
pub fn check_writable(path: &Path, bytes: u64) -> Result<()> {
    let file = open_for_append(path)?;
    let tamanho = file
        .metadata()
        .with_context(|| format!("examinando {}", path.seguro()))?
        .len();
    if tamanho.saturating_add(bytes) > MAX_HISTORY_BYTES {
        return Err(erro_de_limite(path));
    }
    Ok(())
}

/// O resultado que faz a linha de uma entrada ficar mais longa: falha com o código de saída de mais
/// dígitos. Serve para reservar espaço antes de saber como o comando vai terminar.
pub(crate) fn longest_result() -> ExecResult {
    ExecResult::Failed {
        code: Some(i32::MIN),
    }
}

/// Confere, antes de um comando que mexe no sistema ou no HOME, que o histórico pode receber
/// `expected`: as entradas que o comando pode gravar passam por `parse_line` (a leitura estrita) e
/// são medidas, cada uma no seu maior tamanho. `command` é o subcomando do `nodusctl` e `outcome`
/// diz à pessoa o que não aconteceu.
///
/// Não é trava nem transação: disco cheio, o arquivo trocado durante o comando e outro processo
/// acrescentando no meio continuam falhando só no `append`.
pub(crate) fn check_before(
    path: &Path,
    command: &str,
    expected: &[HistoryEntry],
    outcome: &str,
) -> Result<()> {
    check(path, command, expected, None, outcome)
}

/// O `check_before` do `history undo`. No teto, mover o arquivo levaria junto a entrada que seria
/// desfeita, então o erro manda desfazer à mão, do jeito que `by_hand` diz.
pub(crate) fn check_before_undo(
    path: &Path,
    expected: &[HistoryEntry],
    by_hand: &str,
    outcome: &str,
) -> Result<()> {
    check(path, "history undo", expected, Some(by_hand), outcome)
}

fn check(
    path: &Path,
    command: &str,
    expected: &[HistoryEntry],
    by_hand: Option<&str>,
    outcome: &str,
) -> Result<()> {
    for entry in expected {
        if let Err(erro) = parse_line(&to_line(entry)) {
            bail!(
                "`{command}` registra o que faz no histórico e ele não pode ser gravado: {erro}. {outcome}"
            );
        }
    }
    let bytes = expected
        .iter()
        .map(|entry| to_line(entry).len() as u64 + 1)
        .sum();
    check_writable(path, bytes).map_err(|erro| {
        let cause = match (erro.downcast_ref::<HistoryFull>(), by_hand) {
            (Some(HistoryFull(file)), Some(by_hand)) => format!(
                "o histórico {} passaria de 8 MiB. Mover o arquivo libera espaço, mas o `history undo` deixa de achar as entradas dele; para desfazer esta, {by_hand}",
                file.seguro()
            ),
            _ => format!("{erro:#}"),
        };
        anyhow::anyhow!(
            "`{command}` registra o que faz no histórico e ele não pode ser gravado: {cause}. {outcome}"
        )
    })
}

/// O erro de teto do histórico, o mesmo em `check_writable` e `append`. A saída é mover o arquivo
/// à mão (menos no `history undo`, ver `check_before_undo`): o nodus não tem poda nem rotação do
/// histórico.
#[derive(Debug)]
struct HistoryFull(PathBuf);

impl std::fmt::Display for HistoryFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "o histórico {} passaria de 8 MiB; mova o arquivo para outro lugar e tente de novo",
            self.0.seguro()
        )
    }
}

impl std::error::Error for HistoryFull {}

fn erro_de_limite(path: &Path) -> anyhow::Error {
    HistoryFull(path.to_path_buf()).into()
}

/// Acrescenta uma entrada (uma linha inteira). A entrada é conferida por `parse_line` antes de abrir
/// ou criar o arquivo/pasta: uma linha que a leitura estrita recusaria tornaria o histórico inteiro
/// ilegível. Recusa sem tocar no arquivo quando a linha passaria de 8 MiB (`MAX_HISTORY_BYTES`). Se a
/// gravação falha no meio, `write_line` devolve o arquivo ao tamanho de antes quando consegue.
///
/// Limite: não há trava entre processos; dois `append` simultâneos perto do teto podem ambos ver
/// espaço e estourá-lo (a conferência e a escrita não são atômicas, como no desfazer parcial de
/// `write_line`).
pub fn append(path: &Path, entry: &HistoryEntry) -> Result<()> {
    let mut line = to_line(entry);
    // Nunca grava uma linha que a leitura estrita recusaria: ela tornaria o histórico inteiro
    // ilegível. A conferência vem antes de abrir/criar o arquivo.
    parse_line(&line)?;
    line.push('\n');
    let mut file = open_for_append(path)?;
    let tamanho = file
        .metadata()
        .with_context(|| format!("examinando {}", path.seguro()))?
        .len();
    if tamanho.saturating_add(line.len() as u64) > MAX_HISTORY_BYTES {
        return Err(erro_de_limite(path));
    }
    write_line(&mut file, line.as_bytes(), |f, b| f.write(b))
        .with_context(|| format!("gravando em {}", path.seguro()))
}

/// Grava `bytes` chamando `write` (um `write(2)`, devolve quantos bytes entraram) até acabar. `write`
/// é parâmetro só para o teste simular o disco cheio.
///
/// Se a escrita falha depois de gravar parte da linha, devolve o arquivo ao tamanho de antes: uma
/// linha cortada deixaria a leitura (estrita) recusando o histórico inteiro e o próximo `append`
/// colado nela. Conta os bytes que ESTA chamada gravou e só corta se o arquivo tem exatamente
/// `antes + gravados`: se outro processo acrescentou ou cortou algo antes da conferência, o tamanho
/// não bate e a linha cortada fica (pior para a leitura, mas não apaga entrada alheia nem estende o
/// arquivo com bytes nulos). Limites: a conferência e o corte não são atômicos (não há trava entre
/// processos), então um `append` de outro processo entre os dois é apagado junto, e uma mudança
/// líquida zero vinda de fora (cortar k bytes e acrescentar k) passa pela conferência; sem `fstat` o
/// `antes` é desconhecido e não corta (de propósito: não cria caminho de falha novo antes de
/// gravar); uma falha do próprio corte é ignorada (o erro devolvido é o da escrita); morte do
/// processo entre a escrita parcial e o corte deixa a linha cortada.
fn write_line(
    file: &mut File,
    bytes: &[u8],
    mut write: impl FnMut(&mut File, &[u8]) -> std::io::Result<usize>,
) -> std::io::Result<()> {
    let before = file.metadata().map(|meta| meta.len()).ok();
    let mut written = 0;
    let result = loop {
        if written == bytes.len() {
            break Ok(());
        }
        match write(file, &bytes[written..]) {
            Ok(0) => break Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => written += n,
            Err(erro) if erro.kind() == std::io::ErrorKind::Interrupted => {}
            Err(erro) => break Err(erro),
        }
    };
    if result.is_err()
        && written > 0
        && let Some(before) = before
        && file
            .metadata()
            .is_ok_and(|meta| meta.len() == before + written as u64)
    {
        let _ = file.set_len(before);
    }
    result
}

/// Lê todo o histórico. Arquivo inexistente é histórico vazio; linha inválida é erro (não adivinha).
pub fn read(path: &Path) -> Result<Vec<HistoryEntry>> {
    if !check_file(path)? {
        return Ok(vec![]);
    }
    let file = File::open(path).with_context(|| format!("abrindo {}", path.seguro()))?;
    // Lê no máximo um byte além do limite: não confia no tamanho informado pelo sistema de arquivos.
    let mut bytes = Vec::new();
    file.take(MAX_HISTORY_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("lendo {}", path.seguro()))?;
    if bytes.len() as u64 > MAX_HISTORY_BYTES {
        bail!("{} é maior que 8 MiB", path.seguro());
    }
    let text =
        String::from_utf8(bytes).with_context(|| format!("{} não é UTF-8", path.seguro()))?;
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            parse_line(line).with_context(|| format!("linha {} de {}", i + 1, path.seguro()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use nodus_core::history::{Action, ExecResult, HistoryEntry, Manager};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn entrada(pacote: &str, at: u64) -> HistoryEntry {
        HistoryEntry {
            version: 3,
            action: Action::Install,
            undoes: None,
            manager: Manager::Pacman,
            dir: None,
            at_unix: at,
            command: ["sudo", "pacman", "-S", "--needed", "--", pacote]
                .map(String::from)
                .to_vec(),
            requested: vec![pacote.into()],
            installed: vec![pacote.into()],
            still_missing: vec![],
            result: ExecResult::Ok,
        }
    }

    fn modo(path: &std::path::Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    // --- caminho (função pura: as variáveis de ambiente entram como argumento) ---

    #[test]
    fn caminho_usa_xdg_state_home_quando_absoluto() {
        let p = history_path(Some("/x/state"), Some("/home/u")).unwrap();
        assert_eq!(p, std::path::PathBuf::from("/x/state/nodus/history.jsonl"));
    }

    #[test]
    fn caminho_ignora_xdg_vazio_ou_relativo() {
        for xdg in ["", "relativo/state", "."] {
            let p = history_path(Some(xdg), Some("/home/u")).unwrap();
            assert_eq!(
                p,
                std::path::PathBuf::from("/home/u/.local/state/nodus/history.jsonl"),
                "xdg = {xdg:?}"
            );
        }
    }

    #[test]
    fn caminho_cai_no_home_sem_xdg() {
        let p = history_path(None, Some("/home/u")).unwrap();
        assert_eq!(
            p,
            std::path::PathBuf::from("/home/u/.local/state/nodus/history.jsonl")
        );
    }

    #[test]
    fn caminho_sem_xdg_e_sem_home_e_erro() {
        assert!(history_path(None, None).is_err());
        assert!(history_path(Some(""), Some("")).is_err());
        assert!(history_path(None, Some("relativo")).is_err());
    }

    // --- gravação ---

    fn entrada_sync(dir: &str, before: &str, after: &str) -> HistoryEntry {
        let mut command = vec!["git".to_string(), "-C".to_string(), dir.to_string()];
        command.extend(
            nodus_core::sync::MERGE_ARGS
                .iter()
                .map(|arg| arg.to_string()),
        );
        nodus_core::history::entry_from_sync(dir, before, after, &command, 1_700_000_000)
    }

    #[test]
    fn append_recusa_entrada_com_commit_fora_do_hexadecimal_sem_criar_arquivo() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let entrada = entrada_sync("/home/u/ws/repo", "zzzzzzz", "def5678");
        let erro = format!("{:#}", append(&path, &entrada).unwrap_err());
        assert!(erro.contains("nome de pacote inválido"), "{erro}");
        assert!(
            !path.exists(),
            "a entrada inválida não pode criar o arquivo"
        );
        assert!(
            !path.parent().unwrap().exists(),
            "a entrada inválida não pode criar a pasta"
        );
    }

    #[test]
    fn check_before_recusa_entrada_invalida_antes_de_criar_arquivo() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let entrada = entrada_sync("/home/u/ws/repo\u{1b}[31m", "1a2b3c4", "def5678");
        let erro = format!(
            "{:#}",
            check_before(
                &path,
                "repos sync",
                std::slice::from_ref(&entrada),
                "Nenhum repositório avançou.",
            )
            .unwrap_err()
        );
        assert!(
            erro.contains("`repos sync` registra o que faz no histórico"),
            "{erro}"
        );
        assert!(
            erro.contains("`dir` precisa ser um caminho absoluto"),
            "{erro}"
        );
        assert!(erro.ends_with("Nenhum repositório avançou."), "{erro}");
        assert!(!path.exists());
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn append_cria_diretorio_0700_e_arquivo_0600() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("state/nodus/history.jsonl");
        append(&path, &entrada("sl", 1)).unwrap();
        assert_eq!(modo(&path), 0o600);
        assert_eq!(modo(path.parent().unwrap()), 0o700);
    }

    #[test]
    fn append_acrescenta_sem_sobrescrever() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        append(&path, &entrada("sl", 1)).unwrap();
        append(&path, &entrada("zsh", 2)).unwrap();
        let texto = fs::read_to_string(&path).unwrap();
        assert_eq!(texto.lines().count(), 2);
        assert!(texto.ends_with('\n'));
        let lidas = read(&path).unwrap();
        assert_eq!(lidas, vec![entrada("sl", 1), entrada("zsh", 2)]);
    }

    // --- gravação parcial (disco cheio): o append devolve o arquivo ao que era ---

    fn disco_cheio() -> std::io::Error {
        std::io::ErrorKind::StorageFull.into()
    }

    /// Simula o disco cheio: o 1º `write(2)` grava a primeira metade e o 2º falha.
    fn metade_e_falha() -> impl FnMut(&mut File, &[u8]) -> std::io::Result<usize> {
        let mut chamadas = 0;
        move |f, b| {
            chamadas += 1;
            if chamadas == 1 {
                f.write(&b[..b.len() / 2])
            } else {
                Err(disco_cheio())
            }
        }
    }

    /// Histórico com duas entradas, aberto para acrescentar, com os bytes de antes.
    fn com_duas_entradas(tmp: &TmpDir) -> (PathBuf, File, Vec<u8>) {
        let path = tmp.path().join("nodus/history.jsonl");
        append(&path, &entrada("sl", 1)).unwrap();
        append(&path, &entrada("zsh", 2)).unwrap();
        let antes = fs::read(&path).unwrap();
        (path.clone(), open_for_append(&path).unwrap(), antes)
    }

    fn linha(entry: &HistoryEntry) -> Vec<u8> {
        let mut l = to_line(entry);
        l.push('\n');
        l.into_bytes()
    }

    #[test]
    fn premissa_linha_cortada_quebra_a_leitura_e_o_proximo_append_cola() {
        // Caracterização: fixa a consequência que o desfazer evita (verde de primeira).
        let tmp = TmpDir::novo();
        let (path, mut file, _) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        file.write_all(&bytes[..bytes.len() / 2]).unwrap();
        let erro = format!("{:#}", read(&path).unwrap_err());
        assert!(erro.contains("linha 3"), "{erro}");
        append(&path, &entrada("git", 4)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 3);
        assert!(read(&path).is_err());
    }

    #[test]
    fn escrita_parcial_e_desfeita() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let erro = write_line(&mut file, &bytes, metade_e_falha()).unwrap_err();
        assert_eq!(erro.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(fs::read(&path).unwrap(), antes);
        assert_eq!(read(&path).unwrap().len(), 2);
    }

    #[test]
    fn depois_do_desfazer_o_proximo_append_nao_cola() {
        let tmp = TmpDir::novo();
        let (path, mut file, _) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        write_line(&mut file, &bytes, metade_e_falha()).unwrap_err();
        append(&path, &entrada("git", 4)).unwrap();
        let lidas = read(&path).unwrap();
        assert_eq!(
            lidas,
            vec![entrada("sl", 1), entrada("zsh", 2), entrada("git", 4)]
        );
    }

    #[test]
    fn falha_sem_gravar_nada_nao_mexe() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let erro = write_line(&mut file, &bytes, |_, _| Err(disco_cheio())).unwrap_err();
        assert_eq!(erro.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(fs::read(&path).unwrap(), antes);
    }

    #[test]
    fn varias_escritas_curtas_e_falha_desfazem_tudo() {
        // O corte vale a soma dos `write(2)` desta chamada, não só o último.
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let mut chamadas = 0;
        write_line(&mut file, &bytes, |f, b| {
            chamadas += 1;
            if chamadas <= 2 {
                f.write(&b[..b.len() / 4])
            } else {
                Err(disco_cheio())
            }
        })
        .unwrap_err();
        assert_eq!(chamadas, 3);
        assert_eq!(fs::read(&path).unwrap(), antes);
    }

    #[test]
    fn escrita_que_devolve_zero_e_erro_e_desfaz() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let mut chamadas = 0;
        let erro = write_line(&mut file, &bytes, |f, b| {
            chamadas += 1;
            match chamadas {
                1 => f.write(&b[..b.len() / 2]),
                // Limite: sem o tratamento do zero, a mutação trava em vez de falhar o teste.
                2 => Ok(0),
                _ => Err(disco_cheio()),
            }
        })
        .unwrap_err();
        assert_eq!(erro.kind(), std::io::ErrorKind::WriteZero);
        assert_eq!(fs::read(&path).unwrap(), antes);
    }

    #[test]
    fn escritas_curtas_seguidas_de_sucesso_gravam_a_linha_uma_vez_so() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let mut chamadas = 0;
        write_line(&mut file, &bytes, |f, b| {
            chamadas += 1;
            if chamadas <= 2 {
                f.write(&b[..b.len() / 4])
            } else {
                f.write(b)
            }
        })
        .unwrap();
        assert_eq!(chamadas, 3);
        let depois = fs::read(&path).unwrap();
        assert_eq!(depois.len(), antes.len() + bytes.len());
        assert_eq!(depois[antes.len()..], bytes[..]);
        assert_eq!(read(&path).unwrap().len(), 3);
    }

    #[test]
    fn interrupcao_e_repetida_e_a_linha_entra_inteira() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let mut chamadas = 0;
        write_line(&mut file, &bytes, |f, b| {
            chamadas += 1;
            if chamadas == 1 {
                Err(std::io::ErrorKind::Interrupted.into())
            } else {
                f.write(b)
            }
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap().len(), antes.len() + bytes.len());
        assert_eq!(read(&path).unwrap().len(), 3);
    }

    #[test]
    fn nao_apaga_a_entrada_curta_que_outro_processo_acrescentou_antes() {
        // Nossa linha é longa (como a v6 do `updates apply`) e a de outro processo, curta: com um
        // teto por tamanho a entrada alheia cabia na faixa e era cortada.
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let longa = linha(&entrada(&"p".repeat(400), 3));
        let outra = linha(&entrada("git", 4));
        // Premissa: a faixa antiga (`len <= antes + longa`) alcançaria a entrada alheia.
        assert!(outra.len() + 8 <= longa.len());
        let mut chamadas = 0;
        write_line(&mut file, &longa, |f, b| {
            chamadas += 1;
            if chamadas == 1 {
                // Outro processo acrescenta a entrada dele inteira, e só depois entra o nosso pedaço.
                f.write_all(&outra)?;
                f.write(&b[..8])
            } else {
                Err(disco_cheio())
            }
        })
        .unwrap_err();
        let depois = fs::read(&path).unwrap();
        assert!(depois.starts_with(&antes));
        assert!(depois[antes.len()..].starts_with(&outra));
        assert_eq!(depois.len(), antes.len() + outra.len() + 8);
    }

    #[test]
    fn nao_estende_o_arquivo_se_outro_processo_o_encurtou() {
        // Outro processo cortou o arquivo abaixo do tamanho que medimos: `set_len(before)` o
        // estenderia com bytes nulos.
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        let encurtado = antes.len() as u64 - 3;
        let mut chamadas = 0;
        write_line(&mut file, &bytes, |f, b| {
            chamadas += 1;
            if chamadas == 1 {
                let n = f.write(&b[..b.len() / 2])?;
                f.set_len(encurtado)?;
                Ok(n)
            } else {
                Err(disco_cheio())
            }
        })
        .unwrap_err();
        let depois = fs::read(&path).unwrap();
        assert_eq!(depois.len() as u64, encurtado);
        assert!(!depois.contains(&0));
    }

    #[test]
    fn append_com_sucesso_nao_encurta_o_arquivo() {
        let tmp = TmpDir::novo();
        let (path, mut file, antes) = com_duas_entradas(&tmp);
        let bytes = linha(&entrada("vim", 3));
        write_line(&mut file, &bytes, |f, b| f.write(b)).unwrap();
        assert_eq!(fs::read(&path).unwrap().len(), antes.len() + bytes.len());
    }

    #[test]
    fn append_recusa_symlink() {
        let tmp = TmpDir::novo();
        let alvo = tmp.path().join("alvo.jsonl");
        fs::write(&alvo, "").unwrap();
        fs::set_permissions(&alvo, fs::Permissions::from_mode(0o600)).unwrap();
        let path = tmp.path().join("history.jsonl");
        symlink(&alvo, &path).unwrap();
        let erro = format!("{:#}", append(&path, &entrada("sl", 1)).unwrap_err());
        assert!(erro.contains("symlink"), "{erro}");
        assert_eq!(fs::read_to_string(&alvo).unwrap(), "");
    }

    #[test]
    fn append_e_read_recusam_permissao_mais_larga_que_0600() {
        for larga in [0o644, 0o640, 0o606, 0o660] {
            let tmp = TmpDir::novo();
            let path = tmp.path().join("history.jsonl");
            fs::write(&path, "").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(larga)).unwrap();
            let erro_append = format!("{:#}", append(&path, &entrada("sl", 1)).unwrap_err());
            let erro_read = format!("{:#}", read(&path).unwrap_err());
            assert!(
                erro_append.contains("permissão"),
                "{larga:o}: {erro_append}"
            );
            assert!(erro_read.contains("permissão"), "{larga:o}: {erro_read}");
        }
    }

    #[test]
    fn read_aceita_arquivo_mais_restrito_que_0600() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        fs::write(&path, "").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(read(&path).unwrap().is_empty());
    }

    #[test]
    fn check_writable_cria_pasta_0700_e_arquivo_vazio_0600_sem_acrescentar_linha() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("estado/nodus/history.jsonl");
        check_writable(&path, 1).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"", "nenhum byte escrito");
        assert_eq!(modo(&path), 0o600);
        assert_eq!(modo(path.parent().unwrap()), 0o700);
        assert!(read(&path).unwrap().is_empty());
        // Repetir não muda nada.
        check_writable(&path, 1).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"");
    }

    #[test]
    fn check_writable_recusa_o_que_o_append_recusaria() {
        let tmp = TmpDir::novo();
        let larga = tmp.path().join("larga.jsonl");
        fs::write(&larga, "").unwrap();
        fs::set_permissions(&larga, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(format!("{:#}", check_writable(&larga, 1).unwrap_err()).contains("permissão"));
        let so_leitura = tmp.path().join("leitura.jsonl");
        fs::write(&so_leitura, "").unwrap();
        fs::set_permissions(&so_leitura, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(format!("{:#}", check_writable(&so_leitura, 1).unwrap_err()).contains("abrindo"));
    }

    // --- leitura ---

    #[test]
    fn arquivo_inexistente_e_historico_vazio() {
        let tmp = TmpDir::novo();
        assert!(
            read(&tmp.path().join("nao-existe.jsonl"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn linha_invalida_diz_o_numero_da_linha() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        append(&path, &entrada("sl", 1)).unwrap();
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut f, b"isto nao e json\n").unwrap();
        let erro = format!("{:#}", read(&path).unwrap_err());
        assert!(erro.contains("linha 2"), "{erro}");
    }

    #[test]
    fn recusa_arquivo_acima_do_limite() {
        assert_eq!(MAX_HISTORY_BYTES, 8 * 1024 * 1024);
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        fs::write(&path, vec![b'#'; MAX_HISTORY_BYTES as usize + 1]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let erro = format!("{:#}", read(&path).unwrap_err());
        assert!(erro.contains("maior que"), "{erro}");
    }

    // --- teto de 8 MiB na gravação (P-26) ---

    fn mensagem_do_teto(path: &std::path::Path) -> String {
        format!(
            "o histórico {} passaria de 8 MiB; mova o arquivo para outro lugar e tente de novo",
            path.display()
        )
    }

    fn arquivo_do_tamanho(path: &std::path::Path, tamanho: u64) {
        fs::write(path, vec![b'#'; tamanho as usize]).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn append_recusa_linha_que_passaria_do_limite_sem_tocar_o_arquivo() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        let tamanho = MAX_HISTORY_BYTES - 1;
        arquivo_do_tamanho(&path, tamanho);
        let erro = format!("{:#}", append(&path, &entrada("sl", 1)).unwrap_err());
        assert_eq!(erro, mensagem_do_teto(&path));
        assert_eq!(fs::metadata(&path).unwrap().len(), tamanho);
        assert_eq!(fs::read(&path).unwrap(), vec![b'#'; tamanho as usize]);
    }

    #[test]
    fn append_aceita_ate_o_limite_exato_e_recusa_depois() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        let mut linha = to_line(&entrada("sl", 1));
        linha.push('\n');
        arquivo_do_tamanho(&path, MAX_HISTORY_BYTES - linha.len() as u64);
        append(&path, &entrada("sl", 1)).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_HISTORY_BYTES);
        assert!(fs::read(&path).unwrap().ends_with(linha.as_bytes()));
        let erro = format!("{:#}", append(&path, &entrada("zsh", 2)).unwrap_err());
        assert_eq!(erro, mensagem_do_teto(&path));
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_HISTORY_BYTES);
    }

    #[test]
    fn append_recusa_linha_que_excede_o_teto_por_um_byte() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("history.jsonl");
        let mut linha = to_line(&entrada("sl", 1));
        linha.push('\n');
        let tamanho = MAX_HISTORY_BYTES - linha.len() as u64 + 1;
        arquivo_do_tamanho(&path, tamanho);
        let erro = format!("{:#}", append(&path, &entrada("sl", 1)).unwrap_err());
        assert_eq!(erro, mensagem_do_teto(&path));
        assert_eq!(fs::metadata(&path).unwrap().len(), tamanho);
        assert_eq!(fs::read(&path).unwrap(), vec![b'#'; tamanho as usize]);
    }

    #[test]
    fn check_writable_recusa_quando_os_bytes_nao_cabem_no_teto() {
        let tmp = TmpDir::novo();
        let mut linha = to_line(&entrada("sl", 1));
        linha.push('\n');
        let bytes = linha.len() as u64;
        let cabe = tmp.path().join("cabe.jsonl");
        arquivo_do_tamanho(&cabe, MAX_HISTORY_BYTES - bytes);
        check_writable(&cabe, bytes).unwrap();
        let nao_cabe = tmp.path().join("nao-cabe.jsonl");
        let tamanho = MAX_HISTORY_BYTES - bytes + 1;
        arquivo_do_tamanho(&nao_cabe, tamanho);
        let erro = format!("{:#}", check_writable(&nao_cabe, bytes).unwrap_err());
        assert_eq!(erro, mensagem_do_teto(&nao_cabe));
        assert_eq!(
            fs::metadata(&nao_cabe).unwrap().len(),
            tamanho,
            "a checagem não altera o arquivo"
        );
        for tamanho in [MAX_HISTORY_BYTES, MAX_HISTORY_BYTES + 1] {
            let path = tmp.path().join(format!("limite-{tamanho}.jsonl"));
            arquivo_do_tamanho(&path, tamanho);
            let erro = format!("{:#}", check_writable(&path, 0).unwrap_err());
            assert_eq!(erro, mensagem_do_teto(&path));
            assert_eq!(fs::metadata(&path).unwrap().len(), tamanho);
        }
    }
}
