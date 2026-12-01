//! `nodusctl repos --fetch` não deixa o `credential.helper` do repositório rodar (ADR 0009, P-09).
//!
//! O vetor: o `.git/config` de um repositório hostil traz `credential.helper = !comando`. O Git só
//! chama o helper quando o remoto responde `401`, por isso o teste sobe um servidor HTTP mínimo em
//! `127.0.0.1` (porta efêmera) que responde `401 WWW-Authenticate: Basic` a tudo. O helper é um
//! `touch` de um arquivo-marca: se a marca existe, o helper rodou.
//!
//! Dois testes:
//! - o **controle** roda o `git fetch` sem a proteção e exige a marca (e que o servidor foi
//!   chamado). Sem ele, "a marca não apareceu" não prova nada: o servidor mal montado passaria igual;
//! - o **teste** roda o `nodusctl repos --fetch` no mesmo cenário e exige que o servidor foi chamado
//!   (o `fetch` aconteceu) e que a marca **não** existe.
//!
//! Só Linux. `HOME`, `XDG_*` e a config global são de mentira; nada do ambiente de quem roda chega ao
//! cenário. Todo processo filho tem prazo (`PRAZO`), e o servidor para sozinho no fim do teste.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Prazo de cada processo filho (`git`, `nodusctl`). Um `fetch` contra um servidor local que responde
/// na hora leva milissegundos; passar disso é travamento.
const PRAZO: Duration = Duration::from_secs(30);

/// O servidor que pede credencial a qualquer requisição e conta quantas recebeu.
struct Servidor {
    porta: u16,
    pedidos: Arc<AtomicUsize>,
    parar: Arc<AtomicBool>,
    fio: Option<JoinHandle<()>>,
}

impl Servidor {
    fn novo() -> Servidor {
        let ouvinte = TcpListener::bind("127.0.0.1:0").unwrap();
        ouvinte.set_nonblocking(true).unwrap();
        let porta = ouvinte.local_addr().unwrap().port();
        let pedidos = Arc::new(AtomicUsize::new(0));
        let parar = Arc::new(AtomicBool::new(false));
        let (p, s) = (Arc::clone(&pedidos), Arc::clone(&parar));
        let fio = std::thread::spawn(move || {
            let limite = Instant::now() + Duration::from_secs(120);
            while !s.load(Ordering::SeqCst) && Instant::now() < limite {
                match ouvinte.accept() {
                    Ok((mut conexao, _)) => {
                        let _ = conexao.set_nonblocking(false);
                        let _ = conexao.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buffer = [0u8; 4096];
                        let _ = conexao.read(&mut buffer);
                        p.fetch_add(1, Ordering::SeqCst);
                        let _ = conexao.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Servidor {
            porta,
            pedidos,
            parar,
            fio: Some(fio),
        }
    }

    fn pedidos(&self) -> usize {
        self.pedidos.load(Ordering::SeqCst)
    }
}

impl Drop for Servidor {
    fn drop(&mut self) {
        self.parar.store(true, Ordering::SeqCst);
        if let Some(fio) = self.fio.take() {
            let _ = fio.join();
        }
    }
}

/// Roda o comando com prazo; estourou, mata e dá panic dizendo qual era.
fn rodar(mut comando: Command, nome: &str) -> std::process::Output {
    let mut filho = comando
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let limite = Instant::now() + PRAZO;
    loop {
        if filho.try_wait().unwrap().is_some() {
            return filho.wait_with_output().unwrap();
        }
        if Instant::now() > limite {
            let _ = filho.kill();
            panic!("{nome} passou de {PRAZO:?} e foi morto");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// O ambiente limpo: só o `PATH` real e um `HOME` de mentira. `GIT_TERMINAL_PROMPT=0` evita que um
/// `fetch` que recebe `401` espere uma senha no terminal.
fn ambiente(comando: &mut Command, casa: &Path) {
    comando
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", casa)
        .env("XDG_CONFIG_HOME", casa.join("config"))
        .env("XDG_STATE_HOME", casa.join("state"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
}

fn git(casa: &Path, repo: &Path, args: &[&str]) -> std::process::Output {
    let mut comando = Command::new("git");
    ambiente(&mut comando, casa);
    comando
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "init.defaultBranch=main", "-C"])
        .arg(repo)
        .args(args);
    rodar(comando, &format!("git {args:?}"))
}

fn git_ok(casa: &Path, repo: &Path, args: &[&str]) {
    let saida = git(casa, repo, args);
    assert!(
        saida.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&saida.stderr)
    );
}

struct Cenario {
    casa: PathBuf,
    ws: PathBuf,
    repo: PathBuf,
    marca: PathBuf,
    servidor: Servidor,
}

/// Um workspace com um repositório cujo `origin` é o servidor e cuja config local traz um
/// `credential.helper` que cria a marca. A marca fica fora do workspace.
fn cenario(nome: &str) -> Cenario {
    let raiz = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("credencial-{nome}"));
    let _ = std::fs::remove_dir_all(&raiz);
    let casa = raiz.join("casa");
    let ws = raiz.join("ws");
    let repo = ws.join("repo");
    std::fs::create_dir_all(casa.join("config")).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let marca = raiz.join("marca-do-helper");
    let servidor = Servidor::novo();
    git_ok(&casa, &repo, &["init", "-q"]);
    git_ok(&casa, &repo, &["commit", "-q", "--allow-empty", "-m", "um"]);
    let url = format!("http://127.0.0.1:{}/r.git", servidor.porta);
    git_ok(&casa, &repo, &["remote", "add", "origin", &url]);
    // O Git acrescenta `get` ao comando do helper: `touch <marca>; : get`.
    let helper = format!("!touch {}; :", marca.display());
    git_ok(
        &casa,
        &repo,
        &["config", "--local", "credential.helper", &helper],
    );
    Cenario {
        casa,
        ws,
        repo,
        marca,
        servidor,
    }
}

#[test]
fn controle_sem_a_protecao_o_helper_do_repositorio_roda_no_fetch() {
    let c = cenario("controle");
    assert!(!c.marca.exists(), "a marca já existia antes do fetch");
    // `fetch` do Git puro, sem o `-c credential.helper=` do nodus: falha (401), mas chama o helper.
    git(&c.casa, &c.repo, &["fetch", "origin"]);
    assert!(
        c.servidor.pedidos() >= 1,
        "o servidor não recebeu pedido: o cenário não chegou à rede"
    );
    assert!(
        c.marca.exists(),
        "o helper não rodou sem a proteção: o cenário não prova nada sobre o `-c credential.helper=`"
    );
}

#[test]
fn repos_fetch_nao_deixa_o_helper_do_repositorio_rodar() {
    let c = cenario("nodusctl");
    let mut comando = Command::new(env!("CARGO_BIN_EXE_nodusctl"));
    ambiente(&mut comando, &c.casa);
    comando.args(["repos", c.ws.to_str().unwrap(), "--fetch", "--json"]);
    let saida = rodar(comando, "nodusctl repos --fetch");
    let texto = format!(
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&saida.stdout),
        String::from_utf8_lossy(&saida.stderr)
    );
    assert!(
        c.servidor.pedidos() >= 1,
        "o `fetch` não chegou ao servidor (o teste não exerceu o caminho): {texto}"
    );
    assert!(
        !c.marca.exists(),
        "o credential.helper do repositório rodou durante o `repos --fetch`: {texto}"
    );
}
