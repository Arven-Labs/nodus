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
//!
//! Só Linux: o `script -qec` é do util-linux.
#![cfg(target_os = "linux")]

use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Roda `git` com o ambiente limpo (`env_clear`): só o `PATH` real, um `HOME`/`XDG_CONFIG_HOME` de
/// mentira (uma pasta que existe, sem config) e as variáveis `GIT_*` abaixo. Assim nada do ambiente de
/// quem roda o teste (`GIT_DIR`, `GIT_CONFIG_COUNT`, `GIT_OBJECT_DIRECTORY`, `GIT_AUTHOR_*`...) chega
/// ao cenário. `protocol.file.allow=always` é só deste teste: o submódulo local (`file://`) exige, e o
/// `-c` passa para os `git` filhos.
fn git_saida(dir: &Path, args: &[&str]) -> std::process::Output {
    let casa_de_mentira = env!("CARGO_TARGET_TMPDIR");
    let mut comando = Command::new("git");
    comando
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", casa_de_mentira)
        .env("XDG_CONFIG_HOME", casa_de_mentira)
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

/// A versão do `git` que rodou o teste, para a mensagem de falha.
fn versao_do_git() -> String {
    let saida = Command::new("git").arg("--version").output().unwrap();
    String::from_utf8_lossy(&saida.stdout).trim().to_string()
}

/// A saída (sem o `\n` final) de um `git` que tem de dar certo. O panic traz a versão do `git`
/// (calculada só se falhar).
fn git(dir: &Path, args: &[&str]) -> String {
    let saida = git_saida(dir, args);
    assert!(
        saida.status.success(),
        "git {args:?} em {} ({}): {}",
        dir.display(),
        versao_do_git(),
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

/// Quanto o teste espera o `nodusctl` (sob o `script`) terminar antes de matá-lo e falhar.
const LIMITE_DO_TERMINAL: Duration = Duration::from_secs(60);

/// O que a thread que lê o stdout do `script` manda para o teste.
enum Leitura {
    Bloco(Vec<u8>),
    Fim,
    Erro(String),
}

/// Mata o `script` (e espera, para não deixar zumbi) e falha com a saída que já havia e dizendo se
/// o `[s/N]` já tinha aparecido e sido respondido. O `nodusctl` sai pelo SIGHUP do pty; um descendente
/// que ignore SIGHUP poderia ficar órfão (não medido).
fn abortar(filho: &mut Child, motivo: &str, bytes: &[u8], perguntou: bool) -> ! {
    let _ = filho.kill();
    let _ = filho.wait();
    let fase = if perguntou {
        "depois de responder ao [s/N]"
    } else {
        "antes de perguntar (o [s/N] não apareceu)"
    };
    panic!(
        "{motivo}, {fase}\nSaída até aqui:\n{}",
        String::from_utf8_lossy(bytes).replace("\r\n", "\n")
    );
}

/// `nodusctl repos sync <ws>` com um pseudo-terminal (`script -qec`): `stdin.is_terminal()` fica
/// verdadeiro. A resposta só é enviada depois de o `[s/N]` aparecer na saída. O stdout e o stderr do
/// `script` são lidos em threads: se o `script` não terminar em `LIMITE_DO_TERMINAL`, ou a leitura
/// der erro, o `script` é morto e o teste falha com a saída que havia (não trava o job). O `join` das
/// threads e o `wait` finais não têm prazo (baixo risco: só rodam depois do EOF do stdout).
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
    let mut stderr = filho.stderr.take().unwrap();
    let (envia, recebe) = mpsc::channel();
    let leitor = std::thread::spawn(move || {
        let mut bloco = [0u8; 1024];
        loop {
            let leitura = match saida.read(&mut bloco) {
                Ok(0) => Leitura::Fim,
                Ok(lidos) => Leitura::Bloco(bloco[..lidos].to_vec()),
                Err(e) => Leitura::Erro(e.to_string()),
            };
            let ultima = !matches!(leitura, Leitura::Bloco(_));
            if envia.send(leitura).is_err() || ultima {
                break;
            }
        }
    });
    let leitor_stderr = std::thread::spawn(move || {
        let mut texto = String::new();
        stderr.read_to_string(&mut texto).map(|_| texto)
    });

    let prazo = Instant::now() + LIMITE_DO_TERMINAL;
    let mut bytes = Vec::new();
    let mut perguntou = false;
    loop {
        // Pela documentação do `recv_timeout`, com prazo 0 ele ainda entrega o que já está na fila:
        // sem esta checagem, um programa que escreve mais rápido do que o teste consome não estouraria
        // o prazo (achado da revisão adversarial da Sessão 64, lido no código, não medido). Esta
        // checagem NÃO foi provada por teste: duas tentativas penduraram o CI (ver o ADR 0034).
        if Instant::now() >= prazo {
            abortar(
                &mut filho,
                &format!("o script não terminou em {LIMITE_DO_TERMINAL:?}"),
                &bytes,
                perguntou,
            );
        }
        match recebe.recv_timeout(prazo.saturating_duration_since(Instant::now())) {
            Ok(Leitura::Bloco(bloco)) => bytes.extend_from_slice(&bloco),
            Ok(Leitura::Fim) => break,
            Ok(Leitura::Erro(e)) => abortar(
                &mut filho,
                &format!("erro lendo a saída do script: {e}"),
                &bytes,
                perguntou,
            ),
            Err(RecvTimeoutError::Timeout) => abortar(
                &mut filho,
                &format!("o script não terminou em {LIMITE_DO_TERMINAL:?}"),
                &bytes,
                perguntou,
            ),
            Err(RecvTimeoutError::Disconnected) => abortar(
                &mut filho,
                "a thread de leitura morreu sem avisar",
                &bytes,
                perguntou,
            ),
        }
        if !perguntou && String::from_utf8_lossy(&bytes).contains("[s/N]") {
            if let Err(e) = entrada
                .write_all(resposta.as_bytes())
                .and_then(|()| entrada.flush())
            {
                abortar(
                    &mut filho,
                    &format!("não consegui responder: {e}"),
                    &bytes,
                    false,
                );
            }
            perguntou = true;
        }
    }
    drop(entrada);
    let status = filho.wait().unwrap();
    leitor.join().unwrap();
    let erro = leitor_stderr
        .join()
        .unwrap()
        .unwrap_or_else(|e| panic!("erro lendo o stderr do script: {e}"));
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

/// Investigação (P-20, ADR 0034): depois que o `sync` avança um pai com submódulo, o gitlink aponta
/// o commit novo e o submódulo fica no antigo, então para o `status` o pai está modificado. No
/// **próximo** plano, com o pai atrás de novo, `is_clean` vê isso e o pai é pulado como
/// `dirty_tree`: o `sync` não avança mais esse pai até alguém rodar `git submodule update`. Este
/// teste afirma a premissa (a única sujeira é ` M libs/sub`) e fixa o comportamento atual; se o
/// plano passar a dizer `advance`, a premissa do P-20 caiu (ou o `status` mudou).
#[test]
fn submodulo_depois_do_avanco_o_pai_fica_dirty_tree_no_proximo_plano() {
    let c = cenario("submodulo-dirty");
    let pai = c.ws.join("pai");
    let s = montar_submodulo(&c, &[&pai]);

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    let avancou_para = head(&pai);
    assert!(
        git(&pai, &["ls-tree", "HEAD", "libs/sub"]).contains(&s.depois),
        "premissa: o pai agora aponta para o commit novo do submódulo"
    );
    assert_eq!(
        git(&pai.join("libs/sub"), &["rev-parse", "HEAD"]),
        s.antes,
        "premissa: o submódulo ficou no commit antigo"
    );
    // `git()` tira o espaço do começo, e o ` M` precisa dele: lê o `status` cru.
    let status = git_saida(&pai, &["status", "--porcelain", "--untracked-files=normal"]);
    assert!(status.status.success());
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        " M libs/sub\n",
        "premissa: a única sujeira do pai é o submódulo fora do gitlink"
    );

    // O remoto do pai ganha mais um commit: sem isso o plano diz `up_to_date` e nem olha `is_clean`.
    avancar(&c.raiz.join("pai-semente"), "a.txt", "tres\n");

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "pai")["decision"],
        serde_json::json!({"kind": "skip", "reason": {"why": "dirty_tree"}}),
        "o pai com o submódulo atrás do gitlink é pulado como dirty_tree: {itens:?}"
    );
    assert_eq!(atras(&pai), "1", "premissa: o pai está atrás de novo");
    assert_eq!(head(&pai), avancou_para, "o plano não mexe no pai");
}

