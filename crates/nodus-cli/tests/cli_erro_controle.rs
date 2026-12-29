//! P-29 (limite registrado na Sessão 158). Um argv que o `clap` rejeita ecoa o argumento cru na
//! mensagem de erro; em terminal (ou com `CLICOLOR_FORCE=1`, que força o caminho com cor), um
//! caractere de controle não pode sair; vira `?`. Pelo binário de verdade.

use std::process::{Command, Output, Stdio};

fn rodar(args: &[&str], clicolor_force: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nodusctl"));
    cmd.env_clear().env("PATH", "/usr/bin:/bin");
    if clicolor_force {
        cmd.env("CLICOLOR_FORCE", "1");
    }
    cmd.args(args).stdin(Stdio::null()).output().unwrap()
}

fn texto(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn sem_controle(saida: &str) -> bool {
    !saida.chars().any(|ch| ch.is_control() && ch != '\n')
}

/// P-29 (limite da Sessão 158). Argumento desconhecido com controle sai escapado no stderr.
#[test]
fn argumento_desconhecido_com_controle_sai_escapado() {
    let r = rodar(&["--\u{1b}[31m"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("unexpected argument '--?[31m' found")
            && sem_controle(&stderr)
            && sem_controle(&texto(&r.stdout)),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// P-29 (limite da Sessão 158). Valor com controle (inclusive `\n` e BEL) sai escapado no stderr.
#[test]
fn valor_invalido_com_controle_sai_escapado() {
    let r = rodar(&["history", "undo", "a\nb\u{7}\u{1b}[31m"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("invalid value 'a?b??[31m' for '<N>'")
            && sem_controle(&stderr)
            && sem_controle(&texto(&r.stdout)),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// P-29 (limite da Sessão 158). Quando há controle, a mensagem sai em texto plano e sem a dica
/// `tip:` (ela copia o argumento cru dentro de um `StyledStr`).
#[test]
fn dica_nao_repete_o_argumento_com_controle() {
    let r = rodar(&["preset", "unignore", "--a\u{7}b"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("unexpected argument '--a?b' found")
            && !stderr.contains("tip:")
            && sem_controle(&stderr)
            && sem_controle(&texto(&r.stdout)),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// Caracterização: erro comum (sem controle) continua colorido quando o terminal pede cor.
#[test]
fn erro_comum_mantem_a_cor() {
    let r = rodar(&["--xyz"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("--xyz") && stderr.contains('\u{1b}'),
        "stderr={stderr:?}"
    );
    assert!(r.stdout.is_empty());
}

/// Caracterização: `--help` continua no stdout, com código 0 e stderr vazio.
#[test]
fn ajuda_continua_no_stdout() {
    let r = rodar(&["--help"], false);
    let stdout = texto(&r.stdout);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(0), "stderr={stderr:?}");
    assert!(stdout.contains("Usage:"), "stdout={stdout:?}");
    assert!(stderr.is_empty(), "stderr={stderr:?}");
}
