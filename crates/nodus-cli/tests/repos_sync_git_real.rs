//! `nodusctl repos sync` (ADR 0034) pelo binário de verdade e com o `git` do sistema, nos três casos
//! que o ADR deixou como "não verificado" (P-20): repositório com submódulo, `.git` que é arquivo
//! (worktree) e filtro `filter.lfs.*` na config.
//!
//! Os remotos são pastas locais (`git init --bare`); `HOME`, `XDG_STATE_HOME` e `XDG_CONFIG_HOME` são
//! de mentira, numa pasta própria de cada teste (o histórico do dono nunca é tocado).
//!
//! O `--json` só imprime o plano (`repos_sync.rs`, antes de perguntar). Para o avanço de verdade o
//! comando pergunta `[s/N]` e recusa sem terminal; por isso o avanço roda sob um pseudo-terminal do
//! `script` (util-linux): o teste espera o `[s/N]` aparecer e só então responde `s`. Se o `script` não
//! existir, os testes falham com a mensagem dizendo isso (não pulam em silêncio).
//!
//! Cada teste afirma a premissa do cenário na própria resposta (o `.git` é mesmo um arquivo, o remoto
//! do submódulo tem mesmo um commit novo, a config tem mesmo `filter.lfs.*`) e há um controle por
//! caso: o repositório comum que avança (isola o pseudo-terminal e o cenário), o `pull` recursivo que
//! move o submódulo (prova que o cenário enxerga um submódulo movido) e o `merge` sem o gate que
//! executa o filtro (prova que o canário dispara onde o `sync` roda o `merge`).
#![cfg(unix)]

use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Roda `git` isolado do `$HOME` e da config do sistema. `protocol.file.allow=always` é só deste
/// teste: o submódulo local (`file://`) exige, e o `-c` passa para os `git` filhos.
fn git_saida(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "protocol.file.allow=always"])
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "init.defaultBranch=main", "-C"])
        .arg(dir)
        .args(args)
        .output()
        .unwrap()
}

/// A saída (sem o `\n` final) de um `git` que tem de dar certo.
fn git(dir: &Path, args: &[&str]) -> String {
    let saida = git_saida(dir, args);
    assert!(
        saida.status.success(),
        "git {args:?} em {}: {}",
        dir.display(),
        String::from_utf8_lossy(&saida.stderr)
    );
    String::from_utf8_lossy(&saida.stdout).trim().to_string()
}

fn git_deu_certo(dir: &Path, args: &[&str]) -> bool {
    git_saida(dir, args).status.success()
}

struct Cenario {
    raiz: PathBuf,
    /// A pasta cujos filhos diretos o `repos sync` examina.
    ws: PathBuf,
    state: PathBuf,
}

