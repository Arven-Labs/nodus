//! P-29 (limite registrado na Sessão 158). Um argv que o `clap` rejeita ecoa o argumento cru na
//! mensagem de erro; em terminal (ou com `CLICOLOR_FORCE=1`, que força o caminho com cor), um
//! caractere de controle não pode sair; vira `?`. Pelo binário de verdade.

use std::ffi::OsStr;
use std::process::{Command, Output, Stdio};

fn comando(clicolor_force: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nodusctl"));
    cmd.env_clear().env("PATH", "/usr/bin:/bin");
    if clicolor_force {
        cmd.env("CLICOLOR_FORCE", "1");
    }
    cmd
}

fn rodar(args: &[&str], clicolor_force: bool) -> Output {
    comando(clicolor_force)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn rodar_com_argv0(argv0: &OsStr, args: &[&str], clicolor_force: bool) -> Output {
    use std::os::unix::process::CommandExt;
    let mut cmd = comando(clicolor_force);
    cmd.arg0(argv0);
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
            && r.stdout.is_empty(),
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
            && r.stdout.is_empty(),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// P-29 (limite da Sessão 158). Quando há controle, a mensagem sai em texto plano e sem a dica
/// `Suggested` (ela copia o argumento cru dentro de um `StyledStr`).
#[test]
fn dica_nao_repete_o_argumento_com_controle() {
    let r = rodar(&["preset", "unignore", "--a\u{7}b"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("unexpected argument '--a?b' found")
            && !stderr.contains("tip:")
            && sem_controle(&stderr)
            && r.stdout.is_empty(),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// P-29 (achado da revisão da Sessão 159). Subcomando desconhecido com controle também escapa
/// (contexto `InvalidSubcommand`).
#[test]
fn subcomando_desconhecido_com_controle_sai_escapado() {
    let r = rodar(&["\u{1b}[31m"], true);
    let stderr = texto(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("unrecognized subcommand '?[31m'")
            && sem_controle(&stderr)
            && r.stdout.is_empty(),
        "stderr={stderr:?} stdout={:?}",
        texto(&r.stdout)
    );
}

/// P-29 (achado do `security-auditor` da Sessão 159). O `argv[0]` com controle não sai cru no
/// `Usage` do erro nem no `--help`.
#[test]
fn argv0_com_controle_sai_escapado_no_usage_e_no_help() {
    let erro = rodar_com_argv0(OsStr::new("nod\u{7}us"), &["--xyz"], true);
    let stderr = texto(&erro.stderr);
    assert_eq!(erro.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("Usage:") && stderr.contains("nod?us") && !stderr.contains('\u{7}'),
        "stderr={stderr:?}"
    );
    assert!(erro.stdout.is_empty());
    let ajuda = rodar_com_argv0(OsStr::new("nod\u{7}us"), &["--help"], true);
    let stdout = texto(&ajuda.stdout);
    assert_eq!(
        ajuda.status.code(),
        Some(0),
        "stderr={:?}",
        texto(&ajuda.stderr)
    );
    assert!(
        stdout.contains("nod?us") && !stdout.contains('\u{7}'),
        "stdout={stdout:?}"
    );
    assert!(ajuda.stderr.is_empty());
}

/// P-29 (achado baixo do `security-auditor` na releitura delta). Byte UTF-8 inválido na pasta do
/// `argv[0]` não esconde controle no basename UTF-8 que o `clap` usa como `bin_name`.
#[test]
fn argv0_fora_de_utf8_com_controle_no_basename_sai_escapado() {
    use std::os::unix::ffi::OsStrExt;
    let argv0 = OsStr::from_bytes(b"/tmp/\xff/nod\x07us");
    let erro = rodar_com_argv0(argv0, &["--xyz"], true);
    let stderr = texto(&erro.stderr);
    assert_eq!(erro.status.code(), Some(2), "stderr={stderr:?}");
    assert!(
        stderr.contains("Usage:") && stderr.contains("nod?us") && !stderr.contains('\u{7}'),
        "stderr={stderr:?}"
    );
    assert!(erro.stdout.is_empty());
    let ajuda = rodar_com_argv0(argv0, &["--help"], true);
    let stdout = texto(&ajuda.stdout);
    assert_eq!(
        ajuda.status.code(),
        Some(0),
        "stderr={:?}",
        texto(&ajuda.stderr)
    );
    assert!(
        stdout.contains("nod?us") && !stdout.contains('\u{7}'),
        "stdout={stdout:?}"
    );
    assert!(ajuda.stderr.is_empty());
}

/// Caracterização: `argv[0]` normal (sem controle) continua aparecendo no `Usage`/`--help`.
#[test]
fn argv0_normal_customizado_aparece_no_usage_e_no_help() {
    let ajuda = rodar_com_argv0(OsStr::new("meu-nodus"), &["--help"], false);
    let stdout = texto(&ajuda.stdout);
    let stderr = texto(&ajuda.stderr);
    assert_eq!(ajuda.status.code(), Some(0), "stderr={stderr:?}");
    assert!(stdout.contains("Usage: meu-nodus"), "stdout={stdout:?}");
    assert!(stderr.is_empty());
    let erro = rodar_com_argv0(OsStr::new("meu-nodus"), &["--xyz"], false);
    let stderr = texto(&erro.stderr);
    assert_eq!(erro.status.code(), Some(2), "stderr={stderr:?}");
    assert!(stderr.contains("Usage: meu-nodus"), "stderr={stderr:?}");
    assert!(erro.stdout.is_empty());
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
