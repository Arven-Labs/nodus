//! P-29 (limite da Sessão 157). O `preset unignore` recebe nomes vindos do argv: um caractere de
//! controle não sai cru no erro de nome que falta nem na mensagem de sucesso; vira `?`.
//! Pelo binário de verdade, com `HOME` e `XDG_CONFIG_HOME` de mentira. O erro é exercitado
//! ponta a ponta; a mensagem de sucesso com controle é coberta pelo unitário de `main.rs`, porque
//! um nome armazenado no config já passou pela validação na leitura e não pode ter controle.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Saida {
    sucesso: bool,
    stdout: String,
    stderr: String,
}

fn base(nome: &str) -> PathBuf {
    let raiz = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("preset-unignore-controle-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(&raiz).unwrap();
    raiz
}

fn escrever_config(config_home: &Path, ignore_pacman: &[&str]) {
    let dir = config_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    let mut table = toml::Table::new();
    table.insert("version".into(), toml::Value::Integer(1));
    table.insert(
        "ignore_pacman".into(),
        toml::Value::Array(
            ignore_pacman
                .iter()
                .map(|n| toml::Value::String(n.to_string()))
                .collect(),
        ),
    );
    std::fs::write(&arquivo, toml::to_string(&table).unwrap()).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn rodar(raiz: &Path, home: &Path, config_home: &Path, args: &[&str]) -> Saida {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config_home)
        .current_dir(raiz)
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
    }
}

fn sem_controle(saida: &str) -> bool {
    !saida.chars().any(|ch| ch.is_control() && ch != '\n')
}

/// P-29 (limite da Sessão 157). Nome que falta com controle sai escapado no erro do `unignore`.
#[test]
fn preset_unignore_escapa_controle_no_nome_que_falta() {
    let raiz = base("falta");
    let home = raiz.join("home");
    let config_home = raiz.join("cfg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&config_home).unwrap();
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &["preset", "unignore", "a\u{1b}[31mb\u{7}"],
    );
    assert!(
        !r.sucesso
            && r.stderr
                .contains("não está na lista de ignorados: a?[31mb?")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
}

/// Caracterização: nome válido na lista sai como está e apaga a lista vazia. Nome com controle
/// não chega ao sucesso (o config recusa na leitura); o escape ali é defesa em profundidade,
/// provada pelo unitário de `main.rs`.
#[test]
fn preset_unignore_sucesso_mostra_o_nome_e_apaga_o_config_vazio() {
    let raiz = base("sucesso");
    let home = raiz.join("home");
    let config_home = raiz.join("cfg");
    std::fs::create_dir_all(&home).unwrap();
    escrever_config(&config_home, &["sl"]);
    let r = rodar(&raiz, &home, &config_home, &["preset", "unignore", "sl"]);
    assert!(
        r.sucesso
            && r.stdout
                .contains("Voltam a aparecer no adopt e no suggest: sl\n")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
    assert!(!config_home.join("nodus/config.toml").exists());
}
