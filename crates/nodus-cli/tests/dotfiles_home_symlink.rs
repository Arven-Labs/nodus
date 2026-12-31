//! `nodusctl dotfiles` e `dotfiles link --all` pelo binário de verdade, com o `$HOME` por symlink
//! (`/home/u -> /data/u`, P-29 a2 e a3). Os outros testes de dotfiles resolvem a raiz do cenário,
//! então esse caso nunca era montado. `HOME`, `XDG_CONFIG_HOME` e `XDG_STATE_HOME` apontam para
//! pastas temporárias do teste.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Cenario {
    /// O que vai na variável `HOME`: o symlink.
    home: PathBuf,
    /// A pasta para onde o `HOME` aponta (caminho real, já resolvido).
    real: PathBuf,
    raiz: PathBuf,
    config_home: PathBuf,
}

fn cenario(nome: &str) -> Cenario {
    let raiz = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("dotfiles-home-symlink-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let real = raiz.join("dados/u");
    std::fs::create_dir_all(&real).unwrap();
    let home = raiz.join("home");
    symlink(&real, &home).unwrap();
    assert_ne!(
        home, real,
        "premissa: o HOME e o caminho real são textos diferentes"
    );
    assert_eq!(
        std::fs::canonicalize(&home).unwrap(),
        real,
        "premissa: o symlink do HOME resolve para a pasta real"
    );
    Cenario {
        config_home: raiz.join("config"),
        home,
        real,
        raiz,
    }
}

struct Saida {
    sucesso: bool,
    stdout: String,
    stderr: String,
}

/// Roda o `nodusctl` com o HOME dado, na raiz do cenário (o HOME pode não existir).
fn rodar(c: &Cenario, home: &Path, args: &[&str]) -> Saida {
    let saida = Command::new(env!("CARGO_BIN_EXE_nodusctl"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", &c.config_home)
        .env("XDG_STATE_HOME", c.raiz.join("state"))
        .current_dir(&c.raiz)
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

/// Config escrito à mão, com as permissões que o nodus exige (pasta 0700, arquivo 0600).
fn escrever_config(c: &Cenario, conteudo: &str) {
    let dir = c.config_home.join("nodus");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = dir.join("config.toml");
    std::fs::write(&arquivo, conteudo).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Lê `dotfiles --json` e devolve a entrada de `path`.
fn entrada(saida: &Saida, path: &str) -> serde_json::Value {
    assert!(saida.sucesso, "{}", saida.stderr);
    let lista: serde_json::Value = serde_json::from_str(&saida.stdout).unwrap();
    lista
        .as_array()
        .expect("o `--json` devia ser uma lista")
        .iter()
        .find(|e| e["path"] == path)
        .unwrap_or_else(|| panic!("sem a entrada {path}: {}", saida.stdout))
        .clone()
}

/// P-29 a2. Com o HOME por symlink e a pasta-fonte em `~/.ssh` (config à mão), o `link --all` pula
/// o item pela denylist: nada a ligar, saída 0. Com o HOME cru (a mutação) o item ficaria pronto e
/// o comando falharia por falta de terminal.
#[test]
fn link_all_com_home_symlink_pula_o_item_cuja_fonte_esta_em_pasta_de_segredo() {
    let c = cenario("link-all");
    let ssh = c.real.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::write(ssh.join(".bashrc"), "# teste\n").unwrap();
    escrever_config(
        &c,
        &format!("version = 1\ndotfiles_dir = {:?}\n", ssh.to_str().unwrap()),
    );
    let r = rodar(&c, &c.home, &["dotfiles", "link", "--all"]);
    assert!(r.sucesso, "{}", r.stderr);
    assert!(r.stdout.contains("Nada a ligar."), "{}", r.stdout);
    let linha = r
        .stdout
        .lines()
        .find(|l| l.contains(".bashrc: pulado:"))
        .unwrap_or_else(|| panic!("o .bashrc não aparece como pulado: {}", r.stdout));
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.ssh, um caminho de segredo ou credencial",
        ssh.display()
    );
    assert!(
        linha.contains(&esperado)
            && linha.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count(),
        "{linha}"
    );
    assert!(
        std::fs::symlink_metadata(c.real.join(".bashrc")).is_err(),
        "o link não devia ter sido criado"
    );
}

/// P-29 a3. O link que o `adopt`/`link` cria aponta para a pasta-fonte canônica
/// (`/data/u/dotfiles/...`); com o HOME por symlink isso não é "fora do HOME".
#[test]
fn relatorio_nao_marca_fora_do_home_o_link_para_a_pasta_fonte_com_home_symlink() {
    let c = cenario("relatorio-dentro");
    let fonte = c.real.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    symlink(fonte.join(".bashrc"), c.real.join(".bashrc")).unwrap();
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], fonte.join(".bashrc").to_str().unwrap(), "{e}");
    assert_eq!(e["outside_home"], false, "{e}");
}

/// P-29 a3, revisão: um link feito à mão com `ln -s ~/dotfiles/.bashrc ~/.bashrc` guarda o texto
/// cru do HOME (`/home/u/dotfiles/.bashrc`, aqui o caminho do symlink). Está dentro do HOME: o
/// kernel passa por ele. O relatório compara com o HOME cru e com o real.
#[test]
fn relatorio_nao_marca_fora_do_home_o_link_feito_a_mao_com_o_texto_cru_do_home() {
    let c = cenario("relatorio-texto-cru");
    let fonte = c.real.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let alvo_cru = c.home.join("dotfiles/.bashrc");
    symlink(&alvo_cru, c.real.join(".bashrc")).unwrap();
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], alvo_cru.to_str().unwrap(), "{e}");
    assert_eq!(e["outside_home"], false, "{e}");
}

/// Caracterização: um link para fora do HOME continua marcado, com o HOME por symlink. O alvo é
/// uma pasta irmã do HOME real (`dados/u2` ao lado de `dados/u`): o prefixo em texto é comum, mas
/// a comparação é por componente.
#[test]
fn relatorio_marca_fora_do_home_o_link_para_outra_pasta_com_home_symlink() {
    let c = cenario("relatorio-fora");
    let fora = c.raiz.join("dados/u2");
    std::fs::create_dir_all(&fora).unwrap();
    std::fs::write(fora.join(".bashrc"), "# teste\n").unwrap();
    symlink(fora.join(".bashrc"), c.real.join(".bashrc")).unwrap();
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["outside_home"], true, "{e}");
}

/// P-29 a3, limite do #622. `~/.bashrc -> ../home/x`: o kernel resolve a partir da pasta física do
/// link (`<raiz>/dados/u`), então o alvo cai em `<raiz>/dados/home/x`, fora do HOME real. Pelo texto
/// cru do HOME (`<raiz>/home`) o mesmo alvo daria `<raiz>/home/x`, dentro. O relatório marca "fora".
#[test]
fn relatorio_marca_fora_do_home_o_link_relativo_com_dois_pontos_que_so_a_forma_crua_veria_dentro() {
    let c = cenario("relatorio-dois-pontos");
    let alvo = "../home/x";
    let resolvido = c.real.parent().unwrap().join("home/x");
    std::fs::create_dir_all(resolvido.parent().unwrap()).unwrap();
    std::fs::write(&resolvido, "# teste\n").unwrap();
    symlink(alvo, c.real.join(".bashrc")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".bashrc")).unwrap(),
        resolvido,
        "premissa: o kernel leva o alvo para fora do HOME real"
    );
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], alvo, "{e}");
    assert_eq!(e["outside_home"], true, "{e}");
}

/// P-29 a3, o outro sentido. `~/.bashrc -> ../../home/x`: pela pasta física do link o alvo cai em
/// `<raiz>/home/x`, que é o próprio symlink do HOME, e o kernel o segue de volta para o HOME real.
/// Está dentro; só o HOME real sozinho diria "fora".
#[test]
fn relatorio_nao_marca_fora_do_home_o_link_com_dois_pontos_que_volta_pelo_symlink_do_home() {
    let c = cenario("relatorio-dois-pontos-volta");
    let alvo = "../../home/x";
    std::fs::write(c.real.join("x"), "# teste\n").unwrap();
    symlink(alvo, c.real.join(".bashrc")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".bashrc")).unwrap(),
        c.real.join("x"),
        "premissa: o kernel segue o symlink do HOME de volta para dentro do HOME real"
    );
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], alvo, "{e}");
    assert_eq!(e["outside_home"], false, "{e}");
}

/// P-29 a3, alvo absoluto: com `HOME` cru `<raiz>/home -> <raiz>/dados/u`, o alvo
/// `<raiz>/home/../home/x` passa pelo symlink do HOME antes do `..` e cai em
/// `<raiz>/dados/home/x`, fora do HOME real. A comparação léxica dizia "dentro".
#[test]
fn relatorio_marca_fora_do_home_o_alvo_absoluto_com_dois_pontos_depois_do_home_cru() {
    let c = cenario("relatorio-absoluto-dois-pontos");
    let alvo = c.home.join("../home/x");
    let resolvido = c.raiz.join("dados/home/x");
    std::fs::create_dir_all(resolvido.parent().unwrap()).unwrap();
    std::fs::write(&resolvido, "# teste\n").unwrap();
    symlink(&alvo, c.real.join(".bashrc")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".bashrc")).unwrap(),
        resolvido,
        "premissa: o kernel segue o symlink do HOME antes do `..` e sai do HOME real"
    );
    assert!(
        !resolvido.starts_with(&c.real),
        "premissa: o alvo resolvido está fora do HOME real"
    );
    let e = entrada(&rodar(&c, &c.home, &["dotfiles", "--json"]), ".bashrc");
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], alvo.to_str().unwrap(), "{e}");
    assert_eq!(e["outside_home"], true, "{e}");
}

/// P-29 a3, pasta do link com symlink intermediário: `~/.config -> <raiz>/stow/config` e o link
/// `~/.config/git/config -> ../x`. O kernel resolve o relativo a partir da pasta FÍSICA do link
/// (`<raiz>/stow/config/git`) e cai em `<raiz>/stow/config/x`, fora do HOME; pela pasta lógica
/// (`<HOME>/.config/git`) cairia dentro.
#[test]
fn relatorio_marca_fora_do_home_o_link_cujo_pai_tem_symlink_intermediario() {
    let c = cenario("relatorio-pai-symlink");
    let stow = c.raiz.join("stow/config");
    std::fs::create_dir_all(stow.join("git")).unwrap();
    std::fs::write(stow.join("x"), "# teste\n").unwrap();
    symlink(&stow, c.real.join(".config")).unwrap();
    symlink("../x", stow.join("git/config")).unwrap();
    let resolvido = std::fs::canonicalize(c.real.join(".config/git/config")).unwrap();
    assert_eq!(
        resolvido,
        stow.join("x"),
        "premissa: o kernel resolve pela pasta física e sai do HOME real"
    );
    let e = entrada(
        &rodar(&c, &c.home, &["dotfiles", "--json"]),
        ".config/git/config",
    );
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], "../x", "{e}");
    assert_eq!(e["outside_home"], true, "{e}");
}

/// P-29 a3, o outro sentido do pai symlinkado: `~/.config -> ~/dotfiles/config` (dentro do HOME) e
/// o link `~/.config/git/config -> ../../../x`. Pela pasta FÍSICA (`~/dotfiles/config/git`) o alvo
/// sobe três níveis e cai em `~/x`, dentro; pela lógica (`~/.config/git`) subiria para o pai do
/// HOME, fora. Prova que o relatório resolve pela pasta física nos dois sentidos.
#[test]
fn relatorio_nao_marca_fora_do_home_o_link_com_pai_symlinkado_para_dentro() {
    let c = cenario("relatorio-pai-symlink-dentro");
    let dentro = c.real.join("dotfiles/config");
    std::fs::create_dir_all(dentro.join("git")).unwrap();
    std::fs::write(c.real.join("x"), "# teste\n").unwrap();
    symlink(&dentro, c.real.join(".config")).unwrap();
    symlink("../../../x", dentro.join("git/config")).unwrap();
    let resolvido = std::fs::canonicalize(c.real.join(".config/git/config")).unwrap();
    assert_eq!(
        resolvido,
        c.real.join("x"),
        "premissa: o kernel resolve pela pasta física e cai dentro do HOME real"
    );
    let e = entrada(
        &rodar(&c, &c.home, &["dotfiles", "--json"]),
        ".config/git/config",
    );
    assert_eq!(e["kind"], "symlink", "{e}");
    assert_eq!(e["target"], "../../../x", "{e}");
    assert_eq!(e["outside_home"], false, "{e}");
}

/// Caracterização: o relatório é só leitura e segue rodando com um HOME que não existe (tudo
/// "ausente"), como antes de o `canonical_home` existir.
#[test]
fn relatorio_roda_com_home_que_nao_existe() {
    let c = cenario("relatorio-home-inexistente");
    let sumiu = c.raiz.join("nao-existe");
    let r = rodar(&c, &sumiu, &["dotfiles", "--json"]);
    assert!(r.sucesso, "{}", r.stderr);
    let lista: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
    let lista = lista.as_array().expect("o `--json` devia ser uma lista");
    assert!(!lista.is_empty(), "{}", r.stdout);
    let nao_ausentes: Vec<&serde_json::Value> =
        lista.iter().filter(|e| e["kind"] != "missing").collect();
    assert!(nao_ausentes.is_empty(), "{nao_ausentes:#?}");
}

// ---- P-29 a1: o `history undo` revalida a pasta-fonte do histórico ----

/// Monta o estado de um `adopt` ou `link` já feito (`~/.bashrc -> <dir>/.bashrc`, com o arquivo na
/// pasta-fonte) e uma linha v4 escrita à mão no histórico com `dir = <real>/<dir_rel>`: o histórico
/// não é assinado, então o `dir` pode ser qualquer um. Roda `history undo 1` sem terminal. Com
/// `texto_cru`, o `dir` gravado no histórico usa o texto do `HOME` (o symlink) no lugar do real.
fn desfazer_com_dir_do_historico(nome: &str, acao: &str, dir_rel: &str, texto_cru: bool) -> Saida {
    let c = cenario(nome);
    let real = c.real.join(dir_rel);
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join(".bashrc"), "# teste\n").unwrap();
    let dir = if texto_cru {
        c.home.join(dir_rel)
    } else {
        real
    };
    desfazer_com_historico_de(&c, acao, &dir)
}