/// Controle do caso 1: o cenário enxerga um submódulo que se move. Um `pull --ff-only` com
/// `submodule.recurse=true` (o `pull` recursa) leva o submódulo ao commit novo; se este teste não
/// movesse nada, o teste acima passaria por qualquer motivo. Também caracteriza o `git` (2.56.1
/// medido): se quebrar, o cenário deixou de enxergar um submódulo movido e os testes de submódulo
/// deixam de provar algo (é mudança do git, não do nodus); a mensagem traz a versão.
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
    let versao = versao_do_git();
    assert_eq!(
        git(&sub, &["rev-parse", "HEAD"]),
        s.depois,
        "o pull recursivo não moveu o submódulo ({versao})"
    );
    assert_eq!(ler(&sub.join("a.txt")), "dois\n", "{versao}");
}

/// `fetch` do pai (sem recursão) e `merge --ff-only` com `submodule.recurse=true`; confere que o pai
/// foi até o upstream e que o submódulo continua em `s.antes`. A mensagem de falha traz a versão do
/// `git`. Estes dois testes caracterizam o `git`, mas a falha é do nodus: se o submódulo se mover, o
/// `-c submodule.recurse=false` de `MERGE_ARGS` passa a ser a ÚNICA proteção do sync contra o
/// submódulo.
fn merge_com_recurse_nao_move_o_submodulo(pai: &Path, s: &Submodulo) {
    git(pai, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
    assert_ne!(
        head(pai),
        git(pai, &["rev-parse", "origin/main"]),
        "premissa: o pai está atrás do upstream (o merge não pode ser no-op) ({})",
        versao_do_git()
    );
    git(
        pai,
        &[
            "-c",
            "submodule.recurse=true",
            "merge",
            "--ff-only",
            "--no-edit",
            "@{u}",
        ],
    );
    let versao = versao_do_git();
    assert_eq!(
        head(pai),
        git(pai, &["rev-parse", "origin/main"]),
        "o pai não avançou ({versao})"
    );
    assert_eq!(
        git(&pai.join("libs/sub"), &["rev-parse", "HEAD"]),
        s.antes,
        "o merge moveu o submódulo ({versao}; medido no 2.56.1): se quebrar, o `-c submodule.recurse=false` de `MERGE_ARGS` passa a ser a ÚNICA proteção do sync contra o submódulo: NÃO remova esse `-c`; revise o ADR 0034"
    );
}

/// Caracterização do `git`. Vale para o git medido (2.56.1): o `merge --ff-only` não recursa em
/// submódulo nem com `submodule.recurse=true` (aqui o objeto novo do submódulo **não** está no clone:
/// é o caso que o `sync` produz, porque o fetch dele usa `--no-recurse-submodules`). Se quebrar numa
/// versão nova do git, o `-c submodule.recurse=false` de `MERGE_ARGS` passa a ser a ÚNICA proteção do
/// sync contra o submódulo: NÃO remova esse `-c`; revise o ADR 0034. A mensagem traz a versão.
#[test]
fn caracterizacao_merge_ff_only_nao_move_o_submodulo_nem_com_recurse_true() {
    let c = cenario("submodulo-merge");
    let pai = c.raiz.join("avulso/pai");
    let s = montar_submodulo(&c, &[&pai]);
    confere_submodulo_no_commit_antigo(&pai, &s);
    assert!(
        !git_deu_certo(&pai.join("libs/sub"), &["cat-file", "-e", &s.depois]),
        "premissa: o objeto novo não está no submódulo"
    );

    merge_com_recurse_nao_move_o_submodulo(&pai, &s);
}

/// Variante da caracterização acima, com o objeto novo do submódulo **já presente** no clone
/// (`fetch` dentro do submódulo antes do merge): só assim "o merge não move o submódulo" deixa de
/// valer apenas para o objeto ausente. Mesma validade (git 2.56.1) e mesma consequência: se quebrar,
/// o `-c submodule.recurse=false` de `MERGE_ARGS` passa a ser a ÚNICA proteção do sync contra o
/// submódulo: NÃO remova esse `-c`; revise o ADR 0034.
#[test]
fn caracterizacao_merge_ff_only_nao_move_o_submodulo_com_o_objeto_novo_ja_presente() {
    let c = cenario("submodulo-merge-objeto");
    let pai = c.raiz.join("avulso/pai");
    let s = montar_submodulo(&c, &[&pai]);
    confere_submodulo_no_commit_antigo(&pai, &s);
    let sub = pai.join("libs/sub");
    git(&sub, &["fetch", "-q", "origin"]);
    assert!(
        git_deu_certo(&sub, &["cat-file", "-e", &s.depois]),
        "premissa: o objeto novo já está no submódulo"
    );
    assert_eq!(
        git(&sub, &["rev-parse", "HEAD"]),
        s.antes,
        "premissa: o fetch não moveu o HEAD do submódulo"
    );

    merge_com_recurse_nao_move_o_submodulo(&pai, &s);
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
const CHAVES_DO_FILTRO: [&str; 3] = ["clean", "smudge", "process"];

fn montar_lfs(c: &Cenario, nome: &str, destino: &Path, canario: &Path, chaves: &[&str]) {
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
    for chave in chaves {
        git(
            destino,
            &["config", &format!("filter.lfs.{chave}"), &filtro],
        );
    }
    git(destino, &["config", "filter.lfs.required", "true"]);
    avancar(&semente, "grande.bin", "conteudo\n");
}

/// A config local tem exatamente as chaves `filter.lfs.<chave>` pedidas entre as três de comando
/// (as que o gate procura): as outras não podem estar lá, senão o teste de "só uma chave" passaria
/// por causa da chave que sobrou.
fn confere_config_com_filtro(repo: &Path, chaves: &[&str]) {
    let config = git(repo, &["config", "--local", "--list", "--name-only"]);
    for chave in CHAVES_DO_FILTRO {
        let nome = format!("filter.lfs.{chave}");
        let existe = config.lines().any(|l| l == nome);
        assert_eq!(
            existe,
            chaves.contains(&chave),
            "{nome}: esperado {} na config:\n{config}",
            chaves.contains(&chave)
        );
    }
}

#[test]
fn filtro_lfs_na_config_pula_com_o_motivo_e_nao_executa_nada() {
    let c = cenario("lfs");
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_lfs(&c, "lfs", &lfs, &canario, &CHAVES_DO_FILTRO);
    let semente_controle = semear(&c.raiz, "controle", &[]);
    clonar(&c.raiz, "controle", &c.ws.join("controle"), &[]);
    avancar(&semente_controle, "a.txt", "dois\n");
    confere_config_com_filtro(&lfs, &CHAVES_DO_FILTRO);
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
    montar_lfs(&c, "lfs", &repo, &canario, &CHAVES_DO_FILTRO);
    confere_config_com_filtro(&repo, &CHAVES_DO_FILTRO);
    git(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(atras(&repo), "1");
    assert!(!canario.exists(), "premissa: o canário ainda não disparou");

    let _ = git_saida(&repo, &["merge", "--ff-only", "--no-edit", "@{u}"]);

    assert!(
        canario.exists(),
        "o merge sem o gate não executou o filtro ({})",
        versao_do_git()
    );
}

// --- caso 3b: a config tem só UMA das chaves de comando do filtro (P-20, mutação M2, Sessão 64) ---
//
// O gate (`has_filter_command`, `sync.rs`) procura `clean`, `smudge` e `process`. Com as três na
// config (casos acima), reconhecer só `clean` já bastava para o teste passar: a mutação "só `clean`"
// sobrevivia aqui e só um unitário a pegava. Estes casos deixam UMA chave por vez, de modo que cada
// uma precisa ser reconhecida por si.

/// O `sync` pula o repositório que só tem `filter.lfs.<chave>` e não executa o filtro; o controle
/// (um repositório comum que avança) mantém a pergunta `[s/N]` e o histórico de pé.
fn pula_com_filtro_so_em(chave: &str) {
    let c = cenario(&format!("lfs-so-{chave}"));
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_lfs(&c, "lfs", &lfs, &canario, &[chave]);
    let semente_controle = semear(&c.raiz, "controle", &[]);
    clonar(&c.raiz, "controle", &c.ws.join("controle"), &[]);
    avancar(&semente_controle, "a.txt", "dois\n");
    confere_config_com_filtro(&lfs, &[chave]);
    let antes = head(&lfs);

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "skip", "reason": {"why": "filter"}}),
        "só filter.lfs.{chave} na config"
    );
    assert_eq!(
        item(&itens, "controle")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1})
    );
    assert_eq!(atras(&lfs), "1", "premissa: o repositório está atrás");
    assert!(!canario.exists(), "o plano executou o filtro");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(!canario.exists(), "o filtro do repositório foi executado");
    assert_eq!(head(&lfs), antes, "o repositório com filtro não avançou");
    assert!(!lfs.join("grande.bin").exists());
    let linhas = historico(&c);
    assert_eq!(linhas.len(), 1, "só o controle avançou: {linhas:?}");
}

