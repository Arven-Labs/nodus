//! `nodusctl repos --fetch` não deixa o `credential.helper` do repositório rodar (ADR 0009, P-09).
//!
//! O vetor: o `.git/config` de um repositório hostil traz `credential.helper = !comando`. O Git só
//! chama o helper quando o remoto responde `401`, por isso o teste sobe um servidor **HTTPS** local
//! (`python3`, certificado de `openssl req`, porta efêmera em `127.0.0.1`) que responde
//! `401 WWW-Authenticate: Basic` a tudo. HTTPS e não HTTP porque o isolamento do nodus só permite
//! `file:https:ssh` (`GIT_ALLOW_PROTOCOL`): um `http://` morre antes de qualquer conexão (medido no
//! #330). O helper é um `touch` de um arquivo-marca: se a marca existe, o helper rodou.
//!
//! Dois testes:
//! - o **controle** roda o `git fetch` sem a proteção e exige a marca (e que o servidor foi
//!   chamado). Sem ele, "a marca não apareceu" não prova nada: o servidor mal montado passaria igual;
//! - o **teste** roda o `nodusctl repos --fetch` no mesmo cenário e exige que o servidor foi chamado
//!   (o `fetch` aconteceu) e que a marca **não** existe.
//!
//! O Git confia no certificado pelo `http.sslCAInfo` da config local do repositório (nada de variável
//! de ambiente: o `nodusctl` pode limpar o ambiente do `git`).
//!
//! Só Linux; precisa de `python3` e `openssl` no `PATH` (o teste falha dizendo qual falta, não pula).
//! `HOME`, `XDG_*` e a config global são de mentira. Todo processo filho tem prazo (`PRAZO`) e o
//! servidor é morto no fim do teste.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Prazo de cada processo filho (`git`, `nodusctl`, `openssl`). Contra um servidor local que
/// responde na hora, tudo leva milissegundos; passar disso é travamento.
const PRAZO: Duration = Duration::from_secs(30);

/// O servidor: escreve a porta em `porta`, uma linha por requisição em `pedidos`, e responde `401`.
const SERVIDOR_PY: &str = r#"
import http.server, ssl, sys
cert, chave, porta, pedidos = sys.argv[1:5]

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        with open(pedidos, "a") as f:
            f.write(self.path + "\n")
        self.send_response(401)
        self.send_header("WWW-Authenticate", 'Basic realm="t"')
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
    do_POST = do_GET
    def log_message(self, *a):
        pass

srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(cert, chave)
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
with open(porta + ".tmp", "w") as f:
    f.write(str(srv.server_address[1]))
import os
os.rename(porta + ".tmp", porta)
srv.serve_forever()
"#;

/// Roda o comando com prazo; estourou, mata e dá panic dizendo qual era.
fn rodar(mut comando: Command, nome: &str) -> std::process::Output {
    let mut filho = comando
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("não consegui iniciar {nome} (falta no PATH?): {e}"));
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

/// O servidor `python3`; morre com o `Drop`.
struct Servidor {
    filho: Child,
    porta: u16,
    pedidos: PathBuf,
}

impl Servidor {
    fn novo(raiz: &Path) -> Servidor {
        let cert = raiz.join("cert.pem");
        let chave = raiz.join("chave.pem");
        let mut openssl = Command::new("openssl");
        openssl
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            ])
            .args(["-subj", "/CN=127.0.0.1"])
            .args(["-addext", "subjectAltName=IP:127.0.0.1"])
            .arg("-keyout")
            .arg(&chave)
            .arg("-out")
            .arg(&cert);
        let saida = rodar(openssl, "openssl req");
        assert!(
            saida.status.success(),
            "openssl req: {}",
            String::from_utf8_lossy(&saida.stderr)
        );
        let script = raiz.join("servidor.py");
        std::fs::write(&script, SERVIDOR_PY).unwrap();
        let porta = raiz.join("porta");
        let pedidos = raiz.join("pedidos");
        let filho = Command::new("python3")
            .arg(&script)
            .args([&cert, &chave, &porta, &pedidos])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("não consegui iniciar python3 (falta no PATH?): {e}"));
        let mut servidor = Servidor {
            filho,
            porta: 0,
            pedidos,
        };
        let limite = Instant::now() + PRAZO;
        loop {
            if let Ok(texto) = std::fs::read_to_string(&porta) {
                servidor.porta = texto.trim().parse().unwrap();
                return servidor;
            }
            assert!(
                servidor.filho.try_wait().unwrap().is_none(),
                "o servidor python3 terminou antes de escrever a porta"
            );
            assert!(Instant::now() < limite, "o servidor não escreveu a porta");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn pedidos(&self) -> usize {
        std::fs::read_to_string(&self.pedidos)
            .map(|t| t.lines().count())
            .unwrap_or(0)
    }
}

impl Drop for Servidor {
    fn drop(&mut self) {
        let _ = self.filho.kill();
        let _ = self.filho.wait();
    }
}

struct Cenario {
    casa: PathBuf,
    ws: PathBuf,
    repo: PathBuf,
    marca: PathBuf,
    servidor: Servidor,
}

/// Um workspace com um repositório cujo `origin` é o servidor HTTPS e cuja config local traz um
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
    let servidor = Servidor::novo(&raiz);
    git_ok(&casa, &repo, &["init", "-q"]);
    git_ok(&casa, &repo, &["commit", "-q", "--allow-empty", "-m", "um"]);
    let url = format!("https://127.0.0.1:{}/r.git", servidor.porta);
    git_ok(&casa, &repo, &["remote", "add", "origin", &url]);
    let cert = raiz.join("cert.pem");
    git_ok(
        &casa,
        &repo,
        &[
            "config",
            "--local",
            "http.sslCAInfo",
            cert.to_str().unwrap(),
        ],
    );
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
    let saida = git(&c.casa, &c.repo, &["fetch", "origin"]);
    let erro = String::from_utf8_lossy(&saida.stderr);
    assert!(
        c.servidor.pedidos() >= 1,
        "o servidor não recebeu pedido: o cenário não chegou à rede (TLS?): {erro}"
    );
    assert!(
        c.marca.exists(),
        "o helper não rodou sem a proteção: o cenário não prova nada sobre o `-c credential.helper=`: {erro}"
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