/// Grava a linha v4 do histórico dizendo que a ação `acao` foi feita com essa pasta-fonte.
fn escrever_historico_dotfile(c: &Cenario, acao: &str, dir: &Path) {
    let linha = serde_json::json!({
        "version": 4,
        "at_unix": 1,
        "command": ["nodusctl", "dotfiles", acao, "--", ".bashrc"],
        "requested": [".bashrc"],
        "installed": [".bashrc"],
        "still_missing": [],
        "result": {"status": "ok"},
        "action": acao,
        "manager": "dotfiles",
        "dir": dir.to_str().unwrap(),
    });
    let pasta = c.raiz.join("state/nodus");
    std::fs::create_dir_all(&pasta).unwrap();
    std::fs::set_permissions(&pasta, std::fs::Permissions::from_mode(0o700)).unwrap();
    let arquivo = pasta.join("history.jsonl");
    std::fs::write(&arquivo, format!("{linha}\n")).unwrap();
    std::fs::set_permissions(&arquivo, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// O `~/.bashrc` aponta para `<dir>/.bashrc` (o arquivo já existe lá) e o histórico, escrito à mão,
/// diz que a ação `acao` foi feita com essa pasta-fonte. Roda `history undo 1` sem terminal.
fn desfazer_com_historico_de(c: &Cenario, acao: &str, dir: &Path) -> Saida {
    symlink(dir.join(".bashrc"), c.real.join(".bashrc")).unwrap();
    escrever_historico_dotfile(c, acao, dir);
    rodar(c, &c.home, &["history", "undo", "1"])
}

/// P-29 a1. Com o HOME por symlink, um `dir` de segredo vindo do histórico é recusado pela
/// revalidação, antes da checagem de terminal (stdin é nulo no teste). Com o HOME cru (a mutação)
/// o plano passa e o comando só falha por falta de terminal.
#[test]
fn undo_com_home_symlink_recusa_dir_de_segredo_vindo_do_historico() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .flat_map(|acao| [".ssh", ".gnupg"].map(|dir| (*acao, dir)))
        .filter_map(|(acao, dir)| {
            let nome = format!("undo-segredo-{acao}{dir}");
            let r = desfazer_com_dir_do_historico(&nome, acao, dir, false);
            (r.sucesso || !r.stderr.contains("segredo ou credencial"))
                .then(|| format!("{acao} {dir}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a1, revisão do auditor: o `dir` do histórico escrito com o texto cru do HOME
/// (`/home/u/.ssh`) também é recusado; trocar o HOME cru pelo real só moveria o furo para esta
/// forma. A revalidação vale contra as duas.
#[test]
fn undo_com_home_symlink_recusa_dir_de_segredo_escrito_com_o_texto_cru_do_home() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .flat_map(|acao| [".ssh", ".config/gh"].map(|dir| (*acao, dir)))
        .filter_map(|(acao, dir)| {
            let nome = format!("undo-cru-{acao}{}", dir.replace('/', "-"));
            let c = cenario(&nome);
            let real = c.real.join(dir);
            std::fs::create_dir_all(&real).unwrap();
            std::fs::write(real.join(".bashrc"), "# teste\n").unwrap();
            let cru = c.home.join(dir);
            let r = desfazer_com_historico_de(&c, acao, &cru);
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/{dir} ({}), um caminho de segredo ou credencial",
                cru.display(),
                real.display()
            );
            (r.sucesso
                || !r.stderr.contains(&esperado)
                || r.stderr.matches("pasta-fonte").count()
                    != esperado.matches("pasta-fonte").count())
            .then(|| format!("{acao} {dir}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (validate_dir nomeia o segredo). Se a resolução do destino do segredo falha (loop), a
/// recusa continua fechada e a mensagem mostra só o nome lógico, sem "resolvendo" nem parênteses.
#[test]
fn undo_com_segredo_em_loop_mostra_so_o_logico() {
    let c = cenario("undo-segredo-loop");
    symlink(".ssh", c.real.join(".ssh")).unwrap();
    let cru = c.home.join(".ssh/chaves");
    let r = desfazer_com_historico_de(&c, "link", &cru);
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.ssh, um caminho de segredo ou credencial",
        cru.display()
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && !r.stderr.contains("resolvendo")
            && !r.stderr.contains("~/.ssh ("),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// Caracterização: com o HOME por symlink, um `dir` comum do histórico passa pela revalidação e o
/// comando só para na falta de terminal, sem tocar o link.
#[test]
fn undo_com_home_symlink_aceita_dir_comum_do_historico_e_para_no_terminal() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let nome = format!("undo-comum-{acao}");
            let r = desfazer_com_dir_do_historico(&nome, acao, "dotfiles", false);
            let nome_cru = format!("undo-comum-cru-{acao}");
            let cru = desfazer_com_dir_do_historico(&nome_cru, acao, "dotfiles", true);
            [("real", r), ("cru", cru)]
                .into_iter()
                .find(|(_, r)| r.sucesso || !r.stderr.contains("sem terminal interativo"))
                .map(|(forma, r)| {
                    format!("{acao} {forma}: sucesso={} stderr={}", r.sucesso, r.stderr)
                })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

// ---- P-29 a4: pasta de segredo que é ela própria um symlink ----

/// `~/.ssh -> <raiz>/cofre/ssh` (fora do HOME): a pasta de segredo mora fora do HOME, e o `dir`
/// canônico `<raiz>/cofre/ssh/dot` não está "dentro de `~/.ssh`" por texto. A pasta `dot` tem um
/// `.bashrc`; `~/.bashrc` é um arquivo comum (para o `adopt`).
fn cenario_com_ssh_symlink(nome: &str) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let cofre = c.raiz.join("cofre/ssh");
    let dir = cofre.join("dot");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
    symlink(&cofre, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh")).unwrap(),
        cofre,
        "premissa: ~/.ssh resolve para o cofre, fora do HOME"
    );
    assert!(
        !cofre.starts_with(&c.real),
        "premissa: o cofre está fora do HOME real"
    );
    (c, dir)
}

fn config_com_dir(c: &Cenario, dir: &Path) {
    escrever_config(
        c,
        &format!("version = 1\ndotfiles_dir = {:?}\n", dir.to_str().unwrap()),
    );
}

fn recusou_por_segredo(r: &Saida) -> bool {
    !r.sucesso && r.stderr.contains("segredo ou credencial")
}

/// P-29 a4. `dir set` recusa uma pasta que mora dentro do destino de `~/.ssh`.
#[test]
fn dir_set_recusa_pasta_dentro_do_destino_de_uma_pasta_de_segredo_que_e_symlink() {
    let (c, dir) = cenario_com_ssh_symlink("a4-dir-set");
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", dir.to_str().unwrap()],
    );
    assert!(
        recusou_por_segredo(&r),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    // A recusa diz o nome lógico `~/.ssh` e o destino resolvido (P-29, decisão do dono).
    let destino = std::fs::canonicalize(c.real.join(".ssh")).unwrap();
    let frase = format!("está dentro do destino de ~/.ssh ({})", destino.display());
    assert!(
        r.stderr.contains(&frase),
        "esperava {frase:?} em {}",
        r.stderr
    );
    let absoluto = c.real.join(".ssh").display().to_string();
    assert!(
        !r.stderr.contains(&absoluto),
        "o caminho lógico absoluto não devia aparecer: {}",
        r.stderr
    );
}

/// P-29 a4. `adopt` e `link` com o `dotfiles_dir` do config (escrito à mão) no destino de `~/.ssh`.
#[test]
fn adopt_e_link_recusam_pasta_fonte_dentro_do_destino_de_uma_pasta_de_segredo_que_e_symlink() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|comando| {
            let (c, dir) = cenario_com_ssh_symlink(&format!("a4-{comando}"));
            if *comando == "adopt" {
                std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
            }
            config_com_dir(&c, &dir);
            let r = rodar(&c, &c.home, &["dotfiles", comando, ".bashrc"]);
            (!recusou_por_segredo(&r))
                .then(|| format!("{comando}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4. `link --all` também recusa (a checagem roda uma vez, antes do laço).
#[test]
fn link_all_recusa_pasta_fonte_dentro_do_destino_de_uma_pasta_de_segredo_que_e_symlink() {
    let (c, dir) = cenario_com_ssh_symlink("a4-link-all");
    config_com_dir(&c, &dir);
    let r = rodar(&c, &c.home, &["dotfiles", "link", "--all"]);
    assert!(
        recusou_por_segredo(&r),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4. O `undo` revalida o `dir` do histórico (escrito à mão) contra o destino de `~/.ssh`.
#[test]
fn undo_recusa_dir_dentro_do_destino_de_uma_pasta_de_segredo_que_e_symlink() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let (c, dir) = cenario_com_ssh_symlink(&format!("a4-undo-{acao}"));
            let r = desfazer_com_historico_de(&c, acao, &dir);
            (!recusou_por_segredo(&r))
                .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4. Se `~/.ssh` não resolve (loop de symlink), a checagem falha fechada, e diz qual erro.
#[test]
fn pasta_de_segredo_em_loop_de_symlink_falha_fechado() {
    let c = cenario("a4-loop");
    symlink(".ssh", c.real.join(".ssh")).unwrap();
    let outra = c.raiz.join("outra");
    std::fs::create_dir_all(&outra).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", outra.to_str().unwrap()],
    );
    assert!(
        !r.sucesso && r.stderr.contains("resolvendo") && r.stderr.contains(".ssh"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// Caracterização: com `~/.ssh` por symlink, uma pasta comum de fora do HOME continua aceita no
/// `dir set` e no `link`, e o `undo` de uma ligação cuja pasta-fonte foi apagada ainda chega à
/// confirmação (a camada resolvida só vale quando a pasta existe).
#[test]
fn com_pasta_de_segredo_symlink_uma_pasta_comum_e_a_fonte_apagada_continuam_funcionando() {
    let (c, _) = cenario_com_ssh_symlink("a4-caracterizacao");
    let comum = c.raiz.join("outra/dot");
    std::fs::create_dir_all(&comum).unwrap();
    std::fs::write(comum.join(".bashrc"), "# teste\n").unwrap();
    let definir = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", comum.to_str().unwrap()],
    );
    assert!(definir.sucesso, "{}", definir.stderr);
    let ligar = rodar(&c, &c.home, &["dotfiles", "link", ".bashrc"]);
    assert!(
        !ligar.sucesso && ligar.stderr.contains("sem terminal interativo"),
        "{}",
        ligar.stderr
    );
    let apagada = c.raiz.join("apagada");
    let r = desfazer_com_historico_de(&c, "link", &apagada);
    assert!(
        !r.sucesso && r.stderr.contains("sem terminal interativo"),
        "{}",
        r.stderr
    );
}

/// Revisão do #632 (I1). Um `dir` do histórico que é um atalho para `~/.ssh` **comum** (não symlink)
/// tem destino canônico dentro do HOME; só a validação do destino resolvido o recusa.
#[test]
fn undo_recusa_dir_que_e_atalho_para_uma_pasta_de_segredo_comum() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let c = cenario(&format!("a4-atalho-comum-{acao}"));
            let ssh = c.real.join(".ssh");
            std::fs::create_dir_all(&ssh).unwrap();
            std::fs::write(ssh.join(".bashrc"), "# teste\n").unwrap();
            let atalho = c.raiz.join("atalho");
            symlink(&ssh, &atalho).unwrap();
            let r = desfazer_com_historico_de(&c, acao, &atalho);
            (!recusou_por_segredo(&r))
                .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Revisão do #632 (I3). O `dir set` e o `undo` canonicalizam o `dir` antes de checar: um atalho
/// para dentro do cofre de `~/.ssh` (symlink) é recusado, e o texto do atalho não basta.
#[test]
fn dir_set_e_undo_canonicalizam_um_atalho_antes_de_checar_o_destino_da_pasta_de_segredo() {
    let (c, dir) = cenario_com_ssh_symlink("a4-atalho-no-cofre");
    let cofre = dir.parent().unwrap().to_path_buf();
    let atalho = c.raiz.join("atalho");
    symlink(&cofre, &atalho).unwrap();
    let via_atalho = atalho.join("dot");
    let definir = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", via_atalho.to_str().unwrap()],
    );
    let desfazer = desfazer_com_historico_de(&c, "adopt", &via_atalho);
    let errados: Vec<String> = [("dir set", definir), ("undo", desfazer)]
        .into_iter()
        .filter(|(_, r)| !recusou_por_segredo(r))
        .map(|(nome, r)| format!("{nome}: sucesso={} stderr={}", r.sucesso, r.stderr))
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Revisão do #632 (I2). `~/.claude` também é uma pasta de nome fixo: se for symlink, o destino dela
/// conta como segredo.
#[test]
fn dir_set_recusa_pasta_dentro_do_destino_de_dot_claude_que_e_symlink() {
    let c = cenario("a4-claude");
    let destino = c.raiz.join("c/claude");
    let dir = destino.join("dot");
    std::fs::create_dir_all(&dir).unwrap();
    symlink(&destino, c.real.join(".claude")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", dir.to_str().unwrap()],
    );
    assert!(
        recusou_por_segredo(&r),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    // A mensagem nomeia o segredo que bateu (`.claude` não é o 1º item) e o destino resolvido.
    let destino = std::fs::canonicalize(c.real.join(".claude")).unwrap();
    let frase = format!(
        "está dentro do destino de ~/.claude ({})",
        destino.display()
    );
    assert!(
        r.stderr.contains(&frase),
        "esperava {frase:?} em {}",
        r.stderr
    );
    let absoluto = c.real.join(".claude").display().to_string();
    assert!(
        !r.stderr.contains(&absoluto),
        "o caminho lógico absoluto não devia aparecer: {}",
        r.stderr
    );
}

/// Revisão do #632 (I4). Um erro ao resolver o `dir` do histórico que não é "não existe" (aqui, um
/// loop de symlink, `ELOOP`) falha fechado no `undo`, dizendo qual pasta.
#[test]
fn undo_falha_fechado_se_o_dir_do_historico_nao_resolve() {
    let c = cenario("a4-undo-eloop");
    let laco = c.raiz.join("laco");
    symlink("laco", &laco).unwrap();
    let r = desfazer_com_historico_de(&c, "link", &laco.join("x"));
    assert!(
        !r.sucesso && r.stderr.contains("resolvendo a pasta-fonte"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// Revisão do #632 (2ª leitura, I2). Um `dir` do histórico com um componente que é arquivo comum
/// (`ENOTDIR`) também é "ausente", como no `check_source_dir`: a ligação ainda chega à confirmação.
#[test]
fn undo_trata_dir_com_componente_arquivo_como_pasta_ausente() {
    let c = cenario("a4-undo-enotdir");
    let arquivo = c.raiz.join("arquivo-comum");
    std::fs::write(&arquivo, "não é pasta\n").unwrap();
    let r = desfazer_com_historico_de(&c, "link", &arquivo.join("x"));
    assert!(
        !r.sucesso && r.stderr.contains("sem terminal interativo"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// Revisão do #632 (I5). `~/.config` que é um arquivo comum (então `~/.config/gh` não existe) não
/// pode travar todo comando de pasta-fonte: isso é "ausente", como `NotFound`.
#[test]
fn config_que_e_arquivo_comum_nao_trava_o_dir_set() {
    let c = cenario("a4-config-arquivo");
    std::fs::write(c.real.join(".config"), "não é pasta\n").unwrap();
    let outra = c.raiz.join("outra");
    std::fs::create_dir_all(&outra).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", outra.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
}

// ---- P-29 a4b: pasta-fonte que CONTÉM o destino de uma pasta de segredo que é symlink ----

/// A pasta de segredo `segredo` (`.ssh` ou `.config/gh`, relativa ao HOME) é um symlink para
/// `<raiz>/dotfiles/<nome>`: o destino mora DENTRO da pasta-fonte `<raiz>/dotfiles` (o layout de
/// quem versiona os dotfiles com stow). Devolve a pasta-fonte, que tem um `.bashrc`.
fn cenario_com_segredo_dentro_da_fonte(nome: &str, segredo: &str) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&destino).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let ponto = c.real.join(segredo);
    std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
    symlink(&destino, &ponto).unwrap();
    assert_eq!(
        std::fs::canonicalize(&ponto).unwrap(),
        destino,
        "premissa: o segredo resolve para dentro da pasta-fonte"
    );
    assert!(
        destino.starts_with(&fonte) && !fonte.starts_with(&c.real),
        "premissa: o destino está dentro da pasta-fonte, e ela fora do HOME"
    );
    (c, fonte)
}

fn recusou_por_conter(r: &Saida, c: &Cenario, segredo: &str) -> bool {
    let destino = std::fs::canonicalize(c.real.join(segredo)).unwrap();
    let frase = format!(
        "contém ~/{segredo} ({}), um caminho de segredo ou credencial",
        destino.display()
    );
    let absoluto = format!("contém {}", c.real.join(segredo).display());
    // A frase da recusa "dentro" seria falsa aqui: a pasta contém o segredo, não está dentro dele.
    !r.sucesso
        && r.stderr.contains(&frase)
        && !r.stderr.contains(&absoluto)
        && r.stderr.contains("Aponte `dotfiles_dir`")
        && !r.stderr.contains("está dentro de")
}

/// P-29 a4 (variantes da denylist). Um arquivo na pasta-fonte `<raiz>/dotfiles` (fora do HOME) e
/// `~/<variante>` é um symlink que aponta para ele. A variante está no primeiro nível do HOME e
/// casa com `.claude*` ou `*_history`.
fn cenario_com_variante_na_fonte(nome: &str, variante: &str) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let ponto = c.real.join(variante);
    std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
    symlink(&destino, &ponto).unwrap();
    assert_eq!(
        std::fs::canonicalize(&ponto).unwrap(),
        destino,
        "premissa: a variante resolve para dentro da pasta-fonte"
    );
    assert!(
        destino.starts_with(&fonte) && !fonte.starts_with(&c.real),
        "premissa: o destino está dentro da pasta-fonte, e ela fora do HOME"
    );
    (c, fonte)
}

/// P-29 a4 (variantes). `.claude*` e `*_history` no primeiro nível do HOME também resolvem o
/// symlink: `dir set` recusa a pasta-fonte que contém o destino e não grava o config.
#[test]
fn dir_set_recusa_pasta_que_contem_o_destino_de_variantes_da_denylist() {
    let errados: Vec<String> = [".claude.json", ".bash_history"]
        .iter()
        .filter_map(|variante| {
            let nome = format!("a4-variante-dir-set-{}", variante.trim_start_matches('.'));
            let (c, fonte) = cenario_com_variante_na_fonte(&nome, variante);
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, variante) || config_foi_escrito(&c))
                .then(|| format!("{variante}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4 (variantes). `adopt`, `link` e `link --all` com o `dotfiles_dir` do config contendo o
/// destino também recusam.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_com_variante_de_segredo() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"], ".claude.json"),
        ("link", vec![".bashrc"], ".bash_history"),
        ("link", vec!["--all"], ".claude.json"),
    ]
    .iter()
    .filter_map(|(comando, resto, variante)| {
        let nome = format!("a4-variante-{comando}-{}", variante.trim_start_matches('.'));
        let (c, fonte) = cenario_com_variante_na_fonte(&nome, variante);
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        (!recusou_por_conter(&r, &c, variante)).then(|| {
            format!(
                "{comando} {resto:?} {variante}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4 (variantes, revisão). Nome de variante fora de UTF-8 ainda casa pelos bytes ASCII e o
/// destino dentro da pasta-fonte é recusado.
#[test]
fn dir_set_recusa_variante_com_nome_fora_de_utf8() {
    let c = cenario("a4-variante-nao-utf8");
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    let nome = OsString::from_vec(b".claude-\xff".to_vec());
    symlink(&destino, c.real.join(&nome)).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.claude-\u{fffd} ({}), um caminho de segredo ou credencial",
        destino.display()
    );
    assert!(
        !r.sucesso
            && r.stderr.contains("segredo ou credencial")
            && r.stderr.contains(&frase)
            && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (variantes, revisão). Variante pendurada apontando para dentro da pasta-fonte também é
/// resolvida e recusada antes de o destino existir.
#[test]
fn dir_set_recusa_variante_pendurada_com_destino_na_fonte() {
    let c = cenario("a4-variante-pendurada");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let alvo = fonte.join("segredo-versionado");
    symlink(&alvo, c.real.join(".bash_history")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".bash_history"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: o symlink da variante está pendurado"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.bash_history ({}), um caminho de segredo ou credencial",
        alvo.display()
    );
    assert!(
        !r.sucesso
            && r.stderr.contains("segredo ou credencial")
            && r.stderr.contains(&frase)
            && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (variantes, revisão). O `history undo` também recusa um `dir` dentro do destino de uma
/// variante symlink (lado "dentro", `check_source_dir_inside`).
#[test]
fn undo_recusa_dir_dentro_do_destino_de_uma_variante_symlink() {
    let c = cenario("a4-variante-undo");
    let destino = c.raiz.join("cofre/hist");
    let dentro = destino.join("dot");
    std::fs::create_dir_all(&dentro).unwrap();
    symlink(&destino, c.real.join(".bash_history")).unwrap();
    let r = desfazer_com_historico_de(&c, "link", &dentro);
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.bash_history ({}), um caminho de segredo ou credencial",
        dentro.display(),
        destino.display()
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && r.stderr.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count(),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (variantes, revisão). HOME existente sem permissão de leitura faz `dir set` falhar
/// fechado antes de olhar as variantes (antes o erro de `read_dir` sumia).
#[test]
fn dir_set_falha_fechado_se_nao_consegue_listar_o_home() {
    let c = cenario("a4-home-sem-leitura");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::set_permissions(&c.real, std::fs::Permissions::from_mode(0o100)).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    std::fs::set_permissions(&c.real, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !r.sucesso && r.stderr.contains("listando o HOME") && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (variantes, revisão). O destino de uma variante symlink com caractere de controle no
/// nome não sai cru no stderr: vira `?` antes de ir para a tela.
#[test]
fn dir_set_escapa_controle_no_destino_de_variante() {
    let c = cenario("a4-variante-controle-destino");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let alvo = fonte.join("segredo\u{1b}[31m");
    std::fs::write(&alvo, "token\n").unwrap();
    symlink(&alvo, c.real.join(".bash_history")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains("segredo?[31m")
            && !r.stderr.chars().any(|ch| ch.is_control() && ch != '\n')
            && !config_foi_escrito(&c),
        "sucesso={} stderr={:?}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (variantes, revisão). O nome da variante em loop com caractere de controle também não
/// sai cru no stderr do erro de resolução.
#[test]
fn dir_set_escapa_controle_no_nome_de_variante_em_loop() {
    let c = cenario("a4-variante-controle-nome");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let ponto = c.real.join(".bash\u{1b}[31m_history");
    symlink(&ponto, &ponto).unwrap();
    assert!(
        std::fs::canonicalize(&ponto).is_err(),
        "premissa: o symlink da variante é um loop em vez de resolver"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!("resolvendo {}", c.real.join(".bash?[31m_history").display());
    assert!(
        !r.sucesso
            && r.stderr.contains(&frase)
            && !r.stderr.chars().any(|ch| ch.is_control() && ch != '\n')
            && !config_foi_escrito(&c),
        "sucesso={} stderr={:?}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4 (revisão). O `history undo` mostra o alvo do symlink lido do disco (`WrongTarget`) com
/// controle trocado por `?`, tanto no `adopt` quanto no `link`.
#[test]
fn undo_escapa_controle_no_alvo_do_symlink() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let c = cenario(&format!("a4-undo-alvo-controle-{acao}"));
            let dir = c.raiz.join("dotfiles");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
            let alvo = "/tmp/alvo\u{1b}[31m";
            symlink(alvo, c.real.join(".bashrc")).unwrap();
            escrever_historico_dotfile(&c, acao, &dir);
            let r = rodar(&c, &c.home, &["history", "undo", "1"]);
            let frase = "o symlink aponta para /tmp/alvo?[31m, não para";
            (!(!r.sucesso
                && r.stderr.contains(frase)
                && !r.stderr.chars().any(|ch| ch.is_control() && ch != '\n')))
            .then(|| format!("{acao}: sucesso={} stderr={:?}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Controle: variante comum (arquivo regular, sem symlink) e variante symlink apontando para FORA
/// da pasta-fonte não recusam uma pasta-fonte dentro do HOME.
#[test]
fn variantes_comuns_no_home_nao_recusam_pasta_fonte_dentro_do_home() {
    let c = cenario("a4-variante-controle");
    let fonte = c.real.join("dotfiles");
    let cofre = c.raiz.join("cofre");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(&cofre).unwrap();
    std::fs::write(cofre.join("hist"), "ls\n").unwrap();
    std::fs::write(c.real.join(".claude.json"), "{}\n").unwrap();
    symlink(cofre.join("hist"), c.real.join(".bash_history")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c));
}

/// P-29 (history aninhada). `*_history` em subpasta do HOME (`.config/fish/fish_history` etc.)
/// também resolve o symlink: `dir set` recusa a pasta-fonte que contém o destino e não grava o
/// config.
#[test]
fn dir_set_recusa_pasta_que_contem_o_destino_de_history_aninhada() {
    let errados: Vec<String> = [".config/fish/fish_history", ".local/share/app/app_history"]
        .iter()
        .filter_map(|variante| {
            let nome = format!(
                "a4-aninhada-dir-set-{}",
                variante.rsplit('/').next().unwrap()
            );
            let (c, fonte) = cenario_com_variante_na_fonte(&nome, variante);
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, variante) || config_foi_escrito(&c))
                .then(|| format!("{variante}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (history aninhada). `adopt`, `link` e `link --all` com o `dotfiles_dir` do config
/// contendo o destino de um `*_history` aninhado também recusam.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_com_history_aninhada() {
    let variante = ".config/fish/fish_history";
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .filter_map(|(comando, resto)| {
        let nome = format!("a4-aninhada-{comando}-{}", resto.join("-"));
        let (c, fonte) = cenario_com_variante_na_fonte(&nome, variante);
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        (!recusou_por_conter(&r, &c, variante)).then(|| {
            format!(
                "{comando} {resto:?}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (history aninhada). O `history undo` recusa um `dir` dentro do destino de um `*_history`
/// aninhado que é symlink (lado "dentro", `check_source_dir_inside`), nomeando o segredo lógico e
/// o destino resolvido.
#[test]
fn undo_recusa_dir_dentro_do_destino_de_history_aninhada() {
    let c = cenario("a4-aninhada-undo");
    let destino = c.raiz.join("cofre/hist");
    let dentro = destino.join("dot");
    std::fs::create_dir_all(&dentro).unwrap();
    std::fs::create_dir_all(c.real.join(".config/fish")).unwrap();
    symlink(&destino, c.real.join(".config/fish/fish_history")).unwrap();
    let r = desfazer_com_historico_de(&c, "link", &dentro);
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.config/fish/fish_history ({}), um caminho de segredo ou credencial",
        dentro.display(),
        destino.display()
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && r.stderr.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count(),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (history aninhada). Um diretório comum com nome `*_history` (não symlink) também é segredo:
/// `dir set` e `history undo` recusam uma pasta-fonte dentro dele, mesmo o `validate_dir` léxico
/// deixando passar (o último componente da pasta-fonte não termina em `_history`).
#[test]
fn dir_set_e_undo_recusam_pasta_dentro_de_history_aninhada_que_e_pasta() {
    let errados: Vec<String> = ["dir-set", "undo"]
        .iter()
        .filter_map(|comando| {
            let c = cenario(&format!("a4-aninhada-dentro-{comando}"));
            let segredo = c.real.join(".config/foo_history");
            let dentro = segredo.join("dot");
            std::fs::create_dir_all(&dentro).unwrap();
            let r = if *comando == "dir-set" {
                rodar(
                    &c,
                    &c.home,
                    &["dotfiles", "dir", "set", dentro.to_str().unwrap()],
                )
            } else {
                desfazer_com_historico_de(&c, "link", &dentro)
            };
            let frase = "está dentro do destino de ~/.config/foo_history, um caminho de segredo ou credencial";
            let recusou = !r.sucesso
                && r.stderr.contains(frase)
                && r.stderr.contains("segredo ou credencial")
                && !config_foi_escrito(&c);
            (!recusou).then(|| format!("{comando}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (history aninhada). Um `*_history` aninhado regular (sem symlink) dentro da pasta-fonte
/// também é recusado pelo caminho léxico: a pasta-fonte o contém.
#[test]
fn dir_set_recusa_pasta_que_contem_history_aninhada_regular() {
    let c = cenario("a4-aninhada-regular");
    let fonte = c.real.join(".config/fish");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join("fish_history"), "ls\n").unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(
                "contém ~/.config/fish/fish_history, um caminho de segredo ou credencial"
            )
            && r.stderr.contains("Aponte `dotfiles_dir`")
            && !r.stderr.contains("está dentro de")
            && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (history aninhada). Pasta symlinkada no caminho do `*_history` (layout stow, ex.:
/// `~/.config/fish -> ~/dotfiles/config/fish` ou `~/.local/share -> ~/dotfiles/data`) também é
/// percorrida quando o destino está na pasta-fonte: `dir set` recusa a pasta-fonte que contém o
/// histórico.
#[test]
fn dir_set_recusa_history_aninhada_atras_de_pasta_symlinkada() {
    let errados: Vec<String> = [
        (
            ".config/fish",
            "config/fish",
            "config/fish",
            ".config/fish/fish_history",
        ),
        (
            ".local/share",
            "data",
            "data/fish",
            ".local/share/fish/fish_history",
        ),
    ]
    .iter()
    .filter_map(|(pasta_no_home, pasta_na_fonte, pasta_do_alvo, segredo)| {
        let c = cenario(&format!(
            "a4-aninhada-symlink-{}",
            pasta_no_home.replace('.', "").replace('/', "-")
        ));
        let fonte = c.raiz.join("dotfiles");
        let alvo_dir = fonte.join(pasta_na_fonte);
        let alvo = fonte.join(pasta_do_alvo);
        std::fs::create_dir_all(&alvo).unwrap();
        let ponto = c.real.join(pasta_no_home);
        std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
        symlink(&alvo_dir, &ponto).unwrap();
        std::fs::write(alvo.join("fish_history"), "ls\n").unwrap();
        let r = rodar(
            &c,
            &c.home,
            &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
        );
        (!recusou_por_conter(&r, &c, segredo) || config_foi_escrito(&c))
            .then(|| format!("{pasta_no_home}: sucesso={} stderr={}", r.sucesso, r.stderr))
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// `~/.local/share -> <raiz>/cofre/alvo` (ou `~/.config/fish -> ...`), fora do HOME e da
/// pasta-fonte, com `<alvo>/[sub/]fish_history/key -> <fonte>/segredo-versionado`. O ancestral
/// symlinkado esconde um `*_history` cujo descendente aponta para a pasta-fonte. Devolve
/// `(cenario, fonte, segredo_logico)`.
fn cenario_com_history_atras_de_ancestral_symlinkado_para_fora(
    nome: &str,
    pasta_no_home: &str,
    subpasta: Option<&str>,
) -> (Cenario, PathBuf, String) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let alvo = c.raiz.join("cofre/alvo");
    let history = match subpasta {
        Some(sub) => alvo.join(sub).join("fish_history"),
        None => alvo.join("fish_history"),
    };
    std::fs::create_dir_all(&history).unwrap();
    symlink(&destino, history.join("key")).unwrap();
    let ponto = c.real.join(pasta_no_home);
    std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
    symlink(&alvo, &ponto).unwrap();
    let segredo_logico = match subpasta {
        Some(sub) => format!("{pasta_no_home}/{sub}/fish_history/key"),
        None => format!("{pasta_no_home}/fish_history/key"),
    };
    assert_eq!(
        std::fs::canonicalize(c.home.join(&segredo_logico)).unwrap(),
        destino,
        "premissa: o descendente resolve para dentro da pasta-fonte"
    );
    assert!(
        !alvo.starts_with(&c.real),
        "premissa: o alvo do ancestral symlinkado está fora do HOME real"
    );
    (c, fonte, segredo_logico)
}

/// P-29 (ancestral symlinkado de `*_history`). `~/.local/share -> fora` (com
/// `fish/fish_history/key -> <fonte>/segredo`) ou `~/.config/fish -> fora`: `dir set` recusa a
/// pasta-fonte que contém o destino do descendente e não grava o config.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_history_atras_de_ancestral_symlinkado_para_fora() {
    let errados: Vec<String> = [(".local/share", Some("fish")), (".config/fish", None)]
        .iter()
        .filter_map(|(pasta_no_home, subpasta)| {
            let nome = format!(
                "a4-hist-ancestral-dir-set-{}",
                pasta_no_home.replace(['.', '/'], "-").trim_start_matches('-')
            );
            let (c, fonte, segredo_logico) =
                cenario_com_history_atras_de_ancestral_symlinkado_para_fora(
                    &nome,
                    pasta_no_home,
                    *subpasta,
                );
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            let destino = std::fs::canonicalize(fonte.join("segredo-versionado")).unwrap();
            let esperado = format!(
                "a pasta-fonte {} contém ~/{segredo_logico} ({}), um caminho de segredo ou credencial",
                fonte.display(),
                destino.display()
            );
            (!(!r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c)))
                .then(|| format!("{pasta_no_home}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (ancestral symlinkado de `*_history`). `adopt`, `link` e `link --all` com o `dotfiles_dir`
/// do config contendo o destino do descendente atrás do ancestral symlinkado recusam.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_com_history_atras_de_ancestral_symlinkado_para_fora() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .filter_map(|(comando, resto)| {
        let nome = format!("a4-hist-ancestral-{comando}-{}", resto.join("-"));
        let (c, fonte, segredo_logico) =
            cenario_com_history_atras_de_ancestral_symlinkado_para_fora(
                &nome,
                ".local/share",
                Some("fish"),
            );
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        let destino = std::fs::canonicalize(fonte.join("segredo-versionado")).unwrap();
        let esperado = format!(
            "a pasta-fonte {} contém ~/{segredo_logico} ({}), um caminho de segredo ou credencial",
            fonte.display(),
            destino.display()
        );
        let sem_symlink_no_home = std::fs::symlink_metadata(c.real.join(".bashrc"))
            .map_or(true, |meta| !meta.file_type().is_symlink());
        (!(!r.sucesso && r.stderr.contains(&esperado) && sem_symlink_no_home)).then(|| {
            format!(
                "{comando} {resto:?}: sucesso={} symlink_no_home={} stderr={}",
                r.sucesso, !sem_symlink_no_home, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (ancestral symlinkado de `*_history`). `dir set` recusa uma pasta-fonte dentro do destino
/// do `*_history` escondido atrás do ancestral symlinkado para fora.
#[test]
fn dir_set_recusa_pasta_dentro_do_destino_de_history_atras_de_ancestral_symlinkado_para_fora() {
    let c = cenario("a4-hist-ancestral-dir-set-dentro");
    let alvo = c.raiz.join("cofre/alvo");
    let segredo = c.raiz.join("cofre/segredo");
    let dentro = segredo.join("dot");
    std::fs::create_dir_all(&dentro).unwrap();
    std::fs::create_dir_all(&alvo).unwrap();
    symlink(&segredo, alvo.join("fish_history")).unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    symlink(&alvo, c.real.join(".local/share")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", dentro.to_str().unwrap()],
    );
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.local/share/fish_history ({}), um caminho de segredo ou credencial",
        dentro.display(),
        segredo.display()
    );
    assert!(
        !r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (ancestral symlinkado de `*_history`). `history undo` recusa um `dir` dentro do destino do
/// `*_history` atrás do ancestral symlinkado para fora.
#[test]
fn undo_recusa_dir_dentro_do_destino_de_history_atras_de_ancestral_symlinkado_para_fora() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let c = cenario(&format!("a4-hist-ancestral-undo-{acao}"));
            let alvo = c.raiz.join("cofre/alvo");
            let segredo = c.raiz.join("cofre/segredo");
            let dir = segredo.join("dot");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
            std::fs::create_dir_all(&alvo).unwrap();
            symlink(&segredo, alvo.join("fish_history")).unwrap();
            std::fs::create_dir_all(c.real.join(".local")).unwrap();
            symlink(&alvo, c.real.join(".local/share")).unwrap();
            let r = desfazer_com_historico_de(&c, acao, &dir);
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/.local/share/fish_history ({}), um caminho de segredo ou credencial",
                dir.display(),
                segredo.display()
            );
            (!(!r.sucesso
                && r.stderr.contains(&esperado)
                && r.stderr.matches("pasta-fonte").count()
                    == esperado.matches("pasta-fonte").count()))
            .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Controle: um ancestral symlinkado para fora sem nenhum `*_history` (e com symlink comum apontando
/// para a pasta-fonte) não recusa a pasta-fonte dentro do HOME; a árvore externa seguida não vira
/// caminho negado.
#[test]
fn dir_set_aceita_pasta_fonte_com_ancestral_symlinkado_para_fora_sem_history() {
    let c = cenario("a4-hist-ancestral-controle");
    let fonte = c.real.join("dotfiles");
    let alvo = c.raiz.join("cofre/alvo");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    std::fs::create_dir_all(&alvo).unwrap();
    std::fs::write(alvo.join("comum"), "x\n").unwrap();
    symlink(fonte.join(".bashrc"), alvo.join("link-para-fonte")).unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    symlink(&alvo, c.real.join(".local/share")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c));
}

/// Controle (falso positivo): um `*_history` em árvore externa alcançada por symlink ancestral vira
/// variante da denylist, mas não recusa uma pasta-fonte fora dele.
#[test]
fn dir_set_aceita_pasta_fonte_com_history_externo_sem_relacao() {
    let c = cenario("a4-hist-ancestral-controle-externo");
    let fonte = c.real.join("dotfiles");
    let alvo = c.raiz.join("cofre/alvo");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    std::fs::create_dir_all(&alvo).unwrap();
    std::fs::write(alvo.join("outra_history"), "x\n").unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    symlink(&alvo, c.real.join(".local/share")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c));
}

/// P-29 (ancestral symlinkado de `*_history`). Erro de listagem dentro do destino externo seguido
/// falha fechado, como no HOME: o comando recusa e não grava o config.
#[test]
fn dir_set_falha_fechado_se_pasta_no_destino_de_symlink_ancestral_nao_pode_ser_lida() {
    let c = cenario("a4-hist-ancestral-externo-sem-leitura");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let alvo = c.raiz.join("cofre/alvo");
    let privada = alvo.join("privada");
    std::fs::create_dir_all(&privada).unwrap();
    std::fs::set_permissions(&privada, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    symlink(&alvo, c.real.join(".local/share")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    std::fs::set_permissions(&privada, std::fs::Permissions::from_mode(0o755)).unwrap();
    let esperado = format!("listando {}", c.real.join(".local/share/privada").display());
    assert!(
        !r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c),
        "sucesso={} stderr={:?}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (history aninhada). Pasta aninhada ilegível falha fechado, dizendo qual pasta, em vez de
/// ignorar a varredura.
#[test]
fn dir_set_falha_fechado_se_nao_consegue_listar_pasta_aninhada() {
    let c = cenario("a4-aninhada-sem-leitura");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    std::fs::set_permissions(
        c.real.join(".local"),
        std::fs::Permissions::from_mode(0o100),
    )
    .unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    std::fs::set_permissions(
        c.real.join(".local"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let frase = format!("listando {}", c.real.join(".local").display());
    assert!(
        !r.sucesso && r.stderr.contains(&frase) && !config_foi_escrito(&c),
        "sucesso={} stderr={:?}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (history aninhada). Erro que não é "ausente" ao resolver o destino de uma pasta symlinkada
/// (aqui sem permissão de busca num ancestral) falha fechado, como a pasta real.
#[test]
fn dir_set_falha_fechado_se_symlink_no_home_nao_resolve_por_permissao() {
    let c = cenario("a4-aninhada-symlink-sem-permissao");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let privado = c.raiz.join("privado");
    std::fs::create_dir_all(privado.join("config")).unwrap();
    std::fs::create_dir_all(c.real.join(".local")).unwrap();
    symlink(privado.join("config"), c.real.join(".local/share")).unwrap();
    std::fs::set_permissions(&privado, std::fs::Permissions::from_mode(0o000)).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    std::fs::set_permissions(&privado, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !r.sucesso
            && r.stderr.contains("resolvendo ")
            && r.stderr.contains(".local/share")
            && !config_foi_escrito(&c),
        "sucesso={} stderr={:?}",
        r.sucesso,
        r.stderr
    );
}

/// A recusa léxica (a pasta de segredo é comum, sem symlink): só o nome lógico, sem repetir o
/// destino quando ele coincide com o lógico.
fn recusou_por_conter_a_pasta(r: &Saida, c: &Cenario, segredo: &str) -> bool {
    let frase = format!("contém ~/{segredo}, um caminho de segredo ou credencial");
    let absoluto = format!("contém {}", c.real.join(segredo).display());
    !r.sucesso
        && r.stderr.contains(&frase)
        && !r.stderr.contains(&absoluto)
        && !r.stderr.contains(&format!("~/{segredo} ("))
        && r.stderr.contains("Aponte `dotfiles_dir`")
        && !r.stderr.contains("está dentro de")
}

fn config_foi_escrito(c: &Cenario) -> bool {
    c.config_home.join("nodus/config.toml").exists()
}

// ---- P-29: pasta de segredo é symlink para destino ainda inexistente (pendurado) ----

/// `~/.ssh -> <raiz>/dotfiles/ssh` (absoluto ou relativo a partir do HOME real), com o destino
/// ainda inexistente; a pasta-fonte tem um `.bashrc`. O `~/.ssh` é o symlink pendurado.
fn cenario_com_ssh_pendurado(nome: &str, relativo: bool) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let alvo = if relativo {
        PathBuf::from("../../dotfiles/ssh")
    } else {
        fonte.join("ssh")
    };
    symlink(&alvo, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.ssh pendurado não resolve"
    );
    if relativo {
        assert_eq!(
            std::fs::canonicalize(&fonte).unwrap(),
            std::fs::canonicalize(c.real.join("../../dotfiles")).unwrap(),
            "premissa: o alvo relativo cai na pasta-fonte"
        );
    }
    (c, fonte)
}

/// `~/.config` é um symlink para `<fonte>/config` e `gh` ainda não existe; com `config_pendente`,
/// o próprio `~/.config` aponta para uma pasta que ainda não existe.
fn cenario_com_gh_pendurado(nome: &str, config_pendente: bool) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let destino = fonte.join("config");
    if !config_pendente {
        std::fs::create_dir_all(&destino).unwrap();
    }
    symlink(&destino, c.real.join(".config")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".config/gh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.config/gh pendurado não resolve"
    );
    (c, fonte)
}

/// P-29. O destino de `~/.ssh` ou de `~/.config/gh` ainda não existe, mas o symlink aponta para
/// dentro da pasta-fonte. O `dir set` recusa e não grava o config; o mesmo vale com alvo relativo.
#[test]
fn dir_set_recusa_pasta_que_contem_o_destino_pendurado_de_uma_pasta_de_segredo() {
    let (c_abs, f_abs) = cenario_com_ssh_pendurado("a4-dangling-ssh-abs", false);
    let (c_rel, f_rel) = cenario_com_ssh_pendurado("a4-dangling-ssh-rel", true);
    let (c_pend, f_pend) = cenario_com_gh_pendurado("a4-dangling-config-pendente", true);
    let (c_gh, f_gh) = cenario_com_gh_pendurado("a4-dangling-gh-ausente", false);
    let casos = vec![
        (
            "ssh-absoluto",
            c_abs,
            f_abs.clone(),
            ".ssh",
            f_abs.join("ssh"),
        ),
        (
            "ssh-relativo",
            c_rel,
            f_rel.clone(),
            ".ssh",
            f_rel.join("ssh"),
        ),
        (
            "config-pendente",
            c_pend,
            f_pend.clone(),
            ".config/gh",
            f_pend.join("config/gh"),
        ),
        (
            "config-existente-gh-ausente",
            c_gh,
            f_gh.clone(),
            ".config/gh",
            f_gh.join("config/gh"),
        ),
    ];
    let errados: Vec<String> = casos
        .into_iter()
        .filter_map(|(rotulo, c, fonte, segredo, destino)| {
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            // A recusa nomeia o segredo lógico e o destino resolvido.
            let frase = format!(
                "contém ~/{segredo} ({}), um caminho de segredo ou credencial",
                destino.display()
            );
            let absoluto = format!("contém {}", c.real.join(segredo).display());
            let recusou = !r.sucesso
                && r.stderr.contains(&frase)
                && !r.stderr.contains(&absoluto)
                && r.stderr.contains("Aponte `dotfiles_dir`")
                && !config_foi_escrito(&c);
            (!recusou).then(|| {
                format!(
                    "{rotulo}: sucesso={} config={} stderr={}",
                    r.sucesso,
                    config_foi_escrito(&c),
                    r.stderr
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29. `adopt`, `link` e `link --all` com o `dotfiles_dir` do config contendo o destino
/// pendurado de `~/.ssh` também recusam, com a frase de "contém o destino".
#[test]
fn adopt_link_e_link_all_recusam_fonte_que_contem_destino_pendurado() {
    let errados: Vec<String> = ["adopt", "link", "--all"]
        .iter()
        .filter_map(|comando| {
            let nome = format!("a4-dangling-{}", comando.trim_start_matches('-'));
            let (c, fonte) = cenario_com_ssh_pendurado(&nome, false);
            config_com_dir(&c, &fonte);
            if *comando == "adopt" {
                std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
            }
            let args: Vec<&str> = match *comando {
                "--all" => vec!["dotfiles", "link", "--all"],
                cmd => vec!["dotfiles", cmd, ".bashrc"],
            };
            let r = rodar(&c, &c.home, &args);
            let frase = format!(
                "contém ~/.ssh ({}), um caminho de segredo ou credencial",
                fonte.join("ssh").display()
            );
            let absoluto = format!("contém {}", c.real.join(".ssh").display());
            let recusou = !r.sucesso
                && r.stderr.contains(&frase)
                && !r.stderr.contains(&absoluto)
                && r.stderr.contains("Aponte `dotfiles_dir`");
            (!recusou).then(|| format!("{comando}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29, cadeia de symlinks: `~/.ssh` aponta para um ponteiro que aponta para o destino pendurado
/// na pasta-fonte. A resolução segue mais de um link antes de dar `NotFound`.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_pendurado_por_cadeia_de_symlinks() {
    let c = cenario("a4-dangling-cadeia");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let ponteiro = c.raiz.join("ponteiro");
    symlink(fonte.join("ssh"), &ponteiro).unwrap();
    symlink(&ponteiro, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: a cadeia termina num destino inexistente"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.ssh ({}), um caminho de segredo ou credencial",
        fonte.join("ssh").display()
    );
    let absoluto = format!("contém {}", c.real.join(".ssh").display());
    assert!(
        !r.sucesso
            && r.stderr.contains(&frase)
            && !r.stderr.contains(&absoluto)
            && r.stderr.contains("Aponte `dotfiles_dir`"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(!config_foi_escrito(&c));
}

/// Controle: `~/.config` é um symlink para um arquivo comum dentro da pasta-fonte; `~/.config/gh`
/// não pode existir (componente que não é pasta), então segue aceito, como antes.
#[test]
fn dir_set_aceita_config_symlink_para_arquivo_comum_na_fonte() {
    let c = cenario("a4-dangling-config-arquivo");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let arquivo = fonte.join("config");
    std::fs::write(&arquivo, "não é pasta\n").unwrap();
    symlink(&arquivo, c.real.join(".config")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".config")).unwrap(),
        arquivo,
        "premissa: ~/.config resolve para o arquivo comum na pasta-fonte"
    );
    assert!(
        std::fs::canonicalize(c.home.join(".config/gh")).is_err(),
        "premissa: ~/.config/gh não resolve (componente não é pasta)"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c), "o config devia ter sido gravado");
}

/// P-29 S4. Um alvo pendurado fundo demais (`70` componentes ausentes) estoura o teto explícito
/// da resolução (64 níveis) e falha fechado, dizendo a pasta de segredo que bateu e o limite.
#[test]
fn dir_set_falha_fechado_quando_a_resolucao_passa_do_teto_de_profundidade() {
    let c = cenario("s4-teto");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let mut alvo = c.real.clone();
    for _ in 0..70 {
        alvo.push("a");
    }
    symlink(&alvo, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.ssh pendurado não resolve"
    );
    let outra = c.raiz.join("outra");
    std::fs::create_dir_all(&outra).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", outra.to_str().unwrap()],
    );
    let origem = format!("resolvendo {}", c.real.join(".ssh").display());
    let frase = "limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)";
    assert!(
        !r.sucesso && r.stderr.contains(&origem) && r.stderr.contains(frase),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(
        !config_foi_escrito(&c),
        "o config não devia ter sido gravado"
    );
}

/// P-29 S4, limite exato. A chamada inicial e o salto do symlink em `~/.ssh` consomem 2 níveis
/// dos 64; o alvo pendurado com 62 componentes desce 62 vezes até o pai existente (64º nível) e
/// com 63 estoura no 65º, falhando fechado com o caminho da pasta de segredo.
#[test]
fn dir_set_respeita_o_teto_exato_de_profundidade() {
    let errados: Vec<String> = [(62usize, true), (63, false)]
        .into_iter()
        .filter_map(|(componentes, aceita)| {
            let c = cenario(&format!("s4-limite-{componentes}"));
            let fonte = c.raiz.join("dotfiles");
            std::fs::create_dir_all(&fonte).unwrap();
            let mut alvo = c.real.clone();
            for _ in 0..componentes {
                alvo.push("a");
            }
            symlink(&alvo, c.real.join(".ssh")).unwrap();
            assert_eq!(
                std::fs::canonicalize(c.home.join(".ssh"))
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::NotFound,
                "premissa: ~/.ssh pendurado não resolve"
            );
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            let certo = if aceita {
                r.sucesso && config_foi_escrito(&c)
            } else {
                let origem = format!("resolvendo {}", c.real.join(".ssh").display());
                let frase =
                    "limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)";
                !r.sucesso
                    && r.stderr.contains(&origem)
                    && r.stderr.contains(frase)
                    && !config_foi_escrito(&c)
            };
            (!certo).then(|| {
                format!(
                    "{componentes} componentes (esperava aceita={aceita}): sucesso={} config={} stderr={}",
                    r.sucesso,
                    config_foi_escrito(&c),
                    r.stderr
                )
            })
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 S3, checagem léxica. Com a pasta-fonte sendo um ancestral do HOME e `~/.ssh` um symlink
/// para fora, a pasta contém o link lógico `~/.ssh`; a frase mostra o lógico e o destino.
#[test]
fn dir_set_recusa_ancestral_do_home_com_pasta_de_segredo_symlink_mostrando_logico_e_destino() {
    let c = cenario("s3-ancestral-symlink");
    let cofre = c.raiz.join("cofre/ssh");
    std::fs::create_dir_all(&cofre).unwrap();
    symlink(&cofre, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh")).unwrap(),
        cofre,
        "premissa: ~/.ssh resolve para o cofre, fora do HOME"
    );
    let ancestral = c.real.parent().unwrap().to_path_buf();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", ancestral.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.ssh ({}), um caminho de segredo ou credencial",
        cofre.display()
    );
    let absoluto = format!("contém {}", c.real.join(".ssh").display());
    assert!(
        !r.sucesso
            && r.stderr.contains(&frase)
            && !r.stderr.contains(&absoluto)
            && r.stderr.contains("Aponte `dotfiles_dir`"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(!config_foi_escrito(&c));
}

/// P-29 S3, checagem léxica. Com a pasta-fonte sendo um ancestral do HOME e `~/.ssh` em loop de
/// symlink, a recusa léxica vence o erro de resolução: o destino resolvido só serve para a
/// mensagem e, sem ele, sai só o nome lógico.
#[test]
fn dir_set_recusa_ancestral_do_home_com_segredo_em_loop_sem_trocar_a_recusa_pelo_erro() {
    let c = cenario("s3-ancestral-symlink-loop");
    symlink(".ssh", c.real.join(".ssh")).unwrap();
    assert!(
        std::fs::canonicalize(c.real.join(".ssh")).is_err(),
        "premissa: ~/.ssh é um loop de symlinks"
    );
    let ancestral = c.real.parent().unwrap().to_path_buf();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", ancestral.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr
                .contains("contém ~/.ssh, um caminho de segredo ou credencial")
            && !r.stderr.contains("~/.ssh (")
            && !r.stderr.contains("resolvendo")
            && r.stderr.contains("Aponte `dotfiles_dir`"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(!config_foi_escrito(&c));
}

/// P-29 S5. `~/.config` é um symlink RELATIVO para uma pasta pendurada dentro da pasta-fonte:
/// o destino de `~/.config/gh` é resolvido a partir do pai resolvido e o `dir set` recusa.
#[test]
fn dir_set_recusa_config_symlink_relativo_para_destino_pendurado_na_fonte() {
    let c = cenario("s5-config-relativo");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    symlink("../../dotfiles/config", c.real.join(".config")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".config/gh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.config/gh pendurado não resolve"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.config/gh ({}), um caminho de segredo ou credencial",
        fonte.join("config/gh").display()
    );
    let absoluto = format!("contém {}", c.real.join(".config/gh").display());
    assert!(
        !r.sucesso
            && r.stderr.contains(&frase)
            && !r.stderr.contains(&absoluto)
            && r.stderr.contains("Aponte `dotfiles_dir`"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(!config_foi_escrito(&c));
}

/// P-29 S5. Cadeia de symlinks com trecho RELATIVO no meio: `~/.ssh` aponta para `ponteiro`, e
/// `ponteiro` aponta relativamente para `dotfiles/ssh` (pendurado na pasta-fonte).
#[test]
fn dir_set_recusa_cadeia_com_symlink_relativo_no_meio() {
    let c = cenario("s5-cadeia-relativo");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    let ponteiro = c.raiz.join("ponteiro");
    symlink("dotfiles/ssh", &ponteiro).unwrap();
    symlink(&ponteiro, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: a cadeia termina num destino inexistente"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let frase = format!(
        "contém ~/.ssh ({}), um caminho de segredo ou credencial",
        fonte.join("ssh").display()
    );
    let absoluto = format!("contém {}", c.real.join(".ssh").display());
    assert!(
        !r.sucesso
            && r.stderr.contains(&frase)
            && !r.stderr.contains(&absoluto)
            && r.stderr.contains("Aponte `dotfiles_dir`"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
    assert!(!config_foi_escrito(&c));
}

/// P-29 S5 (caracterização). Pasta de segredo pendurada não trava o `undo`: o lado "dentro" não
/// inclui o destino pendurado, então o comando segue até a confirmação e para por falta de terminal.
#[test]
fn undo_aceita_pasta_de_segredo_pendurada_e_para_no_terminal() {
    let c = cenario("s5-undo-segredo-pendurado");
    let dir = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
    symlink(dir.join("ssh"), c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.ssh pendurado não resolve"
    );
    let r = desfazer_com_historico_de(&c, "link", &dir);
    assert!(
        !r.sucesso && r.stderr.contains("sem terminal interativo"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// Controle: um symlink pendurado para um destino FORA da pasta-fonte continua aceito. Sem este
/// caso, recusar todo symlink pendurado passaria nos testes de recusa.
#[test]
fn dir_set_aceita_fonte_com_destino_pendurado_fora_dela() {
    let c = cenario("a4-dangling-fora");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let alvo = c.raiz.join("cofre/ssh");
    symlink(&alvo, c.real.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.ssh pendurado não resolve"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c), "o config devia ter sido gravado");
}

const SEGREDOS_QUE_CABEM_NA_FONTE: [&str; 2] = [".ssh", ".config/gh"];

/// P-29 a4b. `dir set` recusa a pasta que contém o destino de uma pasta de segredo, e diz qual.
#[test]
fn dir_set_recusa_pasta_que_contem_o_destino_de_uma_pasta_de_segredo_que_e_symlink() {
    let errados: Vec<String> = SEGREDOS_QUE_CABEM_NA_FONTE
        .iter()
        .filter_map(|segredo| {
            let nome = format!("a4b-dir-set{}", segredo.replace('/', "-"));
            let (c, fonte) = cenario_com_segredo_dentro_da_fonte(&nome, segredo);
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, segredo) || config_foi_escrito(&c))
                .then(|| format!("{segredo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4b. O layout stow de verdade: a pasta-fonte DENTRO do HOME (`~/dotfiles`) e o segredo
/// (`~/.ssh`) como symlink para dentro dela. Recusa, e o `dir set` não grava nada.
#[test]
fn dir_set_recusa_pasta_fonte_dentro_do_home_que_contem_o_destino_do_segredo() {
    let c = cenario("a4b-stow-no-home");
    let fonte = c.real.join("dotfiles");
    let destino = fonte.join("ssh");
    std::fs::create_dir_all(&destino).unwrap();
    symlink(&destino, c.real.join(".ssh")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        recusou_por_conter(&r, &c, ".ssh") && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4b. Uma pasta-fonte que CONTÉM o HOME (o pai e o avô do HOME real) também contém `~/.ssh`,
/// mesmo comum, sem symlink: `dir set` recusa, diz qual pasta e não grava.
#[test]
fn dir_set_recusa_pasta_que_contem_o_home() {
    let errados: Vec<String> = ["pai", "avô"]
        .iter()
        .filter_map(|quem| {
            let c = cenario(&format!("a4b-contem-o-home-{}", quem.len()));
            let pai = c.real.parent().unwrap().to_path_buf();
            let dir = if *quem == "pai" {
                pai
            } else {
                pai.parent().unwrap().to_path_buf()
            };
            assert!(c.real.starts_with(&dir), "premissa: o HOME está dentro");
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", dir.to_str().unwrap()],
            );
            (!recusou_por_conter_a_pasta(&r, &c, ".ssh") || config_foi_escrito(&c))
                .then(|| format!("{quem}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4b (revisão). `~/.config` versionado (yadm, repositório bare): a pasta-fonte `~/.config`
/// contém `~/.config/gh` (token do `gh`), mesmo comum. `dir set` recusa e diz qual pasta.
#[test]
fn dir_set_recusa_pasta_que_contem_uma_pasta_de_segredo_comum() {
    let c = cenario("a4b-contem-gh-comum");
    std::fs::create_dir_all(c.real.join(".config/gh")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &[
            "dotfiles",
            "dir",
            "set",
            c.real.join(".config").to_str().unwrap(),
        ],
    );
    assert!(
        recusou_por_conter_a_pasta(&r, &c, ".config/gh") && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4b (revisão, I1). O `undo` não recusa um `dir` do histórico que é ancestral do HOME: o
/// "contém" não vale ali (desfazer não grava na pasta-fonte). Chega à confirmação.
#[test]
fn undo_aceita_dir_ancestral_do_home_e_para_no_terminal() {
    let c = cenario("a4b-undo-ancestral");
    let pai = c.real.parent().unwrap().to_path_buf();
    std::fs::write(pai.join(".bashrc"), "# teste\n").unwrap();
    let r = desfazer_com_historico_de(&c, "link", &pai);
    assert!(
        !r.sucesso && r.stderr.contains("sem terminal interativo"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 a4b. `adopt`, `link` e `link --all` com o `dotfiles_dir` (config à mão) contendo o destino.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_que_contem_o_destino_de_uma_pasta_de_segredo() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .filter_map(|(comando, resto)| {
        let nome = format!("a4b-{comando}-{}", resto[0].trim_start_matches('-'));
        let (c, fonte) = cenario_com_segredo_dentro_da_fonte(&nome, ".ssh");
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        (!recusou_por_conter(&r, &c, ".ssh")).then(|| {
            format!(
                "{comando} {resto:?}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4b (decisão do dono, 2026-12-13). O `undo` NÃO recusa um `dir` do histórico que contém o
/// destino de um segredo: desfazer só remove o symlink (ligação) ou copia um arquivo já validado
/// para o HOME (adoção), sem gravar na pasta-fonte, e a saída "mude o `dotfiles_dir`" não vale
/// para um `dir` que vem do histórico. Chega à confirmação e para na falta de terminal.
#[test]
fn undo_aceita_dir_que_contem_o_destino_de_uma_pasta_de_segredo_e_para_no_terminal() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let (c, fonte) =
                cenario_com_segredo_dentro_da_fonte(&format!("a4b-undo-{acao}"), ".config/gh");
            let r = desfazer_com_historico_de(&c, acao, &fonte);
            (r.sucesso || !r.stderr.contains("sem terminal interativo"))
                .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Caracterização (verde de primeira): o que NÃO contém o destino segue aceito: uma pasta irmã e
/// uma subpasta da pasta-fonte que não o contém (o destino é `dotfiles/segredo-versionado`).
#[test]
fn pastas_que_nao_contem_o_destino_do_segredo_continuam_aceitas() {
    let (c, fonte) = cenario_com_segredo_dentro_da_fonte("a4b-caracterizacao", ".ssh");
    let irma = c.raiz.join("dotfiles2");
    let sub = fonte.join("outra");
    // Prefixo de TEXTO do destino (`segredo-versionado`), mas outra pasta: não o contém.
    let prefixo = fonte.join("segredo");
    std::fs::create_dir_all(&irma).unwrap();
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&prefixo).unwrap();
    let errados: Vec<String> = [("irmã", irma), ("subpasta", sub), ("prefixo", prefixo)]
        .iter()
        .filter_map(|(quem, dir)| {
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", dir.to_str().unwrap()],
            );
            (!r.sucesso).then(|| format!("{quem}: stderr={}", r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

// ---- P-29 (descendentes): symlink dentro de pasta de segredo aponta para a pasta-fonte ----

/// `<raiz>/dotfiles/segredo-versionado` é o alvo de um symlink DENTRO de uma pasta de segredo de
/// nome fixo (ex.: `~/.ssh/id_rsa`, `~/.config/gh/hosts.yml`). A pasta-fonte está fora do HOME.
fn cenario_com_descendente_na_fonte(nome: &str, segredo: &str) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    let ponto = c.real.join(segredo);
    std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
    symlink(&destino, &ponto).unwrap();
    assert_eq!(
        std::fs::canonicalize(&ponto).unwrap(),
        destino,
        "premissa: o descendente resolve para dentro da pasta-fonte"
    );
    assert!(
        destino.starts_with(&fonte) && !fonte.starts_with(&c.real),
        "premissa: o destino está dentro da pasta-fonte, e ela fora do HOME"
    );
    (c, fonte)
}

/// `<raiz>/cofre/segredo` é o alvo de um symlink DENTRO de uma pasta de segredo de nome fixo; o
/// `dir` devolvido mora em `<cofre>/dot`.
fn cenario_com_descendente_para_cofre(nome: &str, segredo: &str) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let cofre = c.raiz.join("cofre/segredo");
    let dir = cofre.join("dot");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
    let ponto = c.real.join(segredo);
    std::fs::create_dir_all(ponto.parent().unwrap()).unwrap();
    symlink(&cofre, &ponto).unwrap();
    assert_eq!(
        std::fs::canonicalize(&ponto).unwrap(),
        cofre,
        "premissa: o descendente resolve para o cofre, fora do HOME"
    );
    assert!(
        !cofre.starts_with(&c.real),
        "premissa: o cofre está fora do HOME real"
    );
    (c, dir)
}

/// `<raiz> -> <raiz>/cofre/<nome>` (fora do HOME e da pasta-fonte), onde `<raiz>` é uma raiz negada
/// (`~/.ssh`, `~/.claude-extra`) ou ancestral de uma (`~/.config`), e um descendente dentro do
/// cofre apontando para `<fonte>/segredo-versionado`.
fn cenario_com_raiz_negra_symlinkada_para_fora(
    nome: &str,
    raiz: &str,
    filho: &str,
) -> (Cenario, PathBuf) {
    let c = cenario(nome);
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# teste\n").unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    let cofre = c.raiz.join("cofre").join(raiz.trim_start_matches('.'));
    std::fs::create_dir_all(&cofre).unwrap();
    let raiz_home = c.real.join(raiz);
    std::fs::create_dir_all(raiz_home.parent().unwrap()).unwrap();
    symlink(&cofre, &raiz_home).unwrap();
    std::fs::create_dir_all(cofre.join(filho).parent().unwrap()).unwrap();
    symlink(&destino, cofre.join(filho)).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(raiz)).unwrap(),
        cofre,
        "premissa: a raiz negada resolve para o cofre, fora do HOME"
    );
    assert_eq!(
        std::fs::canonicalize(c.home.join(raiz).join(filho)).unwrap(),
        destino,
        "premissa: o descendente resolve para dentro da pasta-fonte"
    );
    assert!(
        !cofre.starts_with(&c.real),
        "premissa: o cofre está fora do HOME real"
    );
    (c, fonte)
}

/// P-29 (descendentes). A raiz negada (`~/.ssh` ou a variante `~/.claude-extra`) ou o ancestral
/// de raiz fixa (`~/.config`, para chegar a `.config/gh`) é symlink para fora do HOME e da
/// pasta-fonte: o descendente dentro dela que aponta para a fonte é coletado e `dir set` recusa a
/// pasta-fonte que contém o destino.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_descendente_de_raiz_negra_symlinkada_para_fora() {
    let errados: Vec<String> = [
        (".ssh", "id_rsa"),
        (".claude-extra", "key"),
        (".config", "gh/hosts.yml"),
    ]
    .iter()
    .filter_map(|(raiz, filho)| {
        let nome = format!("a4-desc-raiz-fora-dir-set-{}", raiz.trim_start_matches('.'));
        let (c, fonte) = cenario_com_raiz_negra_symlinkada_para_fora(&nome, raiz, filho);
        let r = rodar(
            &c,
            &c.home,
            &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
        );
        let destino = fonte.join("segredo-versionado");
        let esperado = format!(
            "a pasta-fonte {} contém ~/{raiz}/{filho} ({}), um caminho de segredo ou credencial",
            fonte.display(),
            destino.display()
        );
        (!(!r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c)))
            .then(|| format!("{raiz}: sucesso={} stderr={}", r.sucesso, r.stderr))
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). Um symlink de pasta sob a raiz negada symlinkada para fora
/// (`~/.ssh/atalho -> cofre/comum`) também é descido, e o descendente dentro dele que aponta para
/// a pasta-fonte é coletado: `dir set` recusa a pasta-fonte que contém o destino.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_descendente_atras_de_symlink_de_pasta_em_raiz_negra_para_fora()
 {
    let c = cenario("a4-desc-raiz-fora-aninhado");
    let fonte = c.raiz.join("dotfiles");
    let destino = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(&destino, "token\n").unwrap();
    let cofre = c.raiz.join("cofre");
    let ssh = cofre.join("ssh");
    let comum = cofre.join("comum");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::create_dir_all(&comum).unwrap();
    symlink(&ssh, c.real.join(".ssh")).unwrap();
    symlink(&comum, ssh.join("atalho")).unwrap();
    symlink(&destino, comum.join("solto")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    let esperado = format!(
        "a pasta-fonte {} contém ~/.ssh/atalho/solto ({}), um caminho de segredo ou credencial",
        fonte.display(),
        destino.display()
    );
    assert!(
        !r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (descendentes). `adopt`, `link` e `link --all` com o `dotfiles_dir` contendo o destino de
/// um descendente de raiz negada symlinkada para fora também recusam.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_com_descendente_de_raiz_negra_symlinkada_para_fora() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .flat_map(|(comando, resto)| {
        [
            (".ssh", "id_rsa"),
            (".claude-extra", "key"),
            (".config", "gh/hosts.yml"),
        ]
        .into_iter()
        .map(move |(raiz, filho)| (*comando, resto.clone(), raiz, filho))
    })
    .filter_map(|(comando, resto, raiz, filho)| {
        let nome = format!(
            "a4-desc-raiz-fora-{comando}-{}-{}",
            raiz.trim_start_matches('.'),
            if resto[0].starts_with('-') {
                "all"
            } else {
                "um"
            }
        );
        let (c, fonte) = cenario_com_raiz_negra_symlinkada_para_fora(&nome, raiz, filho);
        if comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        let destino = fonte.join("segredo-versionado");
        let esperado = format!(
            "a pasta-fonte {} contém ~/{raiz}/{filho} ({}), um caminho de segredo ou credencial",
            fonte.display(),
            destino.display()
        );
        let sem_symlink_no_home = std::fs::symlink_metadata(c.real.join(".bashrc"))
            .map_or(true, |meta| !meta.file_type().is_symlink());
        (!(!r.sucesso && r.stderr.contains(&esperado) && sem_symlink_no_home)).then(|| {
            format!(
                "{comando} {resto:?} {raiz}: sucesso={} symlink_no_home={} stderr={}",
                r.sucesso, !sem_symlink_no_home, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). `history undo` recusa um `dir` dentro do destino de um descendente de
/// raiz negada symlinkada para fora.
#[test]
fn undo_recusa_dir_dentro_do_destino_de_descendente_de_raiz_negra_symlinkada_para_fora() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let c = cenario(&format!("a4-desc-raiz-fora-undo-{acao}"));
            let cofre = c.raiz.join("cofre/ssh");
            let segredo = c.raiz.join("cofre/segredo");
            let dir = segredo.join("dot");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".bashrc"), "# teste\n").unwrap();
            std::fs::create_dir_all(&cofre).unwrap();
            symlink(&cofre, c.real.join(".ssh")).unwrap();
            symlink(&segredo, cofre.join("chaves")).unwrap();
            let r = desfazer_com_historico_de(&c, acao, &dir);
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/.ssh/chaves ({}), um caminho de segredo ou credencial",
                dir.display(),
                segredo.display()
            );
            (!(!r.sucesso
                && r.stderr.contains(&esperado)
                && r.stderr.matches("pasta-fonte").count()
                    == esperado.matches("pasta-fonte").count()))
            .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). `dir set` recusa a pasta-fonte que contém o destino de um symlink
/// descendente de nome fixo e não grava o config.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_symlink_descendente_de_nome_fixo() {
    let errados: Vec<String> = [".ssh/id_rsa", ".config/gh/hosts.yml"]
        .iter()
        .filter_map(|segredo| {
            let nome = format!(
                "a4-desc-dir-set-{}",
                segredo.replace(['.', '/'], "-").trim_start_matches('-')
            );
            let (c, fonte) = cenario_com_descendente_na_fonte(&nome, segredo);
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, segredo) || config_foi_escrito(&c))
                .then(|| format!("{segredo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). `adopt`, `link` e `link --all` com o `dotfiles_dir` do config contendo o
/// destino de um symlink descendente de nome fixo também recusam.
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_com_symlink_descendente_de_nome_fixo() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"], ".ssh/id_rsa"),
        ("link", vec![".bashrc"], ".config/gh/hosts.yml"),
        ("link", vec!["--all"], ".ssh/id_rsa"),
    ]
    .iter()
    .filter_map(|(comando, resto, segredo)| {
        let nome = format!(
            "a4-desc-{comando}-{}",
            segredo.replace(['.', '/'], "-").trim_start_matches('-')
        );
        let (c, fonte) = cenario_com_descendente_na_fonte(&nome, segredo);
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        (!recusou_por_conter(&r, &c, segredo)).then(|| {
            format!(
                "{comando} {resto:?} {segredo}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). `dir set` recusa uma pasta dentro do destino de um symlink descendente de
/// nome fixo, nomeando o segredo lógico e o destino resolvido.
#[test]
fn dir_set_recusa_pasta_dentro_do_destino_de_symlink_descendente_de_nome_fixo() {
    let errados: Vec<String> = [".ssh/chaves", ".config/gh/atalho"]
        .iter()
        .filter_map(|segredo| {
            let nome = format!(
                "a4-desc-dentro-{}",
                segredo.replace(['.', '/'], "-").trim_start_matches('-')
            );
            let (c, dir) = cenario_com_descendente_para_cofre(&nome, segredo);
            let cofre = dir.parent().unwrap().to_path_buf();
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", dir.to_str().unwrap()],
            );
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/{segredo} ({}), um caminho de segredo ou credencial",
                dir.display(),
                cofre.display()
            );
            (!(!r.sucesso
                && r.stderr.contains(&esperado)
                && r.stderr.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count()
                && !config_foi_escrito(&c)))
            .then(|| format!("{segredo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). `adopt`, `link` e `link --all` com o `dotfiles_dir` no destino de um
/// symlink descendente de nome fixo também recusam, com a frase de "dentro do destino".
#[test]
fn adopt_link_e_link_all_recusam_pasta_fonte_dentro_do_destino_de_symlink_descendente() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .filter_map(|(comando, resto)| {
        let nome = format!(
            "a4-desc-dentro-{comando}-{}",
            resto[0].trim_start_matches('-')
        );
        let (c, dir) = cenario_com_descendente_para_cofre(&nome, ".ssh/chaves");
        let cofre = dir.parent().unwrap().to_path_buf();
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        }
        config_com_dir(&c, &dir);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        let esperado = format!(
            "a pasta-fonte {} está dentro do destino de ~/.ssh/chaves ({}), um caminho de segredo ou credencial",
            dir.display(),
            cofre.display()
        );
        (!(!r.sucesso
            && r.stderr.contains(&esperado)
            && r.stderr.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count()
            && !r.stderr.contains("contém")))
        .then(|| {
            format!(
                "{comando} {resto:?}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). O `history undo` recusa um `dir` dentro do destino de um symlink
/// descendente de nome fixo (lado "dentro", `check_source_dir_inside`).
#[test]
fn undo_recusa_dir_dentro_do_destino_de_symlink_descendente_de_nome_fixo() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let nome = format!("a4-desc-undo-{acao}");
            let (c, dir) = cenario_com_descendente_para_cofre(&nome, ".ssh/chaves");
            let cofre = dir.parent().unwrap().to_path_buf();
            let r = desfazer_com_historico_de(&c, acao, &dir);
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/.ssh/chaves ({}), um caminho de segredo ou credencial",
                dir.display(),
                cofre.display()
            );
            (!(!r.sucesso
                && r.stderr.contains(&esperado)
                && r.stderr.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count()))
            .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (reentrada no HOME). Um symlink sob pasta negada que volta para o HOME (a raiz, uma
/// subpasta ou um ancestral) não pode reclassificar os symlinks legítimos do HOME como
/// descendentes de segredo nem recusar pasta-fonte válida.
#[test]
fn dir_set_aceita_pasta_fonte_com_symlink_negado_que_reentra_no_home() {
    let errados: Vec<String> = ["home", "config", "ancestral"]
        .iter()
        .filter_map(|alvo| {
            let c = cenario(&format!("p29-reentrada-{alvo}"));
            let fonte = c.real.join("dotfiles");
            std::fs::create_dir_all(&fonte).unwrap();
            std::fs::write(fonte.join("foo"), "x\n").unwrap();
            std::fs::create_dir_all(c.real.join(".ssh")).unwrap();
            std::fs::create_dir_all(c.real.join(".config")).unwrap();
            symlink(fonte.join("foo"), c.real.join(".config/foo")).unwrap();
            let destino = match *alvo {
                "home" => c.real.clone(),
                "config" => c.real.join(".config"),
                _ => c.raiz.clone(),
            };
            symlink(&destino, c.real.join(".ssh/atalho")).unwrap();
            assert_eq!(
                std::fs::canonicalize(c.real.join(".ssh/atalho")).unwrap(),
                destino,
                "premissa: o symlink sob .ssh reentra no alvo esperado"
            );
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!(r.sucesso && config_foi_escrito(&c)))
                .then(|| format!("{alvo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (reentrada no HOME). Um descendente sob pasta negada apontando para uma pasta dentro do
/// HOME continua recusando pasta-fonte dentro do destino: o skip de reentrada não amplia o lado
/// "dentro" para alvos dentro do HOME.
#[test]
fn dir_set_recusa_pasta_fonte_dentro_de_descendente_que_aponta_para_dentro_do_home() {
    let errados: Vec<String> = [".ssh", ".claude-extra"]
        .iter()
        .filter_map(|raiz| {
            let c = cenario(&format!("p29-desc-dentro-{}", raiz.trim_start_matches('.')));
            let segredos = c.real.join("segredos");
            let fonte = segredos.join("sub");
            std::fs::create_dir_all(&fonte).unwrap();
            std::fs::create_dir_all(c.real.join(raiz)).unwrap();
            symlink(&segredos, c.real.join(raiz).join("atalho")).unwrap();
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            let esperado = format!(
                "a pasta-fonte {} está dentro do destino de ~/{raiz}/atalho ({}), um caminho de segredo ou credencial",
                fonte.display(),
                segredos.display()
            );
            (!(!r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c)))
                .then(|| format!("{raiz}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (descendentes). Symlinks descendentes de variantes (`.claude*` e `*_history` que são
/// pasta) também são resolvidos: `dir set` recusa a pasta-fonte que contém o destino.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_symlink_descendente_de_variante() {
    let errados: Vec<String> = [".claude-extra/key", ".config/foo_history/key"]
        .iter()
        .filter_map(|segredo| {
            let nome = format!(
                "a4-desc-var-{}",
                segredo.replace(['.', '/'], "-").trim_start_matches('-')
            );
            let (c, fonte) = cenario_com_descendente_na_fonte(&nome, segredo);
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, segredo) || config_foi_escrito(&c))
                .then(|| format!("{segredo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// Controle (verde de primeira): symlink descendente apontando para FORA da pasta-fonte não
/// recusa uma pasta-fonte dentro do HOME; e um descendente comum dentro da pasta-fonte também não.
#[test]
fn symlink_descendente_para_fora_da_fonte_nao_recusa_pasta_fonte_dentro_do_home() {
    let c = cenario("a4-desc-controle");
    let fonte = c.real.join("dotfiles");
    let cofre = c.raiz.join("cofre");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(&cofre).unwrap();
    std::fs::write(cofre.join("chave"), "x\n").unwrap();
    std::fs::write(fonte.join("comum"), "x\n").unwrap();
    std::fs::create_dir_all(c.real.join(".ssh")).unwrap();
    symlink(cofre.join("chave"), c.real.join(".ssh/id_rsa")).unwrap();
    std::fs::write(c.real.join(".ssh/comum"), "x\n").unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(config_foi_escrito(&c));
}

/// P-29 (descendentes, revisão). Um alias não-negado no mesmo nível não pode esconder o
/// descendente da pasta negada: `~/.keys` é a pasta real e `~/.ssh` o symlink (nome fixo);
/// `~/.cfg -> ~/.config` com o descendente em `.config/gh`; ou `~/.cfg -> ~/.claude-extra`.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_symlink_descendente_por_alias_da_pasta_negra() {
    let errados: Vec<String> = [".ssh/id_rsa", ".config/gh/hosts.yml", ".claude-extra/key"]
        .iter()
        .filter_map(|segredo| {
            let nome = format!(
                "a4-desc-alias-{}",
                segredo.replace(['.', '/'], "-").trim_start_matches('-')
            );
            let c = cenario(&nome);
            let fonte = c.raiz.join("dotfiles");
            let destino = fonte.join("segredo-versionado");
            std::fs::create_dir_all(&fonte).unwrap();
            std::fs::write(&destino, "token\n").unwrap();
            match *segredo {
                ".ssh/id_rsa" => {
                    let chaves = c.real.join(".keys");
                    std::fs::create_dir_all(&chaves).unwrap();
                    symlink(&destino, chaves.join("id_rsa")).unwrap();
                    symlink(&chaves, c.real.join(".ssh")).unwrap();
                }
                ".config/gh/hosts.yml" => {
                    std::fs::create_dir_all(c.real.join(".config/gh")).unwrap();
                    symlink(&destino, c.real.join(".config/gh/hosts.yml")).unwrap();
                    symlink(c.real.join(".config"), c.real.join(".cfg")).unwrap();
                }
                _ => {
                    let extra = c.real.join(".claude-extra");
                    std::fs::create_dir_all(&extra).unwrap();
                    symlink(&destino, extra.join("key")).unwrap();
                    symlink(&extra, c.real.join(".cfg")).unwrap();
                }
            }
            let r = rodar(
                &c,
                &c.home,
                &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
            );
            (!recusou_por_conter(&r, &c, segredo) || config_foi_escrito(&c))
                .then(|| format!("{segredo}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (empate de aliases). Duas raízes fixas do mesmo nível (`~/.aws` e `~/.claude`) apontam
/// para o mesmo destino com o descendente que vaza para a pasta-fonte: a cascata de descendentes
/// é nomeada pelo menor caminho lógico (`~/.aws/chave`), independente da ordem de `denied_dirs`.
#[test]
fn dir_set_recusa_pasta_que_contem_destino_de_descendente_com_empate_de_raizes_fixas() {
    let c = cenario("p29-empate-raizes-fixas");
    let fonte = c.raiz.join("dotfiles");
    let segredo = fonte.join("segredo-versionado");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(&segredo, "token\n").unwrap();
    let cofre = c.raiz.join("cofre");
    std::fs::create_dir_all(&cofre).unwrap();
    symlink(&segredo, cofre.join("chave")).unwrap();
    symlink(&cofre, c.real.join(".aws")).unwrap();
    symlink(&cofre, c.real.join(".claude")).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        recusou_por_conter(&r, &c, ".aws/chave") && !r.stderr.contains("~/.claude/chave"),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (descendentes). Um symlink descendente em loop falha fechado na resolução, como os
/// segredos em loop.
#[test]
fn dir_set_falha_fechado_com_symlink_descendente_em_loop() {
    let c = cenario("a4-desc-loop");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(c.real.join(".ssh")).unwrap();
    let laco = c.real.join(".ssh/laco");
    symlink("laco", &laco).unwrap();
    assert!(
        std::fs::canonicalize(&laco).is_err(),
        "premissa: o descendente é um loop de symlinks"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains("resolvendo")
            && r.stderr.contains(".ssh/laco")
            && !config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (descendentes, revisão). Com `dotfiles_dir` na própria pasta de segredo comum (`~/.ssh`)
/// e um symlink descendente, o `link --all` continua pulando o item com o motivo de "está dentro
/// do destino de ~/.ssh" (saída 0), como antes; o descendente não troca o motivo nem faz o lote
/// falhar com "contém".
#[test]
fn link_all_com_fonte_em_pasta_de_segredo_com_descendente_mantem_pulado() {
    let c = cenario("a4-desc-link-all-raiz");
    let ssh = c.real.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::write(ssh.join(".bashrc"), "# teste\n").unwrap();
    let fora = c.raiz.join("fora");
    std::fs::create_dir_all(&fora).unwrap();
    std::fs::write(fora.join("config"), "# fora\n").unwrap();
    symlink(fora.join("config"), ssh.join("config")).unwrap();
    escrever_config(
        &c,
        &format!("version = 1\ndotfiles_dir = {:?}\n", ssh.to_str().unwrap()),
    );
    let r = rodar(&c, &c.home, &["dotfiles", "link", "--all"]);
    assert!(r.sucesso, "stderr={}", r.stderr);
    assert!(r.stdout.contains("Nada a ligar."), "{}", r.stdout);
    let linha = r
        .stdout
        .lines()
        .find(|l| l.contains(".bashrc: pulado:"))
        .unwrap_or_else(|| panic!("o .bashrc não aparece como pulado: {}", r.stdout));
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.ssh, um caminho de segredo ou credencial",
        ssh.display()
    );
    assert!(
        linha.contains(&esperado)
            && linha.matches("pasta-fonte").count() == esperado.matches("pasta-fonte").count()
            && !linha.contains("contém"),
        "{linha}"
    );
    assert!(
        std::fs::symlink_metadata(c.real.join(".bashrc")).is_err(),
        "o link não devia ter sido criado"
    );
}

/// `HOME` = `<raiz>/cru/u -> <raiz>/dados/u`: o pai do HOME cru (`<raiz>/cru`) não é ancestral
/// do HOME real. `~/.ssh/para_cru -> <raiz>/cru` é um symlink sob caminho negado apontando para
/// esse ancestral do HOME cru.
fn cenario_com_ancestral_do_home_cru(nome: &str) -> Cenario {
    let mut c = cenario(nome);
    let cru = c.raiz.join("cru");
    std::fs::create_dir_all(&cru).unwrap();
    let home_cru = cru.join("u");
    symlink(&c.real, &home_cru).unwrap();
    assert_eq!(std::fs::canonicalize(&home_cru).unwrap(), c.real);
    assert!(home_cru.starts_with(&cru));
    assert!(!c.real.starts_with(&cru));
    std::fs::remove_file(&c.home).unwrap();
    c.home = home_cru;
    std::fs::create_dir_all(c.real.join(".ssh")).unwrap();
    symlink(&cru, c.real.join(".ssh/para_cru")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".ssh/para_cru")).unwrap(),
        cru
    );
    c
}

/// P-29 (ancestral do HOME cru). `.ssh/para_cru -> <raiz>/cru` é ancestral do HOME cru
/// (`<raiz>/cru/u -> <raiz>/dados/u`); uma pasta-fonte sob `<raiz>/cru` não pode ser recusada
/// como "dentro do destino" desse symlink (o HOME cru passa pelo ancestral, como o real).
#[test]
fn dir_set_aceita_pasta_fonte_sob_ancestral_do_home_cru() {
    let c = cenario_com_ancestral_do_home_cru("p29-ancestral-cru-dir-dentro");
    let fonte = c.raiz.join("cru/dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    assert!(
        !fonte.starts_with(&c.real),
        "premissa: a fonte está fora do HOME real"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        r.sucesso && config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (ancestral do HOME cru). O symlink sob caminho negado apontando para o ancestral do HOME
/// cru não pode fazer `collect_denied` descer na árvore `<raiz>/cru`: um symlink irmão lá dentro
/// (`<raiz>/cru/outro/link -> <raiz>/alvo`) não é descendente de segredo e não recusa a pasta-fonte
/// sob `<raiz>/alvo`.
#[test]
fn dir_set_aceita_pasta_sob_alvo_de_symlink_no_ancestral_do_home_cru() {
    let c = cenario_com_ancestral_do_home_cru("p29-ancestral-cru-irmao");
    let alvo = c.raiz.join("alvo");
    let fonte = alvo.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(c.raiz.join("cru/outro")).unwrap();
    let link = c.raiz.join("cru/outro/link");
    symlink(&alvo, &link).unwrap();
    assert_eq!(std::fs::canonicalize(&link).unwrap(), alvo);
    assert!(
        !alvo.starts_with(&c.real),
        "premissa: o alvo está fora do HOME real"
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        r.sucesso && config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (ancestral do HOME cru via prefixo symlinkado). `HOME=<raiz>/alias/u`,
/// `alias -> <raiz>/srv/sub`, `sub/u -> <raiz>/dados/u`; `.ssh/para_alias -> <raiz>/alias`
/// resolve para `<raiz>/srv/sub` e `.ssh/para_srv -> <raiz>/srv` para o ancestral estrito
/// dele; nenhum está no texto cru nem é ancestral do HOME real, e `dir set` aceita pasta-fonte
/// sob `<raiz>/srv`.
#[test]
fn dir_set_aceita_pasta_fonte_sob_ancestral_symlinkado_do_home_cru() {
    let mut c = cenario("p29-ancestral-cru-alias");
    let srv = c.raiz.join("srv");
    let sub = srv.join("sub");
    let alias = c.raiz.join("alias");
    std::fs::create_dir_all(&sub).unwrap();
    symlink(&sub, &alias).unwrap();
    symlink(&c.real, sub.join("u")).unwrap();
    let home_cru = alias.join("u");
    assert_eq!(std::fs::canonicalize(&home_cru).unwrap(), c.real);
    assert!(!home_cru.starts_with(&srv));
    assert!(!c.real.starts_with(&srv));
    std::fs::remove_file(&c.home).unwrap();
    c.home = home_cru;
    std::fs::create_dir_all(c.real.join(".ssh")).unwrap();
    symlink(&alias, c.real.join(".ssh/para_alias")).unwrap();
    symlink(&srv, c.real.join(".ssh/para_srv")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.real.join(".ssh/para_alias")).unwrap(),
        std::fs::canonicalize(&sub).unwrap()
    );
    assert_eq!(
        std::fs::canonicalize(c.real.join(".ssh/para_srv")).unwrap(),
        std::fs::canonicalize(&srv).unwrap()
    );
    let fonte = srv.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        r.sucesso && config_foi_escrito(&c),
        "sucesso={} stderr={}",
        r.sucesso,
        r.stderr
    );
}

/// P-29 (ancestral do HOME cru). `adopt`, `link` e `link --all` também recebem o HOME cru na
/// checagem da pasta-fonte sob `<raiz>/cru` e chegam ao plano/confirmação (param por falta de
/// terminal), em vez de recusar por segredo.
#[test]
fn adopt_link_e_link_all_aceitam_pasta_fonte_sob_ancestral_do_home_cru() {
    let errados: Vec<String> = [
        ("adopt", vec![".bashrc"]),
        ("link", vec![".bashrc"]),
        ("link", vec!["--all"]),
    ]
    .iter()
    .filter_map(|(comando, resto)| {
        let c = cenario_com_ancestral_do_home_cru(&format!(
            "p29-ancestral-cru-{comando}-{}",
            resto[0].trim_start_matches('-')
        ));
        let fonte = c.raiz.join("cru/dotfiles");
        std::fs::create_dir_all(&fonte).unwrap();
        if *comando == "adopt" {
            std::fs::write(c.real.join(".bashrc"), "# no HOME\n").unwrap();
        } else {
            std::fs::write(fonte.join(".bashrc"), "# na fonte\n").unwrap();
        }
        config_com_dir(&c, &fonte);
        let mut args = vec!["dotfiles", comando];
        args.extend(resto.iter().copied());
        let r = rodar(&c, &c.home, &args);
        (!(!r.sucesso && r.stderr.contains("sem terminal interativo"))).then(|| {
            format!(
                "{comando} {resto:?}: sucesso={} stderr={}",
                r.sucesso, r.stderr
            )
        })
    })
    .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 (ancestral do HOME cru). O `history undo` também recebe o HOME cru e aceita um `dir` sob
/// `<raiz>/cru` (chega à confirmação; para por falta de terminal).
#[test]
fn undo_aceita_dir_sob_ancestral_do_home_cru_e_para_no_terminal() {
    let errados: Vec<String> = ["adopt", "link"]
        .iter()
        .filter_map(|acao| {
            let c = cenario_com_ancestral_do_home_cru(&format!("p29-ancestral-cru-undo-{acao}"));
            let fonte = c.raiz.join("cru/dotfiles");
            std::fs::create_dir_all(&fonte).unwrap();
            std::fs::write(fonte.join(".bashrc"), "# na fonte\n").unwrap();
            let r = desfazer_com_historico_de(&c, acao, &fonte);
            (!(!r.sucesso && r.stderr.contains("sem terminal interativo")))
                .then(|| format!("{acao}: sucesso={} stderr={}", r.sucesso, r.stderr))
        })
        .collect();
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29, Sessão 171: orçamento de entradas da varredura externa. Com `.share` no HOME apontando
/// para uma pasta fora do HOME com 100.001 entradas, `dir set` falha fechado sem gravar o config e
/// `link --all` falha fechado sem transformar o erro em "pulado" nem ligar o `.bashrc`. O HOME
/// é symlink (cenario), então a fiação com real ≠ cru também é exercitada.
#[test]
fn dir_set_e_link_all_falham_fechado_acima_do_limite_de_entradas_externas() {
    let c = cenario("orcamento-externo");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# na fonte\n").unwrap();
    let externo = c.raiz.join("externo");
    std::fs::create_dir_all(&externo).unwrap();
    for i in 0..100_001 {
        std::fs::File::create(externo.join(format!("f{i:06}"))).unwrap();
    }
    symlink(&externo, c.real.join(".share")).unwrap();
    let dir = c.real.join(".share");
    let esperado = format!(
        "a varredura externa da denylist passou do limite de 100000 entradas (listando {})",
        dir.display()
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        !r.sucesso && r.stderr.contains(&esperado) && !config_foi_escrito(&c),
        "dir set: sucesso={} stderr={} config={}",
        r.sucesso,
        r.stderr,
        config_foi_escrito(&c)
    );
    escrever_config(
        &c,
        &format!(
            "version = 1\ndotfiles_dir = {:?}\n",
            fonte.to_str().unwrap()
        ),
    );
    let r = rodar(&c, &c.home, &["dotfiles", "link", "--all"]);
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && r.stdout.is_empty()
            && std::fs::symlink_metadata(c.real.join(".bashrc")).is_err(),
        "link --all: sucesso={} stdout={} stderr={}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
    let _ = std::fs::remove_dir_all(&externo);
}

/// P-29, Sessão 176: orçamento de entradas da descida sob caminho negado. Com
/// `.claude/d/d/d/d/d` (pasta no nível 6, entradas no nível 7) contendo exatamente 100.000
/// arquivos, `dir set` passa e grava o config; com o 100.001º, `dir set` falha fechado com o
/// limite e mantém o config anterior, e `link --all` falha sem stdout nem ligar o `.bashrc`. O
/// HOME é symlink (cenario), então a fiação com real ≠ cru também é exercitada.
#[test]
fn dir_set_e_link_all_falham_fechado_acima_do_limite_de_entradas_sob_caminho_negado() {
    let c = cenario("orcamento-negado");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# na fonte\n").unwrap();
    let outra = c.raiz.join("outra-fonte");
    std::fs::create_dir_all(&outra).unwrap();
    let profundo = c.real.join(".claude/d/d/d/d/d");
    std::fs::create_dir_all(&profundo).unwrap();
    for i in 0..100_000 {
        std::fs::File::create(profundo.join(format!("f{i:06}"))).unwrap();
    }
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", fonte.to_str().unwrap()],
    );
    assert!(
        r.sucesso && config_foi_escrito(&c),
        "dir set com 100000 entradas: sucesso={} stderr={} config={}",
        r.sucesso,
        r.stderr,
        config_foi_escrito(&c)
    );
    let config_do_limite =
        std::fs::read_to_string(c.config_home.join("nodus/config.toml")).unwrap();
    std::fs::File::create(profundo.join("f100000")).unwrap();
    let esperado = format!(
        "a varredura sob caminho negado da denylist passou do limite de 100000 entradas (listando {})",
        profundo.display()
    );
    let r = rodar(
        &c,
        &c.home,
        &["dotfiles", "dir", "set", outra.to_str().unwrap()],
    );
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && std::fs::read_to_string(c.config_home.join("nodus/config.toml")).unwrap()
                == config_do_limite,
        "dir set acima: sucesso={} stderr={} config_mudou={}",
        r.sucesso,
        r.stderr,
        std::fs::read_to_string(c.config_home.join("nodus/config.toml")).unwrap()
            != config_do_limite
    );
    let r = rodar(&c, &c.home, &["dotfiles", "link", "--all"]);
    assert!(
        !r.sucesso
            && r.stderr.contains(&esperado)
            && r.stdout.is_empty()
            && std::fs::symlink_metadata(c.real.join(".bashrc")).is_err(),
        "link --all: sucesso={} stdout={} stderr={}",
        r.sucesso,
        r.stdout,
        r.stderr
    );
    let _ = std::fs::remove_dir_all(&profundo);
}

/// P-29, Sessão 177: orçamento de entradas da descida sob caminho negado (Sessão 176) nos quatro
/// comandos além de `dir set` e `link --all` (testados acima): `adopt`, `link`, `snapshot` e
/// `history undo`, todos pelo `check_secret_dirs`. Com `.claude/d/d/d/d/d` (pasta no nível 6,
/// entradas no nível 7) contendo 100.001 arquivos, os quatro falham fechado com o limite, com
/// saída padrão vazia e sem efeito (arquivo do HOME e seu conteúdo, pasta-fonte e seu conteúdo,
/// `.nodus`, symlink e histórico ficam intactos). Acumula os quatro casos para que uma mutação
/// que desliga o orçamento mostre todos de uma vez. O HOME é symlink (cenario), então a fiação
/// com real ≠ cru também é exercitada.
#[test]
fn adopt_link_snapshot_e_undo_falham_fechado_acima_do_limite_de_entradas_sob_caminho_negado() {
    let c = cenario("orcamento-negado-comandos");
    let fonte = c.raiz.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::write(fonte.join(".bashrc"), "# na fonte\n").unwrap();
    escrever_config(
        &c,
        &format!(
            "version = 1\ndotfiles_dir = {:?}\n",
            fonte.to_str().unwrap()
        ),
    );
    let profundo = c.real.join(".claude/d/d/d/d/d");
    std::fs::create_dir_all(&profundo).unwrap();
    for i in 0..100_001 {
        std::fs::File::create(profundo.join(format!("f{i:06}"))).unwrap();
    }
    let esperado = format!(
        "a varredura sob caminho negado da denylist passou do limite de 100000 entradas (listando {})",
        profundo.display()
    );
    let historico = c.raiz.join("state/nodus/history.jsonl");
    let fonte_intacta = || {
        std::fs::read_to_string(fonte.join(".bashrc")).is_ok_and(|c| c == "# na fonte\n")
            && std::fs::read_dir(&fonte).is_ok_and(|it| it.count() == 1)
    };
    let mut errados = Vec::new();

    // adopt: o arquivo do HOME segue comum e com o mesmo conteúdo; nada na fonte nem no histórico.
    let adotar = c.real.join(".profile");
    std::fs::write(&adotar, "# no HOME\n").unwrap();
    let r = rodar(&c, &c.home, &["dotfiles", "adopt", ".profile"]);
    let arquivo_ok = std::fs::symlink_metadata(&adotar).is_ok_and(|meta| meta.is_file())
        && std::fs::read_to_string(&adotar).is_ok_and(|conteudo| conteudo == "# no HOME\n");
    let sem_profile_na_fonte = !fonte.join(".profile").exists();
    if !(!r.sucesso
        && r.stderr.contains(&esperado)
        && r.stdout.is_empty()
        && arquivo_ok
        && sem_profile_na_fonte
        && !historico.exists())
    {
        errados.push(format!(
            "adopt: sucesso={} stdout={} stderr={} arquivo_ok={arquivo_ok} sem_profile_na_fonte={sem_profile_na_fonte} historico={}",
            r.sucesso,
            r.stdout,
            r.stderr,
            historico.exists()
        ));
    }

    // link: nada no HOME nem no histórico, e a pasta-fonte intacta.
    let r = rodar(&c, &c.home, &["dotfiles", "link", ".bashrc"]);
    let home_sem_bashrc = std::fs::symlink_metadata(c.real.join(".bashrc")).is_err();
    let fonte_ok = fonte_intacta();
    if !(!r.sucesso
        && r.stderr.contains(&esperado)
        && r.stdout.is_empty()
        && home_sem_bashrc
        && fonte_ok
        && !historico.exists())
    {
        errados.push(format!(
            "link: sucesso={} stdout={} stderr={} home_sem_bashrc={home_sem_bashrc} fonte_ok={fonte_ok} historico={}",
            r.sucesso,
            r.stdout,
            r.stderr,
            historico.exists()
        ));
    }

    // snapshot: nada em `.nodus` na pasta-fonte, e ela continua como estava.
    let r = rodar(&c, &c.home, &["snapshot", "--name", "teste"]);
    let sem_nodus = !fonte.join(".nodus").exists();
    let fonte_ok = fonte_intacta();
    if !(!r.sucesso && r.stderr.contains(&esperado) && r.stdout.is_empty() && sem_nodus && fonte_ok)
    {
        errados.push(format!(
            "snapshot: sucesso={} stdout={} stderr={} sem_nodus={sem_nodus} fonte_ok={fonte_ok}",
            r.sucesso, r.stdout, r.stderr
        ));
    }

    // history undo: o symlink, o histórico e a pasta-fonte ficam intactos.
    symlink(fonte.join(".bashrc"), c.real.join(".bashrc")).unwrap();
    escrever_historico_dotfile(&c, "link", &fonte);
    let antes = std::fs::read(&historico).unwrap();
    let r = rodar(&c, &c.home, &["history", "undo", "1"]);
    let link_ok =
        std::fs::read_link(c.real.join(".bashrc")).is_ok_and(|alvo| alvo == fonte.join(".bashrc"));
    let historico_igual = std::fs::read(&historico).is_ok_and(|agora| agora == antes);
    let fonte_ok = fonte_intacta();
    if !(!r.sucesso
        && r.stderr.contains(&esperado)
        && r.stdout.is_empty()
        && link_ok
        && historico_igual
        && fonte_ok)
    {
        errados.push(format!(
            "history undo: sucesso={} stdout={} stderr={} link_ok={link_ok} historico_igual={historico_igual} fonte_ok={fonte_ok}",
            r.sucesso, r.stdout, r.stderr
        ));
    }

    let _ = std::fs::remove_dir_all(&profundo);
    assert!(errados.is_empty(), "{errados:#?}");
}