/// Controle de `pula_com_filtro_so_em`: com só essa chave, o `merge --ff-only` sem o gate executa o
/// filtro. Sem isto, um canário que nunca dispara com a chave sozinha faria o teste passar à toa.
fn merge_sem_o_gate_executa_o_filtro_so_em(chave: &str) {
    let c = cenario(&format!("lfs-sem-gate-so-{chave}"));
    let canario = c.raiz.join("canario-filtro");
    let repo = c.raiz.join("avulso/lfs");
    montar_lfs(&c, "lfs", &repo, &canario, &[chave]);
    confere_config_com_filtro(&repo, &[chave]);
    git(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(atras(&repo), "1");
    assert!(!canario.exists(), "premissa: o canário ainda não disparou");

    let _ = git_saida(&repo, &["merge", "--ff-only", "--no-edit", "@{u}"]);

    assert!(
        canario.exists(),
        "o merge sem o gate não executou o filtro só com {chave} ({})",
        versao_do_git()
    );
}

#[test]
fn filtro_so_com_smudge_pula_com_o_motivo_e_nao_executa_nada() {
    pula_com_filtro_so_em("smudge");
}

#[test]
fn filtro_so_com_process_pula_com_o_motivo_e_nao_executa_nada() {
    pula_com_filtro_so_em("process");
}

#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_so_com_smudge() {
    merge_sem_o_gate_executa_o_filtro_so_em("smudge");
}

