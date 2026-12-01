//! DIAGNÓSTICO DESCARTÁVEL (P-20, ADR 0034 linha 65): mede o que acontece depois do `kill` do `script`.
//! `#[ignore]`: só roda pelo workflow `diag-prazo`, com `-- --ignored`. Não entra na `main`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PRAZO: Duration = Duration::from_secs(1);

fn ps(rotulo: &str) {
    let saida = Command::new("ps")
        .args(["-eo", "pid,ppid,pgid,stat,cmd"])
        .output()
        .unwrap();
    let texto = String::from_utf8_lossy(&saida.stdout);
    println!("--- ps ({rotulo}) ---");
    for linha in texto
        .lines()
        .filter(|l| l.contains("sleep") || l.contains("PID"))
    {
        println!("{linha}");
    }
}

/// Roda `script -qec <linha>`, espera `PRAZO`, mata só o `script` (como o `abortar`) e mede se a leitura
/// do stdout e do stderr termina depois disso.
fn medir(rotulo: &str, linha: &str) {
    println!("=== {rotulo} ===");
    let mut filho = Command::new("script")
        .args(["-qec", linha, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("script");
    let mut saida = filho.stdout.take().unwrap();
    let mut stderr = filho.stderr.take().unwrap();
    let (fim_out, recebe_out) = mpsc::channel();
    let (fim_err, recebe_err) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let r = saida.read_to_end(&mut v);
        let _ = fim_out.send((v.len(), r.is_ok()));
    });
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let r = stderr.read_to_end(&mut v);
        let _ = fim_err.send((v.len(), r.is_ok()));
    });

    std::thread::sleep(PRAZO);
    ps("antes do kill");
    let t = Instant::now();
    let _ = filho.kill();
    let _ = filho.wait();
    println!("kill+wait do script: {:?}", t.elapsed());
    ps("depois do kill");
    for (nome, rx) in [("stdout", &recebe_out), ("stderr", &recebe_err)] {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok((n, ok)) => println!(
                "{nome}: leitura terminou em {:?} ({n} bytes, ok={ok})",
                t.elapsed()
            ),
            Err(_) => println!("{nome}: leitura NÃO terminou em 15 s depois do kill"),
        }
    }
    ps("fim");
}

#[test]
#[ignore]
fn diag_programa_mudo() {
    medir("mudo: sleep 600", "sleep 600");
}

#[test]
#[ignore]
fn diag_descendente_que_ignora_sighup() {
    medir(
        "descendente ignora SIGHUP",
        "sh -c 'trap \"\" HUP; sleep 600'",
    );
}
