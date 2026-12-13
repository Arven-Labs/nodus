//! MEDIÇÃO DESCARTÁVEL (P-29 c e d). Não mesclar: termina em `panic!` com a tabela, de propósito.
//! (c) o que o terminal recebe quando a pasta-fonte tem caractere de formato no nome.
//! (d) o que o terminal recebe quando o config tem `dotfiles_dir` inválido escrito à mão.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn rodar(raiz: &Path, comando: &[&str], args: &[&str]) -> (bool, Vec<u8>, Vec<u8>) {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", raiz.join("home"))
        .env("XDG_CONFIG_HOME", raiz.join("config"))
        .env("XDG_STATE_HOME", raiz.join("state"))
        .current_dir(raiz.join("home"))
        .args(comando)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    (saida.status.success(), saida.stdout, saida.stderr)
}

fn escrever_config(raiz: &Path, conteudo: &str) {
    let dir = raiz.join("config/nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    std::fs::write(&arquivo, conteudo).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn novo(nome: &str) -> PathBuf {
    let raiz = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("medicao-p29-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(raiz.join("home")).unwrap();
    raiz
}

#[test]
fn medicao_p29_c_e_d() {
    let mut tabela = String::new();

    // (c) pasta com U+202E (bidi) e U+200B (largura zero) no nome.
    let raiz = novo("c");
    let pasta = raiz.join("home").join("dot\u{202e}files\u{200b}x");
    std::fs::create_dir_all(&pasta).unwrap();
    let existe = pasta.is_dir();
    let (ok, out, err) = rodar(
        &raiz,
        &["dotfiles", "dir", "set"],
        &[pasta.to_str().unwrap()],
    );
    let config = std::fs::read_to_string(raiz.join("config/nodus/config.toml")).ok();
    tabela.push_str(&format!(
        "(c) premissa pasta_existe={existe}\n(c) sucesso={ok}\n(c) stdout={:?}\n(c) stderr={:?}\n(c) config={:?}\n(c) bytes_stdout_contem_e280ae={}\n",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&err),
        config,
        out.windows(3).any(|w| w == [0xE2, 0x80, 0xAE]),
    ));

    // (d) config escrito à mão com `dotfiles_dir` relativo, lido por dois comandos.
    for (rotulo, comando, args) in [
        ("dotfiles", &["dotfiles"][..], &[][..]),
        ("dir set", &["dotfiles", "dir", "set"][..], &["/tmp"][..]),
    ] {
        let raiz = novo("d");
        escrever_config(&raiz, "version = 1\ndotfiles_dir = \"~/dotfiles\"\n");
        let (ok, out, err) = rodar(&raiz, comando, args);
        tabela.push_str(&format!(
            "(d) {rotulo}: sucesso={ok}\n(d) {rotulo}: stdout={:?}\n(d) {rotulo}: stderr={}\n",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err),
        ));
    }

    panic!("MEDICAO P-29 (vermelho de proposito)\n{tabela}");
}