#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_so_com_process() {
    merge_sem_o_gate_executa_o_filtro_so_em("process");
}

// --- caso 3c: o filtro entra pela config ESCRITA À MÃO, não por `git config` (P-20, Sessão 66) ---
//
// O gate lê `git config --list --includes --name-only`. Até aqui todas as chaves entravam por
// `git config`, que já normaliza o nome. Estes casos escrevem o `.git/config` direto, do jeito que um
// repositório de outra pessoa o traria: com `[include]`, com `[includeIf "gitdir:…"]` e com seção e
// variável em maiúsculas. Quem prova o gate contra um `include` é só o `medir.sh` (spike em bash do
// ADR 0034); o cargo não tinha nenhum caso.

/// Como o `filter.lfs.smudge` chega à config do repositório.
#[derive(Clone, Copy, Debug)]
enum ComoEntra {
    /// `[include] path = <arquivo>`, e o arquivo tem o filtro.
    Include,
    /// `[includeIf "gitdir:<repo>/"] path = <arquivo>`, e o arquivo tem o filtro.
    IncludeIf,
    /// `[FILTER "lfs"] SMUDGE = …` direto no `.git/config`.
    EmMaiusculas,
}

/// Como `montar_lfs`, mas só com `filter.lfs.smudge`, e escrito à mão no `.git/config` (o valor entre
/// aspas, porque `;` começa comentário numa config). O remoto ganha um `grande.bin`.
fn montar_filtro_na_mao(c: &Cenario, nome: &str, destino: &Path, canario: &Path, como: ComoEntra) {
    let semente = semear(
        &c.raiz,
        nome,
        &[(
            ".gitattributes",
            "*.bin filter=lfs diff=lfs merge=lfs -text\n",
        )],
    );
    clonar(&c.raiz, nome, destino, &[]);
    let filtro = format!("\"touch {}; cat\"", aspas(canario.to_str().unwrap()));
    let incluido = c.raiz.join(format!("{nome}-incluido.cfg"));
    let acrescimo = match como {
        ComoEntra::Include | ComoEntra::IncludeIf => {
            std::fs::write(
                &incluido,
                format!("[filter \"lfs\"]\n\tsmudge = {filtro}\n"),
            )
            .unwrap();
            let caminho = incluido.to_str().unwrap();
            if matches!(como, ComoEntra::Include) {
                format!("[include]\n\tpath = {caminho}\n")
            } else {
                format!(
                    "[includeIf \"gitdir:{}/\"]\n\tpath = {caminho}\n",
                    destino.to_str().unwrap()
                )
            }
        }
        ComoEntra::EmMaiusculas => format!("[FILTER \"lfs\"]\n\tSMUDGE = {filtro}\n"),
    };
    let config = destino.join(".git/config");
    let atual = ler(&config);
    std::fs::write(&config, format!("{atual}{acrescimo}")).unwrap();
    avancar(&semente, "grande.bin", "conteudo\n");
}

