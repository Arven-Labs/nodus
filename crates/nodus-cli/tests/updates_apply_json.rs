//! A ligação do `--json` do `updates apply` em `main.rs`, pelo binário de verdade (P-26 B-4).
//!
//! O clap entrega dois `json` separados (um no `updates`, outro no `apply`); quem decide o que
//! fazer com os dois é o `main`, e o teste de parse do `cli.rs` não chega lá.
//!
//! `checkupdates` e `sudo` são scripts falsos no `PATH` (que só tem a pasta dos fakes, então o
//! `flatpak` não existe e a lista dele fica `None`). Sem terminal (`stdin` nulo) o `apply` faz
//! `bail!` antes de qualquer `exec`, com ou sem `--json`: o `sudo` falso nunca é alcançado, e o log
//! vazio dele **não prova** "não executa". Quem prova é o sucesso com o stdout em JSON, que só sai
//! do ramo `PlanOnly`. "Não executa com terminal" exigiria um pty e **não foi verificado**.
//!
//! A pasta dos fakes é criada uma vez, antes de qualquer `spawn`, e com os arquivos já fechados:
//! escrever um script enquanto outra thread cria um processo dá `ETXTBSY` ("Text file busy").
//!
//! Os testes `*_sem_home_nem_xdg_*` limpam o ambiente sem `HOME` nem `XDG_STATE_HOME`: o plano em
//! JSON, o "nada a atualizar" e a recusa por falta de terminal não gravam histórico e não podem
//! depender de onde ele mora (P-26 S5).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const CHECKUPDATES: &str = "#!/bin/sh\necho 'bash 5.2-1 -> 5.3-1'\n";

/// `checkupdates` sai com 2 quando não há atualização (o `run_or_empty` lê como lista vazia).
const CHECKUPDATES_VAZIO: &str = "#!/bin/sh\nexit 2\n";

/// Grava cada chamada em `$SUDO_LOG`: se alguma coisa fosse executada, apareceria aqui.
const SUDO: &str = "#!/bin/sh\necho \"$*\" >> \"$SUDO_LOG\"\n";

struct Cenario {
    bin: PathBuf,
    bin_sem_updates: PathBuf,
    home: PathBuf,
}

