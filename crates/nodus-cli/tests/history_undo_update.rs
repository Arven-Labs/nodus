//! `history undo` numa atualização do sistema (`updates apply`, v6) recusa antes de consultar o
//! pacman ou o Flatpak (P-26 (4)(f)), pelo binário de verdade.
//!
//! `pacman` e `flatpak` são scripts falsos no `PATH` (que só tem a pasta dos fakes) e gravam cada
//! chamada em `$FAKE_LOG`: o log vazio é a prova de "nada foi executado". A pasta dos fakes é criada
//! uma vez, antes de qualquer `spawn`, com os arquivos já fechados (`ETXTBSY`).
#![cfg(unix)]

use nodus_core::history::{ExecResult, Manager, entry_from_update, to_line};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Grava a chamada e falha, para que um `pacman -Q` alcançado apareça também como erro do pacman.
const FAKE: &str = "#!/bin/sh\necho \"$0 $*\" >> \"$FAKE_LOG\"\nexit 1\n";

struct Cenario {
    bin: PathBuf,
    raiz: PathBuf,
}

fn script(dir: &Path, nome: &str, conteudo: &str) {
    let caminho = dir.join(nome);
    std::fs::write(&caminho, conteudo).unwrap();
    std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn cenario() -> &'static Cenario {
    static CENARIO: OnceLock<Cenario> = OnceLock::new();
    CENARIO.get_or_init(|| {
        let raiz = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("history-undo-update");
        let _ = std::fs::remove_dir_all(&raiz);
        let bin = raiz.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        script(&bin, "pacman", FAKE);
        script(&bin, "flatpak", FAKE);
        Cenario { bin, raiz }
    })
}

struct Saida {
    sucesso: bool,
    stderr: String,
    /// Chamadas que os fakes receberam, uma por linha.
    log: String,
}

/// `history undo <n>` sem terminal, com o histórico de `linhas` e o `PATH` só nos fakes.
fn rodar(nome: &str, linhas: &[String], n: u32) -> Saida {
    let c = cenario();
    let home = c.raiz.join(nome);
    let estado = home.join("nodus");
    std::fs::create_dir_all(&estado).unwrap();
    let arquivo = estado.join("history.jsonl");
    std::fs::write(&arquivo, format!("{}\n", linhas.join("\n"))).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
    let log = home.join("fake.log");
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", &c.bin)
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &home)
        .env("FAKE_LOG", &log)
        .args(["history", "undo", &n.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    Saida {
        sucesso: saida.status.success(),
        stderr: String::from_utf8_lossy(&saida.stderr).into_owned(),
        log: std::fs::read_to_string(&log).unwrap_or_default(),
    }
}

fn atualizacao(manager: Manager, nome: &str) -> String {
    to_line(&entry_from_update(
        manager,
        &[nome.to_string()],
        &["sudo".to_string(), "pacman".to_string(), "-Syu".to_string()],
        ExecResult::Ok,
        1_700_000_000,
    ))
}

fn confere_recusa(s: &Saida, n: u32) {
    assert!(!s.sucesso, "devia recusar: {}", s.stderr);
    let frase = format!(
        "a entrada {n} é uma atualização do sistema (`updates apply`) e não tem desfazer (nada foi executado)"
    );
    assert!(s.stderr.contains(&frase), "stderr: {}", s.stderr);
    assert_eq!(s.log, "", "nenhum programa devia ser chamado");
}

#[test]
fn atualizacao_do_pacman_recusa_sem_chamar_o_pacman() {
    let linhas = [atualizacao(Manager::Pacman, "bash")];
    confere_recusa(&rodar("pacman", &linhas, 1), 1);
}

#[test]
fn atualizacao_do_flatpak_recusa_sem_chamar_o_flatpak() {
    let linhas = [atualizacao(Manager::Flatpak, "org.example.App")];
    confere_recusa(&rodar("flatpak", &linhas, 1), 1);
}

#[test]
fn a_recusa_usa_o_numero_da_entrada_pedida() {
    let linhas = [
        atualizacao(Manager::Pacman, "bash"),
        atualizacao(Manager::Flatpak, "org.example.App"),
    ];
    confere_recusa(&rodar("numero", &linhas, 2), 2);
}
