//! Dotfiles no snapshot v2 e no `compare` (Fase 2, fatia 6), pelo binário de verdade.
//!
//! `pacman` e `flatpak` são scripts falsos no `PATH`; `HOME`, a pasta-fonte e o config são de
//! mentira, numa pasta própria de cada teste. As pastas dos fakes são criadas uma vez, antes de
//! qualquer `spawn` (`ETXTBSY`, ver `preset_apply_skip_flatpak.rs`).
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const PACMAN: &str = r#"#!/bin/sh
case "$1" in
  -Qe) echo "base 1-1" ;;
  *) exit 1 ;;
esac
"#;

const FLATPAK: &str = r#"#!/bin/sh
case "$1" in
  list) exit 0 ;;
  *) exit 1 ;;
esac
"#;

const V1_ANTIGO: &str = "{\"version\": 1, \"name\": \"antigo\", \"os\": {\"name\": \"Arch Linux\", \"version\": null}, \
    \"capabilities\": {\"pacman\": true, \"flatpak\": true}, \"pacman\": [\"base\"], \"flatpak\": []}\n";

fn bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("snapshot-dotfiles-bin");
        let _ = std::fs::remove_dir_all(&bin);
        std::fs::create_dir_all(&bin).unwrap();
        for (nome, conteudo) in [("pacman", PACMAN), ("flatpak", FLATPAK)] {
            let caminho = bin.join(nome);
            std::fs::write(&caminho, conteudo).unwrap();
            std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        bin
    })
}

struct Cenario {
    raiz: PathBuf,
    home: PathBuf,
    fonte: PathBuf,
    config_home: PathBuf,
}