/// Premissa: o Git de verdade, lendo a config como o gate a lê, enxerga `filter.lfs.smudge` (a
/// comparação ignora maiúsculas, para a premissa não decidir por conta própria como o Git escreve o
/// nome). Sem isto, o caso passaria porque o `include` nem foi lido.
fn confere_que_o_git_enxerga_o_filtro(repo: &Path, como: ComoEntra) {
    let nomes = git(repo, &["config", "--list", "--includes", "--name-only"]);
    let filtros: Vec<&str> = nomes
        .lines()
        .filter(|l| l.to_ascii_lowercase().starts_with("filter."))
        .collect();
    assert!(
        filtros
            .iter()
            .any(|l| l.eq_ignore_ascii_case("filter.lfs.smudge")),
        "{como:?}: o Git não enxergou filter.lfs.smudge: {filtros:?}\n{nomes}"
    );
}

/// O `sync` pula o repositório cujo filtro entra por `como` e não executa o filtro; o repositório
/// comum (controle) avança.
fn pula_com_filtro_que_entra_por(como: ComoEntra, nome: &str) {
    let c = cenario(nome);
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_filtro_na_mao(&c, "lfs", &lfs, &canario, como);
    let semente_controle = semear(&c.raiz, "controle", &[]);
    clonar(&c.raiz, "controle", &c.ws.join("controle"), &[]);
    avancar(&semente_controle, "a.txt", "dois\n");
    confere_que_o_git_enxerga_o_filtro(&lfs, como);
    let antes = head(&lfs);

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "skip", "reason": {"why": "filter"}}),
        "{como:?}"
    );
    assert_eq!(
        item(&itens, "controle")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1})
    );
    assert_eq!(atras(&lfs), "1", "premissa: o repositório está atrás");
    assert!(!canario.exists(), "{como:?}: o plano executou o filtro");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(
        !canario.exists(),
        "{como:?}: o filtro do repositório foi executado"
    );
    assert_eq!(head(&lfs), antes, "o repositório com filtro não avançou");
    assert!(!lfs.join("grande.bin").exists());
    let linhas = historico(&c);
    assert_eq!(linhas.len(), 1, "só o controle avançou: {linhas:?}");
}

