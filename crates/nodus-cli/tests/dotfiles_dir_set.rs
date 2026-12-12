//! `nodusctl dotfiles dir set` pelo binário de verdade: grava o `dotfiles_dir` no config do usuário
//! sem edição à mão (a dor registrada na Sessão de uso real do `dotfiles adopt`). `HOME`,
//! `XDG_CONFIG_HOME` e `XDG_STATE_HOME` apontam para pastas temporárias do teste.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Cenario {
    home: PathBuf,
    config_home: PathBuf,
    raiz: PathBuf,
}

/// Uma pasta nova por teste: HOME e config separados, como numa máquina de verdade.
fn cenario(nome: &str) -> Cenario {
    let raiz = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("dotfiles-dir-set-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let home = raiz.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Cenario {
        config_home: raiz.join("config"),
        home,
        raiz,
    }
}

struct Saida {
    sucesso: bool,
    stdout: String,
    stderr: String,
}

fn rodar(c: &Cenario, args: &[&str]) -> Saida {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &c.home)
        .env("XDG_CONFIG_HOME", &c.config_home)
        .env("XDG_STATE_HOME", c.raiz.join("state"))
        .current_dir(&c.home)
        .args(["dotfiles", "dir", "set"])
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

fn arquivo_do_config(c: &Cenario) -> PathBuf {
    c.config_home.join("nodus/config.toml")
}

fn config_texto(c: &Cenario) -> Option<String> {
    std::fs::read_to_string(arquivo_do_config(c)).ok()
}

fn modo(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Cria uma pasta dentro do HOME e devolve o caminho real.
fn pasta(c: &Cenario, nome: &str) -> PathBuf {
    let p = c.home.join(nome);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::canonicalize(p).unwrap()
}

/// Config escrito à mão, com as permissões que o nodus exige (pasta 0700, arquivo 0600).
fn escrever_config(c: &Cenario, conteudo: &str) {
    let dir = c.config_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    std::fs::write(&arquivo, conteudo).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn linha_do_dir(p: &Path) -> String {
    format!("dotfiles_dir = {:?}", p.to_str().unwrap())
}

#[test]
fn grava_o_config_do_zero_com_as_permissoes_certas() {
    let c = cenario("do-zero");
    let fonte = pasta(&c, "dotfiles");
    let r = rodar(&c, &[fonte.to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).expect("o config não foi criado");
    assert!(texto.contains("version = 1"), "{texto}");
    assert!(texto.contains(&linha_do_dir(&fonte)), "{texto}");
    assert_eq!(modo(&arquivo_do_config(&c)), 0o600);
    assert_eq!(modo(&c.config_home.join("nodus")), 0o700);
    assert!(r.stdout.contains(fonte.to_str().unwrap()), "{}", r.stdout);
}

#[test]
fn grava_o_caminho_real_de_um_symlink() {
    let c = cenario("symlink");
    let real = pasta(&c, "real");
    symlink(&real, c.home.join("atalho")).unwrap();
    let r = rodar(&c, &[c.home.join("atalho").to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).expect("o config não foi criado");
    assert!(texto.contains(&linha_do_dir(&real)), "{texto}");
    assert!(!texto.contains("atalho"), "{texto}");
}

#[test]
fn caminho_relativo_vira_o_caminho_absoluto_real() {
    let c = cenario("relativo");
    let fonte = pasta(&c, "dotfiles");
    let r = rodar(&c, &["dotfiles"]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).expect("o config não foi criado");
    assert!(texto.contains(&linha_do_dir(&fonte)), "{texto}");
    // A saída diz o caminho gravado (o real), não o digitado.
    assert!(r.stdout.contains(fonte.to_str().unwrap()), "{}", r.stdout);
}

#[test]
fn gravar_a_mesma_pasta_de_novo_nao_diz_que_antes_era_outra() {
    let c = cenario("repete");
    let fonte = pasta(&c, "dotfiles");
    assert!(rodar(&c, &[fonte.to_str().unwrap()]).sucesso);
    let r = rodar(&c, &[fonte.to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    assert!(r.stdout.contains(fonte.to_str().unwrap()), "{}", r.stdout);
    assert!(!r.stdout.contains("Antes era"), "{}", r.stdout);
}

#[test]
fn preserva_o_resto_do_config() {
    let c = cenario("preserva");
    let fonte = pasta(&c, "dotfiles");
    escrever_config(
        &c,
        "version = 1\nworkspace = \"/ws\"\nignore_pacman = [\"alvo\"]\n",
    );
    let r = rodar(&c, &[fonte.to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).unwrap();
    assert!(texto.contains("workspace = \"/ws\""), "{texto}");
    assert!(texto.contains("alvo"), "{texto}");
    assert!(texto.contains(&linha_do_dir(&fonte)), "{texto}");
}

#[test]
fn trocar_a_pasta_diz_qual_era_a_anterior() {
    let c = cenario("troca");
    let antiga = pasta(&c, "antiga");
    let nova = pasta(&c, "nova");
    assert!(rodar(&c, &[antiga.to_str().unwrap()]).sucesso);
    let r = rodar(&c, &[nova.to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).unwrap();
    assert!(texto.contains(&linha_do_dir(&nova)), "{texto}");
    assert!(!texto.contains(antiga.to_str().unwrap()), "{texto}");
    assert!(r.stdout.contains(antiga.to_str().unwrap()), "{}", r.stdout);
}

#[test]
fn pasta_inexistente_ou_arquivo_recusa_sem_alterar_o_que_estava_gravado() {
    let c = cenario("recusa");
    let fonte = pasta(&c, "dotfiles");
    assert!(rodar(&c, &[fonte.to_str().unwrap()]).sucesso);
    let antes = config_texto(&c).unwrap();
    std::fs::write(c.home.join("arquivo.txt"), "x").unwrap();
    let errados: Vec<String> = ["nao-existe", "arquivo.txt"]
        .iter()
        .filter_map(|caso| {
            let r = rodar(&c, &[*caso]);
            let alterou = config_texto(&c).as_deref() != Some(antes.as_str());
            (r.sucesso || alterou || !r.stderr.contains(*caso)).then(|| {
                format!(
                    "{caso}: sucesso={} alterou={alterou} stderr={}",
                    r.sucesso, r.stderr
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

#[test]
fn pasta_invalida_sem_config_antes_nao_cria_o_config() {
    let c = cenario("sem-config");
    let r = rodar(&c, &["nao-existe"]);
    assert!(!r.sucesso, "{}", r.stdout);
    assert!(!c.config_home.join("nodus").exists());
}

#[test]
fn recusa_o_home_e_pasta_de_segredo_como_o_adopt_recusaria() {
    let c = cenario("home-e-segredo");
    let fonte = pasta(&c, "dotfiles");
    assert!(rodar(&c, &[fonte.to_str().unwrap()]).sucesso);
    let antes = config_texto(&c).unwrap();
    pasta(&c, ".ssh/chaves");
    let casos = [
        c.home.to_str().unwrap().to_owned(),
        c.home.join(".ssh").to_str().unwrap().to_owned(),
        c.home.join(".ssh/chaves").to_str().unwrap().to_owned(),
    ];
    let errados: Vec<String> = casos
        .iter()
        .filter_map(|caso| {
            let r = rodar(&c, &[caso.as_str()]);
            let alterou = config_texto(&c).as_deref() != Some(antes.as_str());
            (r.sucesso || alterou)
                .then(|| format!("{caso}: sucesso={} alterou={alterou}", r.sucesso))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}
