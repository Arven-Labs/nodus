//! `history undo` numa atualização do sistema (`updates apply`, v6) recusa antes de consultar o
//! pacman ou o Flatpak (P-26 (4)(f)), pelo binário de verdade.
//!
//! `pacman` e `flatpak` são scripts falsos no `PATH` (que só tem a pasta dos fakes) e gravam cada
//! chamada em `$FAKE_LOG`: o log vazio é a prova de "nada foi executado". A pasta dos fakes é criada
//! uma vez, antes de qualquer `spawn`, com os arquivos já fechados (`ETXTBSY`).
#![cfg(unix)]

use nodus_core::history::{Action, ExecResult, HistoryEntry, Manager, entry_from_update, to_line};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Grava a chamada e sai com 0, sem imprimir nada: se a CLI chegar a consultar o programa, a única
/// marca é o log (e a recusa de `select_entry` sai com a mesma frase, então só o log distingue
/// "recusou antes" de "recusou depois de consultar"). O teste de controle prova que o log funciona.
const FAKE: &str = "#!/bin/sh\necho \"$0 $*\" >> \"$FAKE_LOG\"\nexit 0\n";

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
    let command: Vec<String> = match manager {
        Manager::Flatpak => ["flatpak", "update"].map(String::from).to_vec(),
        _ => ["sudo", "pacman", "-Syu"].map(String::from).to_vec(),
    };
    to_line(&entry_from_update(
        manager,
        &[nome.to_string()],
        &command,
        ExecResult::Ok,
        1_700_000_000,
    ))
}

/// Uma instalação do pacman (v3), que o `history undo` desfaz consultando o `pacman -Q`.
fn instalacao() -> String {
    to_line(&HistoryEntry {
        version: 3,
        at_unix: 1_700_000_000,
        command: vec![
            "sudo".into(),
            "pacman".into(),
            "-S".into(),
            "--needed".into(),
            "--".into(),
            "sl".into(),
        ],
        requested: vec!["sl".into()],
        installed: vec!["sl".into()],
        still_missing: vec![],
        result: ExecResult::Ok,
        action: Action::Install,
        undoes: None,
        manager: Manager::Pacman,
        dir: None,
    })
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
        instalacao(),
        atualizacao(Manager::Pacman, "bash"),
        atualizacao(Manager::Flatpak, "org.example.App"),
    ];
    confere_recusa(&rodar("numero", &linhas, 3), 3);
}

/// Controle: uma instalação do pacman CONSULTA o pacman (`-Q`). Prova que o log dos fakes grava, e
/// por isso o log vazio dos outros testes diz alguma coisa.
#[test]
fn controle_a_instalacao_consulta_o_pacman_e_o_log_registra() {
    let s = rodar("controle", &[instalacao()], 1);
    assert!(
        s.log.contains("pacman -Q"),
        "log: {:?}\nstderr: {}",
        s.log,
        s.stderr
    );
}