/// Controle: o mesmo repositório, com o `merge --ff-only` sem o gate, executa o filtro. Prova que o
/// canário dispara com a config entrando por `como`.
fn merge_sem_o_gate_executa_o_filtro_que_entra_por(como: ComoEntra, nome: &str) {
    let c = cenario(nome);
    let canario = c.raiz.join("canario-filtro");
    let repo = c.raiz.join("avulso/lfs");
    montar_filtro_na_mao(&c, "lfs", &repo, &canario, como);
    confere_que_o_git_enxerga_o_filtro(&repo, como);
    git(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(atras(&repo), "1");
    assert!(!canario.exists(), "premissa: o canário ainda não disparou");

    let _ = git_saida(&repo, &["merge", "--ff-only", "--no-edit", "@{u}"]);

    assert!(
        canario.exists(),
        "{como:?}: o merge sem o gate não executou o filtro ({})",
        versao_do_git()
    );
}

#[test]
fn filtro_por_include_pula_com_o_motivo_e_nao_executa_nada() {
    pula_com_filtro_que_entra_por(ComoEntra::Include, "lfs-include");
}

#[test]
fn filtro_por_include_if_pula_com_o_motivo_e_nao_executa_nada() {
    pula_com_filtro_que_entra_por(ComoEntra::IncludeIf, "lfs-include-if");
}

#[test]
fn filtro_escrito_em_maiusculas_pula_com_o_motivo_e_nao_executa_nada() {
    pula_com_filtro_que_entra_por(ComoEntra::EmMaiusculas, "lfs-maiusculas");
}

#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_por_include() {
    merge_sem_o_gate_executa_o_filtro_que_entra_por(ComoEntra::Include, "lfs-sem-gate-include");
}

#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_por_include_if() {
    merge_sem_o_gate_executa_o_filtro_que_entra_por(
        ComoEntra::IncludeIf,
        "lfs-sem-gate-include-if",
    );
}

#[test]
fn controle_sem_o_gate_o_merge_executaria_o_filtro_em_maiusculas() {
    merge_sem_o_gate_executa_o_filtro_que_entra_por(
        ComoEntra::EmMaiusculas,
        "lfs-sem-gate-maiusculas",
    );
}

// --- caso 3d: `required` sozinho e filtro só na config GLOBAL (P-20, Sessão 69) ---
//
// O gate só conta `clean`, `smudge` e `process` (`sync.rs`, `has_filter_command`); o unitário
// `filtro_sem_comando_nao_recusa` diz que `required` "não executa nada", sem medir o `git`. E o
// nodus roda todo `git` com `GIT_CONFIG_GLOBAL=/dev/null` (ADR 0009), então o gate e o `merge` não
// enxergam o `~/.gitconfig`: é isso que os dois testes abaixo medem contra o git de verdade.

/// Investigação, medida no CI (git 2.56.1): com SÓ `filter.lfs.required=true` na config (nenhuma
/// chave de comando) e um `grande.bin` novo no remoto, o gate libera o repositório e o
/// `merge --ff-only` avança por inteiro (a hipótese do revisor, de que o `merge` abortaria e deixaria
/// o repositório pela metade, era falsa). O que acontece é depois: o `git status` passa a morrer
/// (`clean filter 'lfs' failed`) e o próximo plano deixa o repositório de fora como `unreadable`.
/// A mensagem traz o estado observado (HEAD, `grande.bin`, `status`, terminal).
#[test]
fn required_sozinho_avanca_e_depois_o_status_morre_e_o_plano_seguinte_nao_le_o_estado() {
    let c = cenario("lfs-so-required");
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_lfs(&c, "lfs", &lfs, &canario, &[]);
    confere_config_com_filtro(&lfs, &[]);
    assert_eq!(
        git(&lfs, &["config", "--local", "filter.lfs.required"]),
        "true",
        "premissa: o `required` está na config"
    );
    let antes = head(&lfs);

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1}),
        "o gate não conta `required`: {itens:?}"
    );
    assert_eq!(atras(&lfs), "1", "premissa: o repositório está atrás");

    let t = sync_no_terminal(&c, "s\n");
    // O `status` pode morrer aqui (é o que se quer ver): lê sem exigir sucesso.
    let status = git_saida(&lfs, &["status", "--porcelain"]);
    let observado = format!(
        "código {:?}; HEAD {antes} -> {}; grande.bin existe: {}; status (saída {:?}):\n{}{}\nterminal:\n{}\n({})",
        t.codigo,
        head(&lfs),
        lfs.join("grande.bin").exists(),
        status.status.code(),
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr),
        t.texto,
        versao_do_git()
    );
    assert_eq!(
        head(&lfs),
        git(&lfs, &["rev-parse", "origin/main"]),
        "o merge não avançou o repositório: {observado}"
    );
    confere_que_avancou(&t, 1);
    assert_eq!(ler(&lfs.join("grande.bin")), "conteudo\n", "{observado}");
    assert!(!canario.exists(), "nenhum filtro rodou: {observado}");
    assert_eq!(historico(&c).len(), 1, "{observado}");

    // O achado (git 2.56.1): o `merge` avançou, mas agora o `status` morre, porque o arquivo com
    // `filter=lfs` precisa do filtro `clean` e o `required` proíbe ignorá-lo.
    assert_eq!(status.status.code(), Some(128), "{observado}");
    assert!(
        String::from_utf8_lossy(&status.stderr).contains("clean filter 'lfs' failed"),
        "o `status` morreu por outro motivo: {observado}"
    );

    // Consequência para o próximo sync: o `is_clean` não consegue ler o estado e o repositório
    // sai do plano como `unreadable` (falha fechada), até alguém tirar o `required`. O remoto
    // avança de novo para o plano chegar ao `is_clean` (sem isso diria `up_to_date`).
    avancar(&c.raiz.join("lfs-semente"), "a.txt", "dois\n");
    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"]["reason"]["why"],
        "unreadable",
        "o próximo plano não leu o estado: {itens:?}"
    );
    assert_eq!(head(&lfs), git(&lfs, &["rev-parse", "origin/main~1"]));
}