fn script(dir: &Path, nome: &str, conteudo: &str) {
    let caminho = dir.join(nome);
    std::fs::write(&caminho, conteudo).unwrap();
    std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn cenario() -> &'static Cenario {
    static CENARIO: OnceLock<Cenario> = OnceLock::new();
    CENARIO.get_or_init(|| {
        let raiz = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("updates-apply-json");
        let _ = std::fs::remove_dir_all(&raiz);
        let bin = raiz.join("bin");
        let bin_sem_updates = raiz.join("bin-sem-updates");
        let home = raiz.join("home");
        for dir in [&bin, &bin_sem_updates, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        script(&bin, "checkupdates", CHECKUPDATES);
        script(&bin, "sudo", SUDO);
        script(&bin_sem_updates, "checkupdates", CHECKUPDATES_VAZIO);
        script(&bin_sem_updates, "sudo", SUDO);
        Cenario {
            bin,
            bin_sem_updates,
            home,
        }
    })
}

struct Saida {
    sucesso: bool,
    stdout: String,
    stderr: String,
    /// Chamadas que o `sudo` falso recebeu, uma por linha.
    log_sudo: String,
}

/// `updates <args>` sem terminal, com o `PATH` só nos fakes e sem `HOME` nem `XDG_STATE_HOME`:
/// o que não grava histórico não pode depender de onde ele mora (P-26 S5).
fn rodar_sem_estado(nome: &str, bin: &Path, args: &[&str]) -> Saida {
    let c = cenario();
    let log = c.home.join(format!("{nome}.sudo.log"));
    let _ = std::fs::remove_file(&log);
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", bin)
        .env("SUDO_LOG", &log)
        .arg("updates")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    Saida {
        sucesso: saida.status.success(),
        stdout: String::from_utf8_lossy(&saida.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&saida.stderr).into_owned(),
        log_sudo: std::fs::read_to_string(&log).unwrap_or_default(),
    }
}

/// `updates <args>` sem terminal, com o `PATH` só nos fakes e o histórico na pasta temporária.
fn rodar(nome: &str, args: &[&str]) -> Saida {
    let c = cenario();
    let log = c.home.join(format!("{nome}.sudo.log"));
    let _ = std::fs::remove_file(&log);
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", &c.bin)
        .env("HOME", &c.home)
        .env("XDG_STATE_HOME", &c.home)
        .env("SUDO_LOG", &log)
        .arg("updates")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    Saida {
        sucesso: saida.status.success(),
        stdout: String::from_utf8_lossy(&saida.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&saida.stderr).into_owned(),
        log_sudo: std::fs::read_to_string(&log).unwrap_or_default(),
    }
}

/// Só o plano em JSON: sucesso, stdout é um JSON com o pacote do fake e nada foi executado.
fn confere_so_o_plano(s: &Saida) {
    assert!(s.sucesso, "stderr: {}\nstdout: {}", s.stderr, s.stdout);
    let json: serde_json::Value = serde_json::from_str(&s.stdout)
        .unwrap_or_else(|e| panic!("stdout não é JSON ({e}): {}", s.stdout));
    assert_eq!(json["pacman"][0]["name"], "bash", "{}", s.stdout);
    assert_eq!(json["pacman"][0]["new_version"], "5.3-1", "{}", s.stdout);
    assert_eq!(s.log_sudo, "", "o sudo não devia ser chamado");
}

#[test]
fn json_do_pai_antes_do_apply_so_mostra_o_plano() {
    confere_so_o_plano(&rodar("pai", &["--json", "apply"]));
}

#[test]
fn json_do_proprio_apply_so_mostra_o_plano() {
    confere_so_o_plano(&rodar("apply", &["apply", "--json"]));
}

#[test]
fn json_nos_dois_lugares_so_mostra_o_plano() {
    confere_so_o_plano(&rodar("dois", &["--json", "apply", "--json"]));
}

#[test]
fn json_sem_home_nem_xdg_so_mostra_o_plano() {
    let c = cenario();
    for (nome, args) in [
        ("json-pai-sem-estado", vec!["--json", "apply"]),
        ("json-apply-sem-estado", vec!["apply", "--json"]),
        ("json-dois-sem-estado", vec!["--json", "apply", "--json"]),
    ] {
        confere_so_o_plano(&rodar_sem_estado(nome, &c.bin, &args));
    }
}

#[test]
fn sem_terminal_sem_home_nem_xdg_recusa_pelo_terminal() {
    let c = cenario();
    let s = rodar_sem_estado("sem-terminal-sem-estado", &c.bin, &["apply"]);
    assert!(!s.sucesso, "sem terminal o apply recusa: {}", s.stdout);
    assert!(
        s.stderr.contains("precisa de terminal interativo"),
        "{}",
        s.stderr
    );
    assert!(
        !s.stderr.contains("não achei onde guardar o histórico"),
        "o terminal decide antes do histórico: {}",
        s.stderr
    );
    assert_eq!(s.log_sudo, "", "o sudo não devia ser chamado");
}

#[test]
fn nada_a_atualizar_sem_home_nem_xdg_nao_depende_do_historico() {
    let c = cenario();
    let s = rodar_sem_estado("nada-sem-estado", &c.bin_sem_updates, &["apply"]);
    assert!(s.sucesso, "stderr: {}\nstdout: {}", s.stderr, s.stdout);
    assert!(
        s.stdout.contains("Nada a atualizar."),
        "stdout: {}",
        s.stdout
    );
    assert_eq!(s.log_sudo, "", "o sudo não devia ser chamado");
}

#[test]
fn sem_json_o_apply_recusa_sem_terminal_e_nao_executa() {
    let s = rodar("sem-json", &["apply"]);
    assert!(!s.sucesso, "sem terminal o apply recusa: {}", s.stdout);
    assert!(
        s.stderr.contains("precisa de terminal interativo"),
        "{}",
        s.stderr
    );
    assert!(s.stdout.contains("bash"), "o plano em texto: {}", s.stdout);
    assert!(
        serde_json::from_str::<serde_json::Value>(&s.stdout).is_err(),
        "sem `--json` a saída é texto: {}",
        s.stdout
    );
    assert_eq!(s.log_sudo, "", "o sudo não devia ser chamado");
}
