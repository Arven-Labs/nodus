//! O erro de um preset quebrado copia a linha do arquivo (o `toml` faz isso). Um preset vindo de outra
//! máquina com um `ESC` ali não pode chegar ao terminal de quem roda o `nodusctl`.
//!
//! O parse falha antes de qualquer `pacman` ou `flatpak`, então não há comando falso no `PATH`.
#![cfg(unix)]

use std::process::Command;

#[test]
fn preset_com_escape_no_erro_nao_imprime_o_escape() {
    let pasta =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("preset-erro-sem-escape");
    std::fs::create_dir_all(&pasta).unwrap();
    let arquivo = pasta.join("preset.toml");
    std::fs::write(&arquivo, "version = 1\npacman = [\"a\u{1b}[31mb\"]\n").unwrap();
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .args(["preset", "plan"])
        .arg(&arquivo)
        .env("XDG_CONFIG_HOME", pasta.join("config"))
        .env("XDG_STATE_HOME", pasta.join("state"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&saida.stdout);
    let stderr = String::from_utf8_lossy(&saida.stderr);
    assert!(
        !saida.status.success(),
        "devia recusar o preset: {stdout} {stderr}"
    );
    assert!(stderr.contains("preset inválido"), "stderr: {stderr:?}");
    assert!(!stdout.contains('\u{1b}'), "stdout: {stdout:?}");
    assert!(!stderr.contains('\u{1b}'), "stderr: {stderr:?}");
}