/// O `~/.gitconfig` do dono (o que `git lfs install` escreve) com um `filter.lfs.smudge` que toca o
/// `canario`. O `HOME` do `nodusctl` é `<raiz>/home`, então é este arquivo que ele leria sem o
/// isolamento do ADR 0009.
fn escrever_global_com_filtro(c: &Cenario, canario: &Path) -> PathBuf {
    let global = c.raiz.join("home/.gitconfig");
    let filtro = format!("\"touch {}; cat\"", aspas(canario.to_str().unwrap()));
    std::fs::write(&global, format!("[filter \"lfs\"]\n\tsmudge = {filtro}\n")).unwrap();
    global
}

/// Um repositório sem nenhum filtro local, cujo remoto manda `*.bin` para o filtro `lfs` e ganha um
/// `grande.bin`; o filtro só existe na config global (`escrever_global_com_filtro`).
fn montar_repo_sem_filtro_local(c: &Cenario, destino: &Path) {
    let semente = semear(
        &c.raiz,
        "lfs",
        &[(
            ".gitattributes",
            "*.bin filter=lfs diff=lfs merge=lfs -text\n",
        )],
    );
    clonar(&c.raiz, "lfs", destino, &[]);
    avancar(&semente, "grande.bin", "conteudo\n");
}

/// Caracterização: o filtro só na config global NÃO é visto pelo gate nem aplicado pelo `merge` do
/// `sync` (os dois rodam com `GIT_CONFIG_GLOBAL=/dev/null`): o repositório avança, o filtro não roda
/// e o `grande.bin` entra como o blob do remoto. Se alguém tirar o isolamento da config global, o
/// gate passa a ver o filtro e o plano vira `skip filter`.
#[test]
fn filtro_so_na_config_global_nao_e_visto_nem_executado_pelo_sync() {
    let c = cenario("lfs-global");
    let canario = c.raiz.join("canario-filtro");
    let lfs = c.ws.join("lfs");
    montar_repo_sem_filtro_local(&c, &lfs);
    escrever_global_com_filtro(&c, &canario);
    confere_config_com_filtro(&lfs, &[]);
    assert_eq!(atras(&lfs), "0", "premissa: o fetch ainda não aconteceu");

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "advance", "behind": 1}),
        "o gate não lê a config global: {itens:?}"
    );
    assert!(!canario.exists(), "o plano executou o filtro global");

    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert!(
        !canario.exists(),
        "o merge do sync executou o filtro global"
    );
    assert_eq!(
        head(&lfs),
        git(&lfs, &["rev-parse", "origin/main"]),
        "o repositório avançou"
    );
    assert_eq!(ler(&lfs.join("grande.bin")), "conteudo\n");
}