/// Uma pasta nova por teste, sob `CARGO_TARGET_TMPDIR`, com o workspace vazio.
fn cenario(nome: &str) -> Cenario {
    let base = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let raiz = base.join(format!("repos-sync-git-real-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let ws = raiz.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(raiz.join("home")).unwrap();
    std::fs::create_dir_all(raiz.join("config")).unwrap();
    let state = raiz.join("state");
    Cenario { raiz, ws, state }
}

fn remoto(raiz: &Path, nome: &str) -> PathBuf {
    raiz.join(format!("{nome}.git"))
}

/// Cria o remoto `<raiz>/<nome>.git` (bare) e a semente `<raiz>/<nome>-semente`, que empurra para
/// ele. A semente começa com 1 commit: `a.txt` = "um\n" e os `extras`.
fn semear(raiz: &Path, nome: &str, extras: &[(&str, &str)]) -> PathBuf {
    let nome_semente = format!("{nome}-semente");
    let semente = raiz.join(&nome_semente);
    git(raiz, &["init", "-q", &nome_semente]);
    std::fs::write(semente.join("a.txt"), "um\n").unwrap();
    for (arquivo, conteudo) in extras {
        std::fs::write(semente.join(arquivo), conteudo).unwrap();
    }
    git(&semente, &["add", "-A"]);
    git(&semente, &["commit", "-q", "-m", "um"]);
    let remoto = remoto(raiz, nome);
    git(raiz, &["init", "-q", "--bare", &format!("{nome}.git")]);
    git(
        &semente,
        &["remote", "add", "origin", remoto.to_str().unwrap()],
    );
    git(&semente, &["push", "-q", "origin", "HEAD:main"]);
    semente
}

fn clonar(raiz: &Path, nome: &str, destino: &Path, flags: &[&str]) {
    let remoto = remoto(raiz, nome);
    let mut args = vec!["clone", "-q"];
    args.extend(flags);
    args.extend([remoto.to_str().unwrap(), destino.to_str().unwrap()]);
    git(raiz, &args);
}

/// Um commit novo na semente (`arquivo` = `conteudo`, mais o que já estiver no índice) e o push.
fn avancar(semente: &Path, arquivo: &str, conteudo: &str) {
    std::fs::write(semente.join(arquivo), conteudo).unwrap();
    git(semente, &["add", "-A"]);
    git(semente, &["commit", "-q", "-m", "avanca"]);
    git(semente, &["push", "-q", "origin", "HEAD:main"]);
}

/// Quantos commits o HEAD tem a menos que o upstream (só vale depois de um `fetch`).
fn atras(repo: &Path) -> String {
    git(repo, &["rev-list", "--count", "HEAD..@{u}"])
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"])
}

fn ler(arquivo: &Path) -> String {
    std::fs::read_to_string(arquivo).unwrap()
}

/// O ambiente do `nodusctl`: nada do dono, `PATH` real (o `git` de verdade).
fn comando_nodusctl(c: &Cenario, programa: &str) -> Command {
    let mut comando = Command::new(programa);
    comando
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", c.raiz.join("home"))
        .env("XDG_CONFIG_HOME", c.raiz.join("config"))
        .env("XDG_STATE_HOME", &c.state);
    comando
}

/// O plano em JSON (sem terminal, sem perguntar, sem avançar). Faz o `fetch`, como o sync faz.
fn plano(c: &Cenario) -> Vec<Value> {
    let saida = comando_nodusctl(c, env!("CARGO_BIN_EXE_nodusctl"))
        .args(["repos", "sync", c.ws.to_str().unwrap(), "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let texto = String::from_utf8_lossy(&saida.stdout);
    let erro = String::from_utf8_lossy(&saida.stderr);
    assert!(saida.status.success(), "--json falhou: {texto} {erro}");
    match serde_json::from_str(&texto) {
        Ok(Value::Array(itens)) => itens,
        outro => panic!("o plano não é uma lista JSON ({outro:?}): {texto}"),
    }
}

fn item<'a>(plano: &'a [Value], nome: &str) -> &'a Value {
    plano
        .iter()
        .find(|i| i["name"] == nome)
        .unwrap_or_else(|| panic!("{nome} não está no plano: {plano:?}"))
}

struct Terminal {
    codigo: Option<i32>,
    /// Tudo o que o `nodusctl` escreveu no terminal (`\r\n` virou `\n`).
    texto: String,
    /// O `[s/N]` apareceu e a resposta foi enviada.
    perguntou: bool,
    /// O stderr do próprio `script`.
    erro: String,
}

fn aspas(texto: &str) -> String {
    format!("'{}'", texto.replace('\'', "'\\''"))
}

/// `nodusctl repos sync <ws>` com um pseudo-terminal (`script -qec`): `stdin.is_terminal()` fica
/// verdadeiro. A resposta só é enviada depois de o `[s/N]` aparecer na saída.
fn sync_no_terminal(c: &Cenario, resposta: &str) -> Terminal {
    let linha = format!(
        "{} repos sync {}",
        aspas(env!("CARGO_BIN_EXE_nodusctl")),
        aspas(c.ws.to_str().unwrap())
    );
    let mut filho = comando_nodusctl(c, "script")
        .args(["-qec", &linha, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("o `script` (util-linux) é preciso para dar um terminal ao nodusctl");
    let mut entrada = filho.stdin.take().unwrap();
    let mut saida = filho.stdout.take().unwrap();
    let mut bytes = Vec::new();
    let mut bloco = [0u8; 1024];
    let mut perguntou = false;
    loop {
        let lidos = saida.read(&mut bloco).unwrap_or(0);
        if lidos == 0 {
            break;
        }
        bytes.extend_from_slice(&bloco[..lidos]);
        if !perguntou && String::from_utf8_lossy(&bytes).contains("[s/N]") {
            let _ = entrada.write_all(resposta.as_bytes());
            let _ = entrada.flush();
            perguntou = true;
        }
    }
    let status = filho.wait().unwrap();
    drop(entrada);
    let mut erro = String::new();
    filho
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut erro)
        .unwrap();
    Terminal {
        codigo: status.code(),
        texto: String::from_utf8_lossy(&bytes).replace("\r\n", "\n"),
        perguntou,
        erro,
    }
}

/// As linhas do histórico do `nodusctl` (vazio se o arquivo nem existe).
fn historico(c: &Cenario) -> Vec<Value> {
    match std::fs::read_to_string(c.state.join("nodus/history.jsonl")) {
        Ok(texto) => texto
            .lines()
            .map(|linha| serde_json::from_str(linha).unwrap())
            .collect(),
        Err(_) => vec![],
    }
}

/// O sync terminou bem, perguntou e avançou `n` repositórios.
fn confere_que_avancou(t: &Terminal, n: usize) {
    let (texto, erro) = (&t.texto, &t.erro);
    let mensagem = format!("{texto}\n(stderr do script: {erro})");
    assert!(t.perguntou, "o [s/N] não apareceu:\n{mensagem}");
    assert_eq!(t.codigo, Some(0), "{mensagem}");
    assert!(
        t.texto.contains(&format!("Avançaram {n} repositório(s).")),
        "{mensagem}"
    );
}

// --- controle: o cenário monta e o pseudo-terminal funciona ---

#[test]
fn controle_repositorio_limpo_e_atras_avanca_pelo_binario_com_terminal() {
    let c = cenario("controle");
    let semente = semear(&c.raiz, "limpo", &[]);
    let repo = c.ws.join("limpo");
    clonar(&c.raiz, "limpo", &repo, &[]);
    avancar(&semente, "a.txt", "dois\n");
    let antes = head(&repo);

    let itens = plano(&c);
    assert_eq!(itens.len(), 1, "{itens:?}");
    assert_eq!(
        item(&itens, "limpo")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1})
    );
    assert_eq!(atras(&repo), "1", "premissa: o repositório está atrás");
    assert_eq!(head(&repo), antes, "o --json não avança");
    assert!(historico(&c).is_empty(), "o --json não grava histórico");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(t.texto.contains("avança 1 commit"), "{}", t.texto);
    assert_ne!(head(&repo), antes);
    assert_eq!(head(&repo), git(&repo, &["rev-parse", "origin/main"]));
    assert_eq!(ler(&repo.join("a.txt")), "dois\n");
    let linhas = historico(&c);
    assert_eq!(linhas.len(), 1, "{linhas:?}");
    assert_eq!(linhas[0]["version"], 5);
    assert_eq!(linhas[0]["action"], "sync");
    assert_eq!(linhas[0]["manager"], "repos");
    assert_eq!(linhas[0]["dir"], repo.to_str().unwrap());
    let depois = linhas[0]["installed"][0].as_str().unwrap();
    assert!(head(&repo).starts_with(depois), "{linhas:?}");
}

// --- caso 1: submódulo cujo remoto avançou ---

/// Os dois commits do submódulo: o que o clone tem e o que o remoto dele ganhou.
struct Submodulo {
    antes: String,
    depois: String,
}

/// `pai` tem o submódulo `libs/sub` (remoto local `sub.git`). Cada pasta de `destinos` ganha um clone
/// de `pai` com `--recurse-submodules`. Depois o remoto do submódulo ganha um commit novo (`a.txt` de
/// "um" para "dois") e o remoto do pai ganha um commit que muda o `a.txt` dele **e** move o ponteiro
/// do submódulo para esse commit novo: é o avanço que um `submodule update` aplicaria.
fn montar_submodulo(c: &Cenario, destinos: &[&Path]) -> Submodulo {
    let sub = semear(&c.raiz, "sub", &[]);
    let pai = semear(&c.raiz, "pai", &[]);
    let url = remoto(&c.raiz, "sub");
    git(
        &pai,
        &["submodule", "add", "-q", url.to_str().unwrap(), "libs/sub"],
    );
    git(&pai, &["commit", "-q", "-m", "submodulo"]);
    git(&pai, &["push", "-q", "origin", "HEAD:main"]);
    for destino in destinos {
        clonar(&c.raiz, "pai", destino, &["--recurse-submodules"]);
    }
    let antes = git(&destinos[0].join("libs/sub"), &["rev-parse", "HEAD"]);

    avancar(&sub, "a.txt", "dois\n");
    let depois = git(&remoto(&c.raiz, "sub"), &["rev-parse", "main"]);
    git(&pai.join("libs/sub"), &["fetch", "-q", "origin"]);
    git(&pai.join("libs/sub"), &["checkout", "-q", &depois]);
    avancar(&pai, "a.txt", "dois\n");

    assert_ne!(antes, depois, "premissa: o remoto do submódulo avançou");
    Submodulo { antes, depois }
}

/// A premissa comum: o `.git` do submódulo clonado é um arquivo, e ele está no commit antigo.
fn confere_submodulo_no_commit_antigo(pai: &Path, s: &Submodulo) {
    let sub = pai.join("libs/sub");
    let ponteiro = std::fs::symlink_metadata(sub.join(".git")).unwrap();
    assert!(
        ponteiro.is_file(),
        "o .git do submódulo deveria ser arquivo"
    );
    assert_eq!(git(&sub, &["rev-parse", "HEAD"]), s.antes);
    assert_eq!(ler(&sub.join("a.txt")), "um\n");
}

#[test]
fn submodulo_o_pai_avanca_e_o_submodulo_fica_no_commit_antigo() {
    let c = cenario("submodulo");
    let pai = c.ws.join("pai");
    let s = montar_submodulo(&c, &[&pai]);
    confere_submodulo_no_commit_antigo(&pai, &s);
    let antes = head(&pai);

    let itens = plano(&c);
    assert_eq!(itens.len(), 1, "o submódulo não é filho direto: {itens:?}");
    assert_eq!(
        item(&itens, "pai")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1}),
        "o pai está limpo e atrás, mesmo com um submódulo"
    );
    assert_eq!(atras(&pai), "1");
    assert!(
        !git_deu_certo(&pai.join("libs/sub"), &["cat-file", "-e", &s.depois]),
        "premissa: o fetch do plano não trouxe o commit novo para o submódulo"
    );

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert_ne!(head(&pai), antes, "o pai avançou");
    assert_eq!(head(&pai), git(&pai, &["rev-parse", "origin/main"]));
    assert_eq!(ler(&pai.join("a.txt")), "dois\n");
    let gitlink = git(&pai, &["ls-tree", "HEAD", "libs/sub"]);
    assert!(
        gitlink.contains(&s.depois),
        "o pai agora aponta para o commit novo do submódulo: {gitlink}"
    );
    let sub = pai.join("libs/sub");
    assert_eq!(
        git(&sub, &["rev-parse", "HEAD"]),
        s.antes,
        "o submódulo não pode sair do commit antigo"
    );
    assert_eq!(ler(&sub.join("a.txt")), "um\n");
    assert!(
        !git_deu_certo(&sub, &["cat-file", "-e", &s.depois]),
        "nenhum fetch foi feito dentro do submódulo"
    );
    assert_eq!(historico(&c).len(), 1);
}

