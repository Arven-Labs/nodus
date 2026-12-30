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
    rodar_comando(c, &["dotfiles", "dir", "set"], args)
}

fn rodar_comando(c: &Cenario, comando: &[&str], args: &[&str]) -> Saida {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &c.home)
        .env("XDG_CONFIG_HOME", &c.config_home)
        .env("XDG_STATE_HOME", c.raiz.join("state"))
        .current_dir(&c.home)
        .args(comando)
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

/// Como `cenario`, mas o `$HOME` é um symlink para a pasta real (`/home/u -> /data/u`). Os outros
/// cenários resolvem a raiz, então esse caso nunca era montado (P-29 a). `pasta` devolve o caminho
/// real, e `c.home` é o caminho do symlink, o que vai para a variável `HOME`.
fn cenario_com_home_symlink(nome: &str) -> Cenario {
    let raiz = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("dotfiles-dir-set-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let real = raiz.join("dados/u");
    std::fs::create_dir_all(&real).unwrap();
    let home = raiz.join("home");
    symlink(&real, &home).unwrap();
    Cenario {
        config_home: raiz.join("config"),
        home,
        raiz,
    }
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

/// P-29 a4 (revisão). O argumento `dir` com caractere de controle não sai cru no stderr nem em
/// `abrindo`, nem em "não é uma pasta", nem na recusa de forma; e nada é gravado.
#[test]
fn dir_set_escapa_controle_no_argumento() {
    let c = cenario("argumento-controle");
    let inexistente = c.raiz.join("nao-existe\u{1b}[31m");
    let arquivo = c.raiz.join("arquivo\u{1b}[31m");
    std::fs::write(&arquivo, "x").unwrap();
    let pasta = c.raiz.join("pasta\u{1b}[31m");
    std::fs::create_dir_all(&pasta).unwrap();
    let casos = [
        (inexistente, "abrindo", "nao-existe?[31m"),
        (arquivo, "não é uma pasta", "arquivo?[31m"),
        (pasta, "pasta-fonte", "pasta?[31m"),
    ];
    let errados: Vec<String> = casos
        .iter()
        .filter_map(|(caminho, contexto, escapado)| {
            let r = rodar(&c, &[caminho.to_str().unwrap()]);
            (r.sucesso
                || !r.stderr.contains(contexto)
                || !r.stderr.contains(escapado)
                || r.stderr.chars().any(|ch| ch.is_control() && ch != '\n')
                || config_texto(&c).is_some())
            .then(|| format!("{contexto}: sucesso={} stderr={:?}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4 (revisão). HOME que é symlink em loop com caractere de controle no nome: o erro de
/// `canonical_home` troca o controle por `?` no stderr.
#[test]
fn dir_set_escapa_controle_no_home_em_loop() {
    let c = cenario("home-loop-controle");
    let fonte = pasta(&c, "dotfiles");
    let home = c.raiz.join("home\u{1b}[31m");
    symlink(&home, &home).unwrap();
    assert!(
        std::fs::canonicalize(&home).is_err(),
        "premissa: o HOME do cenário é um loop"
    );
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &c.config_home)
        .env("XDG_STATE_HOME", c.raiz.join("state"))
        .current_dir(&c.raiz)
        .args(["dotfiles", "dir", "set", fonte.to_str().unwrap()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&saida.stderr);
    assert!(
        !saida.status.success()
            && stderr.contains("resolvendo o HOME")
            && stderr.contains("home?[31m")
            && !stderr.chars().any(|ch| ch.is_control() && ch != '\n')
            && config_texto(&c).is_none(),
        "stderr={stderr:?}"
    );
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

#[test]
fn recusa_pasta_em_segredo_nomeia_o_logico_sem_repetir_pasta_fonte() {
    let c = cenario("segredo-nomeado");
    let fonte = pasta(&c, "dotfiles");
    assert!(rodar(&c, &[fonte.to_str().unwrap()]).sucesso);
    let antes = config_texto(&c).unwrap();
    let casos = [
        (".ssh", "~/.ssh"),
        (".ssh/chaves", "~/.ssh"),
        (".config/gh", "~/.config/gh"),
        (".config/gh/x", "~/.config/gh"),
        (".claude-exemplo/x", "~/.claude-exemplo"),
        (".config/foo_history", "~/.config/foo_history"),
    ];
    let mut errados = Vec::new();
    for (rel, segredo) in casos {
        let p = pasta(&c, rel);
        let r = rodar(&c, &[p.to_str().unwrap()]);
        let esperado = format!(
            "a pasta-fonte {} está dentro do destino de {segredo}, um caminho de segredo ou credencial",
            p.display()
        );
        let repetiu =
            r.stderr.matches("pasta-fonte").count() != esperado.matches("pasta-fonte").count();
        if r.sucesso
            || !r.stderr.contains(&esperado)
            || repetiu
            || config_texto(&c).as_deref() != Some(antes.as_str())
        {
            errados.push(format!("{rel}: sucesso={} stderr={}", r.sucesso, r.stderr));
        }
    }
    assert!(errados.is_empty(), "{errados:#?}");
}

// ---- P-29 (a): o HOME é um symlink (`/home/u -> /data/u`) ----

#[test]
fn com_home_symlink_recusa_o_proprio_home() {
    let c = cenario_com_home_symlink("home-symlink-home");
    let real = std::fs::canonicalize(&c.home).unwrap();
    // Premissa: o caminho do `HOME` e o real são textos diferentes.
    assert_ne!(c.home, real);
    let casos = [c.home.clone(), real];
    let errados: Vec<String> = casos
        .iter()
        .filter_map(|caso| {
            let r = rodar(&c, &[caso.to_str().unwrap()]);
            let alterou = config_texto(&c).is_some();
            (r.sucesso || alterou || !r.stderr.contains("próprio HOME")).then(|| {
                format!(
                    "{caso:?}: sucesso={} alterou={alterou} stderr={}",
                    r.sucesso, r.stderr
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

#[test]
fn com_home_symlink_recusa_pasta_de_segredo() {
    let c = cenario_com_home_symlink("home-symlink-segredo");
    let fonte = pasta(&c, "dotfiles");
    assert!(rodar(&c, &[fonte.to_str().unwrap()]).sucesso);
    let antes = config_texto(&c).unwrap();
    let ssh = pasta(&c, ".ssh");
    let chaves = pasta(&c, ".ssh/chaves");
    // O caminho digitado pelo symlink e o real caem no mesmo lugar depois do `canonicalize`.
    let casos = [ssh, chaves, c.home.join(".ssh"), c.home.join(".ssh/chaves")];
    let errados: Vec<String> = casos
        .iter()
        .filter_map(|caso| {
            let r = rodar(&c, &[caso.to_str().unwrap()]);
            let alterou = config_texto(&c).as_deref() != Some(antes.as_str());
            (r.sucesso || alterou || !r.stderr.contains("segredo ou credencial")).then(|| {
                format!(
                    "{caso:?}: sucesso={} alterou={alterou} stderr={}",
                    r.sucesso, r.stderr
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// HOME que não existe (ou symlink quebrado): o `set` recusa dizendo que o HOME não resolve, sem
/// criar o config. O processo roda na raiz do cenário, porque o HOME não pode ser o diretório atual.
#[test]
fn home_que_nao_existe_recusa_dizendo_que_o_home_nao_resolve() {
    let c = cenario("home-inexistente");
    let fonte = pasta(&c, "dotfiles");
    let sumiu = c.raiz.join("sumiu");
    symlink(c.raiz.join("nao-existe"), &sumiu).unwrap();
    let errados: Vec<String> = [sumiu, c.raiz.join("outro-que-nao-existe")]
        .iter()
        .filter_map(|home| {
            let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", &c.config_home)
                .env("XDG_STATE_HOME", c.raiz.join("state"))
                .current_dir(&c.raiz)
                .args(["dotfiles", "dir", "set", fonte.to_str().unwrap()])
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&saida.stderr).into_owned();
            (saida.status.success()
                || config_texto(&c).is_some()
                || !stderr.contains("resolvendo o HOME"))
            .then(|| {
                format!(
                    "{home:?}: sucesso={} stderr={stderr}",
                    saida.status.success()
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Caracterização: com o HOME por symlink, uma pasta comum continua sendo gravada (pelo caminho
/// real). Passa de primeira; prende que a correção não recusa tudo.
#[test]
fn com_home_symlink_grava_uma_pasta_comum() {
    let c = cenario_com_home_symlink("home-symlink-comum");
    let fonte = pasta(&c, "dotfiles");
    let r = rodar(&c, &[c.home.join("dotfiles").to_str().unwrap()]);
    assert!(r.sucesso, "{}", r.stderr);
    let texto = config_texto(&c).expect("o config não foi criado");
    assert!(texto.contains(&linha_do_dir(&fonte)), "{texto}");
}

/// O `adopt` e o `link` recebem a pasta-fonte do config (por `canonicalize`) e o HOME da variável;
/// com o HOME por symlink, a pasta de segredo escrita à mão no config também tem de ser recusada.
/// A recusa vem do plano, antes da checagem de terminal (stdin é nulo no teste).
#[test]
fn com_home_symlink_adopt_e_link_recusam_fonte_em_pasta_de_segredo() {
    let c = cenario_com_home_symlink("home-symlink-adopt");
    let ssh = pasta(&c, ".ssh");
    std::fs::write(c.home.join(".bashrc"), "# teste\n").unwrap();
    escrever_config(&c, &format!("version = 1\n{}\n", linha_do_dir(&ssh)));
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.ssh, um caminho de segredo ou credencial",
        ssh.display()
    );
    let errados: Vec<String> = [["dotfiles", "adopt"], ["dotfiles", "link"]]
        .iter()
        .filter_map(|comando| {
            let r = rodar_comando(&c, comando, &[".bashrc"]);
            (r.sucesso
                || !r.stderr.contains("segredo ou credencial")
                || !r.stderr.contains(&esperado)
                || r.stderr.matches("pasta-fonte").count()
                    != esperado.matches("pasta-fonte").count())
            .then(|| format!("{comando:?}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (d), medido no #691: com `dotfiles_dir` inválido escrito à mão, os comandos que leem o
/// config falham dizendo QUAL arquivo e QUAL valor (`lendo <config>` + `dotfiles_dir: "<valor>"` +
/// o motivo), e não gravam nada. Caracterização: o código já fazia isso, então passa de primeira;
/// a prova é a tabela de mutações. O texto vem de `DirError` (`nodus-core/src/dotfiles.rs`).
#[test]
fn dotfiles_dir_invalido_a_mao_diz_o_arquivo_o_valor_e_o_motivo() {
    let casos = [
        (
            "~/dotfiles",
            "a pasta-fonte precisa ser um caminho absoluto",
        ),
        ("/a/../b", "a pasta-fonte tem componente inválido"),
    ];
    let comandos: [(&[&str], &[&str]); 2] = [
        (&["dotfiles"], &[]),
        (&["dotfiles", "dir", "set"], &["/tmp"]),
    ];
    let mut errados: Vec<String> = Vec::new();
    for (valor, motivo) in casos {
        for (comando, args) in comandos {
            let c = cenario("dir-invalido-a-mao");
            let conteudo = format!("version = 1\ndotfiles_dir = {valor:?}\n");
            escrever_config(&c, &conteudo);
            let r = rodar_comando(&c, comando, args);
            let esperado_arquivo = format!("lendo {}", arquivo_do_config(&c).display());
            let esperado_valor = format!("`dotfiles_dir`: {valor:?}: {motivo}");
            let intacto = config_texto(&c).as_deref() == Some(conteudo.as_str());
            if r.sucesso
                || !r.stderr.contains(&esperado_arquivo)
                || !r.stderr.contains(&esperado_valor)
                || !r.stdout.is_empty()
                || !intacto
            {
                errados.push(format!(
                    "{comando:?} com {valor:?}: sucesso={} intacto={intacto} stdout={:?} stderr={}",
                    r.sucesso, r.stdout, r.stderr
                ));
            }
        }
    }
    assert!(errados.is_empty(), "{errados:#?}");
}