/// Uma pasta nova por teste: HOME, pasta-fonte (dentro do HOME, como o `~/dotfiles` real) e config.
fn cenario(nome: &str, config_extra: &str) -> Cenario {
    let bin = bin();
    let raiz = std::fs::canonicalize(bin.parent().unwrap())
        .unwrap()
        .join(format!("snapshot-dotfiles-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let home = raiz.join("home");
    let fonte = home.join("dotfiles");
    let config_home = raiz.join("config");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(config_home.join("nodus")).unwrap();
    std::fs::set_permissions(
        config_home.join("nodus"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let config = config_home.join("nodus/config.toml");
    std::fs::write(
        &config,
        format!(
            "version = 1\ndotfiles_dir = {:?}\n{config_extra}",
            fonte.to_str().unwrap()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    Cenario {
        raiz,
        home,
        fonte,
        config_home,
    }
}

struct Saida {
    sucesso: bool,
    stdout: String,
    stderr: String,
}

fn rodar_com(c: &Cenario, home: Option<&Path>, args: &[&str]) -> Saida {
    let mut comando = Command::new(env!("CARGO_BIN_EXE_nodusctl"));
    comando
        .env_clear()
        .env("PATH", bin())
        .env("XDG_CONFIG_HOME", &c.config_home)
        .env("XDG_STATE_HOME", c.raiz.join("state"))
        .args(args);
    if let Some(home) = home {
        comando.env("HOME", home);
    }
    let saida = comando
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

fn rodar(c: &Cenario, args: &[&str]) -> Saida {
    rodar_com(c, Some(&c.home), args)
}

fn arquivo_do_snapshot(c: &Cenario, rotulo: &str) -> PathBuf {
    c.fonte.join(format!(".nodus/snapshots/{rotulo}.json"))
}

fn json_do_snapshot(c: &Cenario, rotulo: &str) -> serde_json::Value {
    let texto = std::fs::read_to_string(arquivo_do_snapshot(c, rotulo)).unwrap();
    serde_json::from_str(&texto).unwrap()
}

/// `(caminho, estado)` de cada dotfile do snapshot, na ordem do arquivo.
fn estados(json: &serde_json::Value) -> Vec<(String, String)> {
    json["dotfiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["path"].as_str().unwrap().to_string(),
                d["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// `.bashrc` ligado à fonte, `.gitconfig` arquivo, `.zshrc` symlink para outro lugar, `.tmux.conf` pasta.
fn montar_home(c: &Cenario) {
    std::fs::write(c.fonte.join(".bashrc"), "# bashrc\n").unwrap();
    symlink(c.fonte.join(".bashrc"), c.home.join(".bashrc")).unwrap();
    std::fs::write(c.home.join(".gitconfig"), "[user]\n").unwrap();
    symlink("/etc/hostname", c.home.join(".zshrc")).unwrap();
    std::fs::create_dir_all(c.home.join(".tmux.conf")).unwrap();
}

#[test]
fn grava_o_estado_de_cada_dotfile_da_lista_e_nada_do_home() {
    let c = cenario("grava", "");
    montar_home(&c);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(s.sucesso, "{}", s.stderr);
    assert!(s.stdout.contains("Snapshot gravado em"), "{}", s.stdout);
    let json = json_do_snapshot(&c, "teste");
    assert_eq!(json["version"], 2);
    assert_eq!(json["capabilities"]["dotfiles"], true);
    let esperado = [
        (".bash_logout", "missing"),
        (".bash_profile", "missing"),
        (".bashrc", "linked"),
        (".config/git/config", "missing"),
        (".gitconfig", "file"),
        (".profile", "missing"),
        (".tmux.conf", "other"),
        (".vimrc", "missing"),
        (".zshrc", "other"),
    ];
    let esperado: Vec<(String, String)> = esperado
        .iter()
        .map(|(p, e)| (p.to_string(), e.to_string()))
        .collect();
    assert_eq!(estados(&json), esperado);
    // O repo pode ser público: nem o HOME, nem o alvo do symlink, nem tamanho ou conteúdo.
    let texto = std::fs::read_to_string(arquivo_do_snapshot(&c, "teste")).unwrap();
    for proibido in [
        c.raiz.to_str().unwrap(),
        "hostname",
        "bashrc\\n",
        "[user]",
        "size",
        "target",
    ] {
        assert!(!texto.contains(proibido), "{proibido:?} vazou:\n{texto}");
    }
    let modo = std::fs::metadata(arquivo_do_snapshot(&c, "teste"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(modo, 0o600);
}

#[test]
fn gravar_de_novo_sem_mudar_nada_da_os_mesmos_bytes() {
    let c = cenario("bytes", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "teste"]).sucesso);
    let primeiro = std::fs::read(arquivo_do_snapshot(&c, "teste")).unwrap();
    assert!(rodar(&c, &["snapshot", "--name", "teste"]).sucesso);
    assert_eq!(
        primeiro,
        std::fs::read(arquivo_do_snapshot(&c, "teste")).unwrap()
    );
}

#[test]
fn skip_e_extra_do_config_mudam_a_lista_do_snapshot() {
    let c = cenario(
        "lista",
        "dotfiles_skip = [\".bashrc\"]\ndotfiles_extra = [\".config/foo/conf\"]\n",
    );
    montar_home(&c);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(s.sucesso, "{}", s.stderr);
    let caminhos: Vec<String> = estados(&json_do_snapshot(&c, "teste"))
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert!(!caminhos.contains(&".bashrc".to_string()), "{caminhos:?}");
    assert!(
        caminhos.contains(&".config/foo/conf".to_string()),
        "{caminhos:?}"
    );
    assert_eq!(
        caminhos.len(),
        9,
        "8 do padrão (sem .bashrc) + 1 extra: {caminhos:?}"
    );
}

#[test]
fn o_compare_mostra_a_divergencia_de_dotfiles_entre_dois_snapshots() {
    let c = cenario("compare", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "um"]).sucesso);
    // O `.bashrc` deixa de ser symlink para a fonte e vira arquivo solto.
    std::fs::remove_file(c.home.join(".bashrc")).unwrap();
    std::fs::write(c.home.join(".bashrc"), "# solto\n").unwrap();
    assert!(rodar(&c, &["snapshot", "--name", "dois"]).sucesso);

    let s = rodar(&c, &["compare", "um", "dois"]);
    assert!(s.sucesso, "divergir não é erro: {}", s.stderr);
    assert!(s.stdout.contains("Dotfiles: 8 em comum\n"), "{}", s.stdout);
    assert!(
        s.stdout
            .contains("  diferem (1):\n    .bashrc: um ligado, dois arquivo\n"),
        "{}",
        s.stdout
    );
    assert!(!s.stdout.contains("Sem divergências"), "{}", s.stdout);

    let j = rodar(&c, &["compare", "um", "dois", "--json"]);
    assert!(j.sucesso, "{}", j.stderr);
    let json: serde_json::Value = serde_json::from_str(&j.stdout).unwrap();
    assert_eq!(json["dotfiles"]["status"], "compared");
    assert_eq!(json["dotfiles"]["same"], 8);
    assert_eq!(
        json["dotfiles"]["differ"],
        serde_json::json!([{"path": ".bashrc", "a": "linked", "b": "file"}])
    );

    let igual = rodar(&c, &["compare", "um", "um"]);
    assert!(igual.sucesso, "{}", igual.stderr);
    assert!(
        igual.stdout.contains("Sem divergências.\n"),
        "{}",
        igual.stdout
    );
}

#[test]
fn o_compare_com_um_snapshot_v1_diz_que_dotfiles_nao_sao_comparaveis() {
    let c = cenario("v1", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "teste"]).sucesso);
    // O snapshot que o dono já tem no repo: v1, gravado por um nodus anterior.
    std::fs::write(arquivo_do_snapshot(&c, "antigo"), V1_ANTIGO).unwrap();
    std::fs::set_permissions(
        arquivo_do_snapshot(&c, "antigo"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();

    let s = rodar(&c, &["compare", "antigo", "teste"]);
    assert!(s.sucesso, "{}", s.stderr);
    assert!(
        s.stdout
            .contains("Dotfiles: não comparável, antigo não registrou dotfiles"),
        "{}",
        s.stdout
    );
    assert!(
        s.stdout.contains("nodusctl snapshot"),
        "diz como resolver: {}",
        s.stdout
    );
    let j = rodar(&c, &["compare", "antigo", "teste", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&j.stdout).unwrap();
    assert_eq!(
        json["dotfiles"],
        serde_json::json!({"status": "not_comparable", "lacks": ["antigo"]})
    );
}

#[test]
fn o_preset_status_continua_lendo_snapshots_v1_e_v2() {
    let c = cenario("status", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "teste"]).sucesso);
    std::fs::write(arquivo_do_snapshot(&c, "antigo"), V1_ANTIGO).unwrap();
    std::fs::set_permissions(
        arquivo_do_snapshot(&c, "antigo"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let preset = c.raiz.join("preset.toml");
    std::fs::write(
        &preset,
        "version = 1\npacman = [\"base\", \"git\"]\nflatpak = []\n",
    )
    .unwrap();

    let s = rodar(
        &c,
        &["preset", "status", preset.to_str().unwrap(), "--json"],
    );
    assert!(s.sucesso, "{}", s.stderr);
    let json: serde_json::Value = serde_json::from_str(&s.stdout).unwrap();
    let maquinas: Vec<&str> = json["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["machine"].as_str().unwrap())
        .collect();
    assert_eq!(maquinas, ["antigo", "teste"]);
    assert_eq!(
        json["unreadable"].as_array().unwrap().len(),
        0,
        "{}",
        s.stdout
    );
}

// `compare --all` (Fase 2, fatia 7): todos os pares de snapshots legíveis, em ordem de rótulo.

fn gravar_v1(c: &Cenario, rotulo: &str) {
    let texto = V1_ANTIGO.replacen(
        "\"name\": \"antigo\"",
        &format!("\"name\": \"{rotulo}\""),
        1,
    );
    let caminho = arquivo_do_snapshot(c, rotulo);
    std::fs::write(&caminho, texto).unwrap();
    std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn posicao(texto: &str, trecho: &str) -> usize {
    texto
        .find(trecho)
        .unwrap_or_else(|| panic!("falta {trecho:?}:\n{texto}"))
}

#[test]
fn compare_all_compara_todos_os_pares_em_ordem_de_rotulo() {
    let c = cenario("all-pares", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "a-um"]).sucesso);
    std::fs::remove_file(c.home.join(".bashrc")).unwrap();
    std::fs::write(c.home.join(".bashrc"), "# solto\n").unwrap();
    assert!(rodar(&c, &["snapshot", "--name", "b-dois"]).sucesso);
    gravar_v1(&c, "c-antigo");

    let s = rodar(&c, &["compare", "--all"]);
    assert!(s.sucesso, "{}", s.stderr);
    let primeiro = posicao(&s.stdout, "Comparando a-um com b-dois");
    let segundo = posicao(&s.stdout, "Comparando a-um com c-antigo");
    let terceiro = posicao(&s.stdout, "Comparando b-dois com c-antigo");
    assert!(primeiro < segundo && segundo < terceiro, "{}", s.stdout);
    assert_eq!(
        s.stdout.matches("\n\nComparando ").count(),
        2,
        "{}",
        s.stdout
    );
    assert!(
        s.stdout
            .contains("    .bashrc: a-um ligado, b-dois arquivo\n"),
        "{}",
        s.stdout
    );
    assert!(
        s.stdout
            .contains("Dotfiles: não comparável, c-antigo não registrou dotfiles"),
        "{}",
        s.stdout
    );

    let j = rodar(&c, &["compare", "--all", "--json"]);
    assert!(j.sucesso, "{}", j.stderr);
    let json: serde_json::Value = serde_json::from_str(&j.stdout).unwrap();
    let pares: Vec<(&str, &str)> = json["comparisons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["a"].as_str().unwrap(), p["b"].as_str().unwrap()))
        .collect();
    assert_eq!(
        pares,
        [
            ("a-um", "b-dois"),
            ("a-um", "c-antigo"),
            ("b-dois", "c-antigo")
        ]
    );
    assert_eq!(json["unreadable"].as_array().unwrap().len(), 0);
}

#[test]
fn compare_all_com_um_ou_nenhum_snapshot_nao_e_erro() {
    let c = cenario("all-poucos", "");
    montar_home(&c);
    let zero = rodar(&c, &["compare", "--all"]);
    assert!(zero.sucesso, "{}", zero.stderr);
    assert!(
        zero.stdout
            .contains("Preciso de pelo menos dois snapshots legíveis para comparar (há 0)."),
        "{}",
        zero.stdout
    );
    assert!(rodar(&c, &["snapshot", "--name", "so-um"]).sucesso);
    let um = rodar(&c, &["compare", "--all"]);
    assert!(um.sucesso, "{}", um.stderr);
    assert!(
        um.stdout
            .contains("Preciso de pelo menos dois snapshots legíveis para comparar (há 1)."),
        "{}",
        um.stdout
    );
    let j = rodar(&c, &["compare", "--all", "--json"]);
    assert!(j.sucesso, "{}", j.stderr);
    let json: serde_json::Value = serde_json::from_str(&j.stdout).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"comparisons": [], "unreadable": []})
    );
}

#[test]
fn compare_all_snapshot_ilegivel_vira_aviso_e_os_outros_sao_comparados() {
    let c = cenario("all-ilegivel", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "a-um"]).sucesso);
    assert!(rodar(&c, &["snapshot", "--name", "b-dois"]).sucesso);
    let ruim = arquivo_do_snapshot(&c, "ruim");
    std::fs::write(&ruim, "não é json").unwrap();
    std::fs::set_permissions(&ruim, std::fs::Permissions::from_mode(0o600)).unwrap();

    let s = rodar(&c, &["compare", "--all"]);
    assert!(
        s.sucesso,
        "um snapshot ruim não derruba o comando: {}",
        s.stderr
    );
    assert_eq!(s.stdout.matches("Comparando ").count(), 1, "{}", s.stdout);
    assert!(
        s.stdout
            .contains("Aviso: não consegui ler o snapshot ruim: "),
        "{}",
        s.stdout
    );
    let j = rodar(&c, &["compare", "--all", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&j.stdout).unwrap();
    assert_eq!(json["comparisons"].as_array().unwrap().len(), 1);
    assert_eq!(json["unreadable"][0]["label"], "ruim");
    assert!(!json["unreadable"][0]["reason"].as_str().unwrap().is_empty());
}

#[test]
fn compare_all_com_dois_snapshots_sai_igual_ao_compare_dos_dois_rotulos() {
    let c = cenario("all-igual", "");
    montar_home(&c);
    assert!(rodar(&c, &["snapshot", "--name", "a-um"]).sucesso);
    std::fs::remove_file(c.home.join(".bashrc")).unwrap();
    assert!(rodar(&c, &["snapshot", "--name", "b-dois"]).sucesso);

    let todos = rodar(&c, &["compare", "--all"]);
    let par = rodar(&c, &["compare", "a-um", "b-dois"]);
    assert!(todos.sucesso && par.sucesso);
    assert_eq!(todos.stdout, par.stdout);
    let todos_json: serde_json::Value =
        serde_json::from_str(&rodar(&c, &["compare", "--all", "--json"]).stdout).unwrap();
    let par_json: serde_json::Value =
        serde_json::from_str(&rodar(&c, &["compare", "a-um", "b-dois", "--json"]).stdout).unwrap();
    assert_eq!(todos_json["comparisons"][0], par_json);
}

#[test]
fn compare_all_e_rotulos_juntos_e_erro_de_uso_e_nao_le_nada() {
    let c = cenario("all-uso", "");
    montar_home(&c);
    for args in [
        ["compare", "--all", "a-um"].as_slice(),
        ["compare", "--all", "a-um", "b-dois"].as_slice(),
    ] {
        let s = rodar(&c, args);
        assert!(!s.sucesso, "{args:?}");
        assert!(s.stdout.is_empty(), "{args:?}: {}", s.stdout);
    }
}

#[test]
fn sem_home_valido_o_snapshot_erra_e_nao_grava() {
    let c = cenario("sem-home", "");
    montar_home(&c);
    for home in [None, Some(Path::new("relativo"))] {
        let s = rodar_com(&c, home, &["snapshot", "--name", "teste"]);
        assert!(!s.sucesso, "{home:?}");
        assert!(s.stderr.contains("HOME"), "{home:?}: {}", s.stderr);
        assert!(
            !arquivo_do_snapshot(&c, "teste").exists(),
            "{home:?}: não pode gravar um snapshot sem dotfiles"
        );
    }
}

// ---- P-29 a4c: o snapshot grava `.nodus/snapshots/` na pasta-fonte, então confere a denylist ----

/// Troca a pasta-fonte do config escrito pelo `cenario` (as permissões 0600 ficam).
fn config_com_fonte(c: &Cenario, fonte: &Path) {
    std::fs::write(
        c.config_home.join("nodus/config.toml"),
        format!(
            "version = 1\ndotfiles_dir = {:?}\n",
            fonte.to_str().unwrap()
        ),
    )
    .unwrap();
}

fn recusou_por_segredo(s: &Saida) -> bool {
    !s.sucesso && s.stderr.contains("segredo ou credencial")
}

/// A pasta-fonte dentro de `~/.ssh` (config à mão): o snapshot recusa e não cria `.nodus/` nela.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_de_uma_pasta_de_segredo() {
    let c = cenario("a4c-texto", "");
    montar_home(&c);
    let ssh = c.home.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    config_com_fonte(&c, &ssh);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let esperado = format!(
        "a pasta-fonte {} está dentro do destino de ~/.ssh, um caminho de segredo ou credencial",
        ssh.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&esperado),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
    assert!(!ssh.join(".nodus").exists(), "o snapshot gravou na recusa");
}

/// `~/.ssh` é symlink para uma pasta fora do HOME e a pasta-fonte mora nela: pelo destino resolvido.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_do_destino_de_uma_pasta_de_segredo_symlink() {
    let c = cenario("a4c-destino", "");
    montar_home(&c);
    let cofre = c.raiz.join("cofre/ssh");
    let fonte = cofre.join("dot");
    std::fs::create_dir_all(&fonte).unwrap();
    symlink(&cofre, c.home.join(".ssh")).unwrap();
    config_com_fonte(&c, &fonte);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let frase = format!(
        "está dentro do destino de ~/.ssh ({}), um caminho de segredo ou credencial",
        cofre.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&frase) && !fonte.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// P-29 (history aninhada). `~/.config/fish/fish_history` é symlink para uma pasta fora do HOME e
/// a pasta-fonte mora nela: o snapshot recusa pelo destino resolvido do `*_history` aninhado.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_do_destino_de_history_aninhada_symlink() {
    let c = cenario("a4c-aninhada", "");
    montar_home(&c);
    let cofre = c.raiz.join("cofre/hist");
    let fonte = cofre.join("dot");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(c.home.join(".config/fish")).unwrap();
    symlink(&cofre, c.home.join(".config/fish/fish_history")).unwrap();
    config_com_fonte(&c, &fonte);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let frase = format!(
        "está dentro do destino de ~/.config/fish/fish_history ({}), um caminho de segredo ou credencial",
        cofre.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&frase) && !fonte.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// P-29 (ancestral symlinkado de `*_history`). `~/.local/share -> <raiz>/cofre/alvo` (fora do HOME
/// e da pasta-fonte), `alvo/fish_history -> cofre/segredo` e a pasta-fonte mora em
/// `cofre/segredo/dot`: o snapshot recusa pelo destino resolvido do `*_history` escondido atrás do
/// ancestral symlinkado.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_do_destino_de_history_atras_de_ancestral_symlinkado_para_fora()
 {
    let c = cenario("a4c-hist-ancestral", "");
    let alvo = c.raiz.join("cofre/alvo");
    let segredo = c.raiz.join("cofre/segredo");
    let fonte = segredo.join("dot");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(&alvo).unwrap();
    symlink(&segredo, alvo.join("fish_history")).unwrap();
    std::fs::create_dir_all(c.home.join(".local")).unwrap();
    symlink(&alvo, c.home.join(".local/share")).unwrap();
    config_com_fonte(&c, &fonte);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let frase = format!(
        "está dentro do destino de ~/.local/share/fish_history ({}), um caminho de segredo ou credencial",
        segredo.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&frase) && !fonte.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// Controle: um ancestral symlinkado para fora sem `*_history` (e com symlink comum apontando para
/// a pasta-fonte) não recusa o snapshot; a árvore externa seguida não vira caminho negado.
#[test]
fn o_snapshot_aceita_pasta_fonte_com_ancestral_symlinkado_para_fora_sem_history() {
    let c = cenario("a4c-hist-ancestral-controle", "");
    montar_home(&c);
    let alvo = c.raiz.join("cofre/alvo");
    std::fs::create_dir_all(&alvo).unwrap();
    symlink(c.fonte.join(".bashrc"), alvo.join("link-para-fonte")).unwrap();
    std::fs::create_dir_all(c.home.join(".local")).unwrap();
    symlink(&alvo, c.home.join(".local/share")).unwrap();
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(
        s.sucesso && c.fonte.join(".nodus/snapshots/teste.json").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// P-29 (descendentes). `~/.ssh/chaves` é symlink para uma pasta fora do HOME e a pasta-fonte
/// mora nela: o snapshot recusa pelo destino resolvido do symlink descendente de nome fixo.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_do_destino_de_symlink_descendente_de_nome_fixo() {
    let c = cenario("a4c-descendente", "");
    montar_home(&c);
    let cofre = c.raiz.join("cofre/ssh");
    let fonte = cofre.join("dot");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(c.home.join(".ssh")).unwrap();
    symlink(&cofre, c.home.join(".ssh/chaves")).unwrap();
    config_com_fonte(&c, &fonte);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let frase = format!(
        "está dentro do destino de ~/.ssh/chaves ({}), um caminho de segredo ou credencial",
        cofre.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&frase) && !fonte.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// P-29 (descendentes). `~/.ssh -> <raiz>/cofre/ssh` e `cofre/ssh/chaves -> cofre/segredo`: a
/// pasta-fonte mora em `cofre/segredo/dot`; o snapshot recusa pelo destino resolvido do descendente
/// atrás da raiz negada symlinkada para fora do HOME e da pasta-fonte.
#[test]
fn o_snapshot_recusa_pasta_fonte_dentro_do_destino_de_descendente_de_raiz_negra_symlinkada_para_fora()
 {
    let c = cenario("a4c-desc-raiz-fora", "");
    montar_home(&c);
    let cofre = c.raiz.join("cofre/ssh");
    let segredo = c.raiz.join("cofre/segredo");
    let fonte = segredo.join("dot");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(&cofre).unwrap();
    symlink(&cofre, c.home.join(".ssh")).unwrap();
    symlink(&segredo, cofre.join("chaves")).unwrap();
    config_com_fonte(&c, &fonte);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    let frase = format!(
        "está dentro do destino de ~/.ssh/chaves ({}), um caminho de segredo ou credencial",
        segredo.display()
    );
    assert!(
        recusou_por_segredo(&s) && s.stderr.contains(&frase) && !fonte.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// Layout stow: `~/.ssh -> ~/dotfiles/ssh`, a pasta-fonte CONTÉM o destino. O snapshot não copia
/// segredo nenhum (só grava o JSON do inventário), então esse lado da denylist não vale aqui, como
/// no `undo`: o snapshot grava.
#[test]
fn o_snapshot_aceita_pasta_fonte_que_contem_o_destino_de_uma_pasta_de_segredo_symlink() {
    let c = cenario("a4c-contem", "");
    montar_home(&c);
    let destino = c.fonte.join("ssh");
    std::fs::create_dir_all(&destino).unwrap();
    symlink(&destino, c.home.join(".ssh")).unwrap();
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(s.sucesso, "stderr={}", s.stderr);
    assert!(arquivo_do_snapshot(&c, "teste").exists());
}

/// P-29 S5 (caracterização). Pasta de segredo pendurada apontando para dentro da pasta-fonte não
/// impede o snapshot: o lado "dentro" não a inclui, e resolver o pendurado não falha.
#[test]
fn o_snapshot_aceita_pasta_de_segredo_pendurada() {
    let c = cenario("a4c-pendurado", "");
    montar_home(&c);
    let destino = c.fonte.join("ssh");
    symlink(&destino, c.home.join(".ssh")).unwrap();
    assert_eq!(
        std::fs::canonicalize(c.home.join(".ssh"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "premissa: ~/.ssh pendurado não resolve"
    );
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(s.sucesso, "stderr={}", s.stderr);
    assert!(arquivo_do_snapshot(&c, "teste").exists());
}

/// Um HOME absoluto que não existe não impede o snapshot (antes do a4c ele gravava, com tudo
/// `missing`): sem HOME resolvível a pasta-fonte, que existe, não pode estar dentro dele.
#[test]
fn o_snapshot_com_home_inexistente_continua_gravando() {
    let c = cenario("a4c-home-inexistente", "");
    let s = rodar_com(
        &c,
        Some(Path::new("/nao/existe/mesmo")),
        &["snapshot", "--name", "teste"],
    );
    assert!(s.sucesso, "stderr={}", s.stderr);
    assert!(arquivo_do_snapshot(&c, "teste").exists());
}

/// P-29 (a) no snapshot: com o HOME por symlink (`link -> home`), as recusas valem contra o HOME REAL.
/// A pasta-fonte em `<home real>/.ssh` e o próprio HOME real são recusados; `<home real>/dotfiles`
/// grava (o gêmeo que prova que o HOME por symlink, sozinho, não recusa nada).
#[test]
fn o_snapshot_com_home_por_symlink_confere_a_denylist_contra_o_home_real() {
    let c = cenario("a4c-home-symlink", "");
    montar_home(&c);
    let atalho = c.raiz.join("atalho-do-home");
    symlink(&c.home, &atalho).unwrap();
    let ssh = c.home.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    let mut errados = Vec::new();
    for (quem, fonte, esperado) in [
        (".ssh", ssh.clone(), "segredo ou credencial"),
        ("próprio HOME", c.home.clone(), "próprio HOME"),
    ] {
        config_com_fonte(&c, &fonte);
        let s = rodar_com(&c, Some(&atalho), &["snapshot", "--name", "teste"]);
        if s.sucesso || !s.stderr.contains(esperado) || fonte.join(".nodus").exists() {
            errados.push(format!("{quem}: sucesso={} stderr={}", s.sucesso, s.stderr));
        }
    }
    config_com_fonte(&c, &c.fonte);
    let s = rodar_com(&c, Some(&atalho), &["snapshot", "--name", "teste"]);
    if !s.sucesso || !arquivo_do_snapshot(&c, "teste").exists() {
        errados.push(format!("gêmeo: sucesso={} stderr={}", s.sucesso, s.stderr));
    }
    assert!(errados.is_empty(), "{errados:#?}");
}

/// P-29 a4 (revisão). HOME que é symlink em loop com caractere de controle no nome: o erro do
/// snapshot que resolve o HOME troca o controle por `?` no stderr.
#[test]
fn o_snapshot_escapa_controle_no_home_em_loop() {
    let c = cenario("a4c-home-loop-controle", "");
    let home = c.raiz.join("home\u{1b}[31m");
    symlink(&home, &home).unwrap();
    assert!(
        std::fs::canonicalize(&home).is_err(),
        "premissa: o HOME do cenário é um loop"
    );
    let s = rodar_com(&c, Some(&home), &["snapshot", "--name", "teste"]);
    assert!(
        !s.sucesso
            && s.stderr.contains("resolvendo o HOME")
            && s.stderr.contains("home?[31m")
            && !s.stderr.chars().any(|ch| ch.is_control() && ch != '\n')
            && !arquivo_do_snapshot(&c, "teste").exists(),
        "sucesso={} stderr={:?}",
        s.sucesso,
        s.stderr
    );
}

/// A pasta-fonte que é o próprio HOME é recusada (como no `adopt`): nada é gravado.
#[test]
fn o_snapshot_recusa_o_proprio_home_como_pasta_fonte() {
    let c = cenario("a4c-home", "");
    montar_home(&c);
    config_com_fonte(&c, &c.home);
    let s = rodar(&c, &["snapshot", "--name", "teste"]);
    assert!(
        !s.sucesso && s.stderr.contains("próprio HOME") && !c.home.join(".nodus").exists(),
        "sucesso={} stderr={}",
        s.sucesso,
        s.stderr
    );
}

/// P-29 (ancestral do HOME cru). `<raiz>/cru/u -> <raiz>/real` e `.ssh/para_cru -> <raiz>/cru`:
/// `snapshot` recebe o HOME cru na checagem "dentro" e grava na pasta-fonte sob `<raiz>/cru`.
#[test]
fn o_snapshot_aceita_pasta_fonte_sob_ancestral_do_home_cru() {
    let c = cenario("p29-ancestral-cru", "");
    let cru = c.raiz.join("cru");
    let real = c.raiz.join("real");
    let fonte = cru.join("dotfiles");
    std::fs::create_dir_all(&fonte).unwrap();
    std::fs::create_dir_all(real.join(".ssh")).unwrap();
    let home_cru = cru.join("u");
    symlink(&real, &home_cru).unwrap();
    symlink(&cru, real.join(".ssh/para_cru")).unwrap();
    assert_eq!(
        std::fs::canonicalize(&home_cru).unwrap(),
        std::fs::canonicalize(&real).unwrap()
    );
    assert!(home_cru.starts_with(&cru));
    assert!(!real.starts_with(&cru));
    config_com_fonte(&c, &fonte);
    let s = rodar_com(&c, Some(&home_cru), &["snapshot", "--name", "teste"]);
    assert!(s.sucesso, "sucesso={} stderr={}", s.sucesso, s.stderr);
    assert!(fonte.join(".nodus/snapshots/teste.json").exists());
}