/// Controle do caso 1: o cenário enxerga um submódulo que se move. Um `pull --ff-only` com
/// `submodule.recurse=true` (o `pull` recursa) leva o submódulo ao commit novo; se este teste não
/// movesse nada, o teste acima passaria por qualquer motivo.
#[test]
fn controle_pull_com_submodule_recurse_move_o_submodulo() {
    let c = cenario("submodulo-pull");
    let pai = c.raiz.join("avulso/pai");
    let s = montar_submodulo(&c, &[&pai]);
    confere_submodulo_no_commit_antigo(&pai, &s);

    git(
        &pai,
        &["-c", "submodule.recurse=true", "pull", "-q", "--ff-only"],
    );

    let sub = pai.join("libs/sub");
    assert_eq!(git(&sub, &["rev-parse", "HEAD"]), s.depois);
    assert_eq!(ler(&sub.join("a.txt")), "dois\n");
}

/// Caracterização (git do sistema; confira a versão no log do CI): o `merge --ff-only` não recursa
/// em submódulo nem com `submodule.recurse=true`. Se isso for verdade, o `-c submodule.recurse=false`
/// de `MERGE_ARGS` é cinto e suspensório (não é ele que segura o submódulo), e o teste do `sync`
/// acima passaria mesmo sem esse `-c`.
#[test]
fn caracterizacao_merge_ff_only_nao_move_o_submodulo_nem_com_recurse_true() {
    let c = cenario("submodulo-merge");
    let pai = c.raiz.join("avulso/pai");
    let s = montar_submodulo(&c, &[&pai]);
    confere_submodulo_no_commit_antigo(&pai, &s);

    git(&pai, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
    git(
        &pai,
        &[
            "-c",
            "submodule.recurse=true",
            "merge",
            "--ff-only",
            "--no-edit",
            "@{u}",
        ],
    );

    assert_eq!(head(&pai), git(&pai, &["rev-parse", "origin/main"]));
    assert_eq!(
        git(&pai.join("libs/sub"), &["rev-parse", "HEAD"]),
        s.antes,
        "o merge moveu o submódulo"
    );
}

// --- caso 2: `.git` que é arquivo ---

#[test]
fn git_como_arquivo_worktree_nao_e_descoberto_nem_avancado() {
    let c = cenario("worktree");
    let semente_normal = semear(&c.raiz, "normal", &[]);
    clonar(&c.raiz, "normal", &c.ws.join("normal"), &[]);
    // O worktree vive no workspace; o repositório principal dele fica fora, em `principal/`.
    let semente = semear(&c.raiz, "dono", &[]);
    let principal = c.raiz.join("principal");
    clonar(&c.raiz, "dono", &principal, &[]);
    let arvore = c.ws.join("arvore-ligada");
    git(
        &principal,
        &[
            "worktree",
            "add",
            "-q",
            "--track",
            "-b",
            "ramo",
            arvore.to_str().unwrap(),
            "origin/main",
        ],
    );
    avancar(&semente_normal, "a.txt", "dois\n");
    avancar(&semente, "a.txt", "dois\n");
    git(&principal, &["fetch", "-q", "origin"]);

    let ponteiro = std::fs::symlink_metadata(arvore.join(".git")).unwrap();
    assert!(ponteiro.is_file(), "premissa: o .git do worktree é arquivo");
    assert!(ler(&arvore.join(".git")).starts_with("gitdir:"));
    assert_eq!(
        atras(&arvore),
        "1",
        "premissa: o worktree está atrás do upstream"
    );
    let antes_arvore = head(&arvore);

    let itens = plano(&c);
    let nomes: Vec<&str> = itens.iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(nomes, ["normal"], "o worktree some do plano: {itens:?}");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(!t.texto.contains("arvore-ligada"), "{}", t.texto);
    assert_eq!(
        head(&c.ws.join("normal")),
        git(&c.ws.join("normal"), &["rev-parse", "origin/main"])
    );
    assert_eq!(head(&arvore), antes_arvore, "o worktree não avançou");
    assert_eq!(atras(&arvore), "1");
    assert_eq!(ler(&arvore.join("a.txt")), "um\n");
    assert_eq!(historico(&c).len(), 1, "só o repositório comum avançou");
}

// --- caso 3: filtro `filter.lfs.*` na config ---

/// Um repositório cujo remoto tem um `.gitattributes` mandando `*.bin` para o filtro `lfs`. O clone
/// recebe `filter.lfs.{clean,smudge,process}` que só tocam o `canario` (sem `git-lfs` instalado: o
/// que importa é a chave na config e o programa que ela manda rodar), e o remoto ganha um
/// `grande.bin`, que o checkout do avanço passaria pelo `smudge` (ou pelo `process`, que o Git
/// prefere). O filtro é uma linha de shell, sem arquivo executável (evita `ETXTBSY`).
fn montar_lfs(c: &Cenario, nome: &str, destino: &Path, canario: &Path) {
    let semente = semear(
        &c.raiz,
        nome,
        &[(
            ".gitattributes",
            "*.bin filter=lfs diff=lfs merge=lfs -text\n",
        )],
    );
    clonar(&c.raiz, nome, destino, &[]);
    let filtro = format!("touch {}; cat", aspas(canario.to_str().unwrap()));
    for chave in ["clean", "smudge", "process"] {
        git(
            destino,
            &["config", &format!("filter.lfs.{chave}"), &filtro],
        );
    }
    git(destino, &["config", "filter.lfs.required", "true"]);
    avancar(&semente, "grande.bin", "conteudo\n");
}

fn confere_config_com_filtro(repo: &Path) {
    let config = git(repo, &["config", "--local", "--list", "--name-only"]);
    for chave in [
        "filter.lfs.clean",
        "filter.lfs.smudge",
        "filter.lfs.process",
    ] {
        assert!(
            config.lines().any(|l| l == chave),
            "falta {chave}:\n{config}"
        );
    }
}

#[test]
fn filtro_lfs_na_config_pula_com_o_motivo_e_nao_executa_nada() {
    let c = cenario("lfs");
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_lfs(&c, "lfs", &lfs, &canario);
    let semente_controle = semear(&c.raiz, "controle", &[]);
    clonar(&c.raiz, "controle", &c.ws.join("controle"), &[]);
    avancar(&semente_controle, "a.txt", "dois\n");
    confere_config_com_filtro(&lfs);
    let antes = head(&lfs);

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "skip", "reason": {"why": "filter"}})
    );
    assert_eq!(
        item(&itens, "controle")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1})
    );
    assert_eq!(
        atras(&lfs),
        "1",
        "premissa: o repositório com filtro está atrás"
    );
    assert!(!canario.exists(), "o plano executou o filtro");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(t.texto.contains("a config tem filtro"), "{}", t.texto);
    assert!(!canario.exists(), "o filtro do repositório foi executado");
    assert_eq!(head(&lfs), antes, "o repositório com filtro não avançou");
    assert!(!lfs.join("grande.bin").exists());
    assert_eq!(atras(&lfs), "1");
    let linhas = historico(&c);
    assert_eq!(linhas.len(), 1, "só o controle avançou: {linhas:?}");
    assert_eq!(linhas[0]["dir"], c.ws.join("controle").to_str().unwrap());
}

/// Controle do caso 3: o mesmo cenário, com o `merge --ff-only` sem o gate do nodus (só o `git`),
/// executa o filtro. Prova que o canário do teste acima dispara onde o `sync` rodaria o `merge`.
/// O status do `merge` não importa (o `process` falso quebra o protocolo do Git): só o canário.
#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_lfs() {
    let c = cenario("lfs-sem-gate");
    let canario = c.raiz.join("canario-filtro");
    let repo = c.raiz.join("avulso/lfs");
    montar_lfs(&c, "lfs", &repo, &canario);
    confere_config_com_filtro(&repo);
    git(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(atras(&repo), "1");
    assert!(!canario.exists(), "premissa: o canário ainda não disparou");

    let _ = git_saida(&repo, &["merge", "--ff-only", "--no-edit", "@{u}"]);

    assert!(canario.exists(), "o merge sem o gate não executou o filtro");
}
