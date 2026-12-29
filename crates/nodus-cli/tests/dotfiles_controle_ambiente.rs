//! P-29 (limite da Sessão 156). Caminhos derivados de `HOME`/`XDG_*` com caractere de controle não
//! saem crus nas saídas, planos e erros do fluxo de dotfiles, config e histórico: viram `?`.
//! Pelo binário de verdade, com `HOME`, `XDG_CONFIG_HOME` e `XDG_STATE_HOME` de mentira.

use std::os::unix::fs::{PermissionsExt, symlink};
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
        .join(format!("dotfiles-controle-ambiente-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(&raiz).unwrap();
    raiz
}

fn home_normal(raiz: &Path) -> PathBuf {
    let home = raiz.join("home");
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn pasta_controle(raiz: &Path, nome: &str) -> PathBuf {
    let p = raiz.join(format!("{nome}\u{1b}[31m"));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn escrever_config(config_home: &Path, fonte: &Path) {
    let dir = config_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    let mut table = toml::Table::new();
    table.insert("version".into(), toml::Value::Integer(1));
    table.insert(
        "dotfiles_dir".into(),
        toml::Value::String(fonte.to_str().unwrap().to_string()),
    );
    std::fs::write(&arquivo, toml::to_string(&table).unwrap()).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn escrever_historico(state_home: &Path, linha: &str) {
    let dir = state_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("history.jsonl");
    std::fs::write(&arquivo, format!("{linha}\n")).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn rodar(raiz: &Path, home: &Path, config_home: &Path, state_home: &Path, args: &[&str]) -> Saida {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_STATE_HOME", state_home)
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

/// P-29 (limite da Sessão 156). O sucesso do `dir set` imprime o `config` com o caminho escapado.
#[test]
fn dir_set_sucesso_escapa_controle_no_xdg_config() {
    let raiz = base("dir-set-xdg");
    let home = home_normal(&raiz);
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let config_home = pasta_controle(&raiz, "cfg");
    let state_home = raiz.join("estado");
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        r.sucesso
            && r.stdout.contains("Pasta-fonte dos dotfiles gravada:")
            && r.stdout.contains("cfg?[31m/nodus/config.toml")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
    assert!(config_home.join("nodus/config.toml").exists());
}

/// P-29 (limite da Sessão 156). O plano do `adopt` mostra o HOME com controle trocado por `?`.
#[test]
fn adopt_plano_escapa_controle_no_home() {
    let raiz = base("adopt-plano");
    let home = pasta_controle(&raiz, "home");
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(home.join(".bashrc"), "# teste\n").unwrap();
    let config_home = raiz.join("cfg");
    escrever_config(&config_home, &fonte);
    let state_home = raiz.join("estado");
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["dotfiles", "adopt", ".bashrc"],
    );
    assert!(
        !r.sucesso
            && r.stdout.contains("home?[31m/.bashrc")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr)
            && r.stderr.contains("sem terminal interativo"),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
}

/// P-29 (limite da Sessão 156). Os planos do `link` e do `link --all` mostram o HOME com controle
/// trocado por `?`.
#[test]
fn link_e_link_all_planos_escapam_controle_no_home() {
    let raiz = base("link-planos");
    let home = pasta_controle(&raiz, "home");
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let config_home = raiz.join("cfg");
    escrever_config(&config_home, &fonte);
    let state_home = raiz.join("estado");
    let mut errados = Vec::new();
    for args in [
        vec!["dotfiles", "link", ".bashrc"],
        vec!["dotfiles", "link", "--all"],
    ] {
        let r = rodar(&raiz, &home, &config_home, &state_home, &args);
        if r.sucesso
            || !r.stdout.contains("home?[31m/.bashrc")
            || !sem_controle(&r.stdout)
            || !sem_controle(&r.stderr)
            || !r.stderr.contains("sem terminal interativo")
        {
            errados.push(format!(
                "{args:?}: sucesso={} stdout={:?} stderr={:?}",
                r.sucesso, r.stdout, r.stderr
            ));
        }
    }
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (limite da Sessão 156). O erro de `link` com pasta-pai do HOME que é symlink mostra o
/// caminho derivado do HOME com controle trocado por `?`.
#[test]
fn link_erro_escapa_controle_no_home() {
    let raiz = base("link-erro");
    let home = pasta_controle(&raiz, "home");
    let fora = raiz.join("fora");
    std::fs::create_dir_all(&fora).unwrap();
    symlink(&fora, home.join(".config")).unwrap();
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(fonte.join(".config")).unwrap();
    std::fs::write(fonte.join(".config/foo"), "x\n").unwrap();
    std::fs::create_dir_all(fonte.join(".config/git")).unwrap();
    std::fs::write(fonte.join(".config/git/config"), "[user]\n").unwrap();
    let config_home = raiz.join("cfg");
    escrever_config(&config_home, &fonte);
    let state_home = raiz.join("estado");
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["dotfiles", "link", ".config/foo"],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(
                "home?[31m/.config é um symlink; o nodus só liga em pastas comuns do HOME"
            )
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
    let lote = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["dotfiles", "link", "--all"],
    );
    assert!(
        lote.sucesso
            && lote.stdout.contains("Nada a ligar.")
            && lote.stdout.contains("home?[31m/.config é um symlink")
            && sem_controle(&lote.stdout)
            && sem_controle(&lote.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        lote.sucesso,
        lote.stdout,
        lote.stderr
    );
}

/// P-29 (limite da Sessão 156). O plano do `history undo` de uma ligação mostra o HOME com
/// controle trocado por `?`.
#[test]
fn undo_plano_escapa_controle_no_home() {
    let raiz = base("undo-plano");
    let home = pasta_controle(&raiz, "home");
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    symlink(fonte.join(".bashrc"), home.join(".bashrc")).unwrap();
    let config_home = raiz.join("cfg");
    let state_home = raiz.join("estado");
    let linha = serde_json::json!({
        "version": 4,
        "at_unix": 1,
        "command": ["nodusctl", "dotfiles", "link", "--", ".bashrc"],
        "requested": [".bashrc"],
        "installed": [".bashrc"],
        "still_missing": [],
        "result": {"status": "ok"},
        "action": "link",
        "manager": "dotfiles",
        "dir": fonte.to_str().unwrap(),
    });
    escrever_historico(&state_home, &linha.to_string());
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["history", "undo", "1"],
    );
    assert!(
        !r.sucesso
            && r.stdout.contains("home?[31m/.bashrc")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr)
            && r.stderr.contains("sem terminal interativo"),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
}

/// P-29 (limite da Sessão 156). Erro do histórico lido em `XDG_STATE_HOME` com controle mostra o
/// caminho escapado.
#[test]
fn historico_symlink_erro_escapa_controle_no_xdg_state() {
    let raiz = base("history-symlink");
    let home = home_normal(&raiz);
    let config_home = raiz.join("cfg");
    let state_home = pasta_controle(&raiz, "estado");
    let dir = state_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    let alvo = raiz.join("alvo");
    std::fs::write(&alvo, "[]\n").unwrap();
    symlink(&alvo, dir.join("history.jsonl")).unwrap();
    let r = rodar(&raiz, &home, &config_home, &state_home, &["history"]);
    assert!(
        !r.sucesso
            && r.stderr
                .contains("estado?[31m/nodus/history.jsonl é um symlink; recuso seguir")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
}

/// P-29 (limite da Sessão 156). Erro de config inválido em `XDG_CONFIG_HOME` com controle mostra o
/// caminho escapado.
#[test]
fn config_invalido_erro_escapa_controle_no_xdg_config() {
    let raiz = base("config-invalido");
    let home = home_normal(&raiz);
    let config_home = pasta_controle(&raiz, "cfg");
    let dir = config_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    std::fs::write(&arquivo, "version = \n").unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
    let fonte = raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let state_home = raiz.join("estado");
    let r = rodar(
        &raiz,
        &home,
        &config_home,
        &state_home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains("cfg?[31m/nodus/config.toml")
            && sem_controle(&r.stdout)
            && sem_controle(&r.stderr),
        "sucesso={} stdout={:?} stderr={:?}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
}