/// Controle do teste acima: o mesmo repositório, com o `merge --ff-only` rodado com
/// `GIT_CONFIG_GLOBAL` apontando para o arquivo (sem o isolamento do nodus), executa o filtro. Sem
/// isto, um canário que nunca dispara pela config global faria o teste acima passar à toa.
#[test]
fn controle_o_merge_com_a_config_global_executaria_o_filtro() {
    let c = cenario("lfs-global-controle");
    let canario = c.raiz.join("canario-filtro");
    let repo = c.raiz.join("avulso/lfs");
    montar_repo_sem_filtro_local(&c, &repo);
    let global = escrever_global_com_filtro(&c, &canario);
    git(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(atras(&repo), "1");
    assert!(!canario.exists(), "premissa: o canário ainda não disparou");

    let _ = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", env!("CARGO_TARGET_TMPDIR"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
        .arg(&repo)
        .args(["merge", "--ff-only", "--no-edit", "@{u}"])
        .output()
        .unwrap();

    assert!(
        canario.exists(),
        "o merge com a config global não executou o filtro ({})",
        versao_do_git()
    );
}

/// Roda `git` como o dono: `HOME` e `XDG_CONFIG_HOME` do cenário, sem `GIT_CONFIG_GLOBAL` (lê o
/// `~/.gitconfig` que o `git lfs install` escreveu) e sem o isolamento do nodus.
fn como_o_dono(c: &Cenario, dir: Option<&Path>, args: &[&str]) -> std::process::Output {
    let mut comando = Command::new("git");
    comando
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", c.raiz.join("home"))
        .env("XDG_CONFIG_HOME", c.raiz.join("config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"]);
    if let Some(dir) = dir {
        comando.arg("-C").arg(dir);
    }
    comando.args(args).output().unwrap()
}

fn texto_da_saida(saida: &std::process::Output) -> String {
    format!(
        "código {:?}\nstdout: {}\nstderr: {}",
        saida.status.code(),
        String::from_utf8_lossy(&saida.stdout),
        String::from_utf8_lossy(&saida.stderr)
    )
}

/// Caracterização com o `git-lfs` de verdade (P-20, Sessão 71, medido no CI com Git 2.56.1 e
/// git-lfs 3.8.1): o LFS instalado só no `~/.gitconfig` (`git lfs install`, que escreve `clean`,
/// `smudge`, `process` e `required = true`) fica fora do `sync` (ADR 0009). O repositório avança, o
/// `grande.bin` entra como o ponteiro (texto de 3 linhas) e o `git status` do dono, com o LFS global
/// ativo, continua limpo: o usuário não é avisado. O ponteiro é commitado à mão (o objeto não existe
/// em servidor nenhum), então `git lfs pull` não foi medido.
#[test]
fn git_lfs_real_so_no_gitconfig_global_entrega_o_ponteiro_e_o_status_do_dono_fica_limpo() {
    let c = cenario("lfs-real-global");
    let versao_lfs = como_o_dono(&c, None, &["lfs", "version"]);
    assert!(
        versao_lfs.status.success(),
        "premissa: o runner precisa ter git-lfs ({}): {}",
        versao_do_git(),
        texto_da_saida(&versao_lfs)
    );
    let repo = c.ws.join("lfs");
    montar_repo_sem_filtro_local(&c, &repo);
    let instalar = como_o_dono(&c, None, &["lfs", "install"]);
    let global = ler(&c.raiz.join("home/.gitconfig"));
    assert!(
        instalar.status.success()
            && ["clean = ", "smudge = ", "process = ", "required = true"]
                .iter()
                .all(|chave| global.contains(chave)),
        "premissa: o `git lfs install` escreve o filtro no global: {}\n{global}",
        texto_da_saida(&instalar)
    );
    // O ponteiro que o `git lfs` escreveria no lugar de um arquivo grande (objeto inexistente).
    let ponteiro = "version https://git-lfs.github.com/spec/v1\n\
                    oid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\n\
                    size 12\n";
    let semente = c.raiz.join("lfs-semente");
    avancar(&semente, "grande.bin", ponteiro);

    let itens = plano(&c);
    assert_eq!(
        item(&itens, "lfs")["decision"],
        serde_json::json!({"kind": "advance", "behind": 2}),
        "o gate não vê o filtro do global: {itens:?}"
    );
    let t = sync_no_terminal(&c, "s\n");
    confere_que_avancou(&t, 1);
    assert_eq!(
        head(&repo),
        git(&repo, &["rev-parse", "origin/main"]),
        "o repositório avançou"
    );
    assert_eq!(
        ler(&repo.join("grande.bin")),
        ponteiro,
        "o arquivo LFS entra como o ponteiro, não como conteúdo"
    );

    // O dono, com o LFS global ativo, não vê nada de errado: o `clean` devolve o próprio ponteiro.
    for args in [["status", "--porcelain"], ["diff", "--stat"]] {
        let saida = como_o_dono(&c, Some(&repo), &args);
        assert!(
            saida.status.success() && saida.stdout.is_empty() && saida.stderr.is_empty(),
            "git {args:?} do dono ({}): {}",
            versao_do_git(),
            texto_da_saida(&saida)
        );
    }
    assert_eq!(historico(&c).len(), 1);
}
