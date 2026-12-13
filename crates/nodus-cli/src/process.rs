//! Execução real de processos externos (implementa `CommandRunner` do core).

use nodus_core::runner::{CommandRunner, RunnerError};
use signal_hook::consts::{SIGINT, SIGQUIT};
use signal_hook::flag;
use std::io::ErrorKind;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub struct RealRunner;

fn spawn_error(program: &str, e: std::io::Error) -> RunnerError {
    match e.kind() {
        ErrorKind::NotFound => RunnerError::NotFound {
            program: program.to_string(),
        },
        _ => RunnerError::Spawn {
            program: program.to_string(),
            reason: e.to_string(),
        },
    }
}

/// Proteção contra Ctrl-C enquanto um filho interativo roda (P-26 I-1). O terminal manda
/// SIGINT/SIGQUIT ao grupo de processos inteiro: sem isso o nodus morre e o `sudo pacman -Syu` segue
/// sozinho, sem o nodus gravar o histórico. É o que o `system(3)` faz: o pai sobrevive e espera.
///
/// Os handlers são instalados uma vez e **ficam** (o `unregister` do `signal-hook` não restaura o
/// padrão: o Ctrl-C seria ignorado para sempre). Por isso a condição: com `matar` verdadeiro o
/// handler emula a ação padrão (o nodus morre como sempre); com `matar` falso o sinal é engolido
/// pelo pai, e o filho (cujos handlers voltam ao padrão no `exec`) o recebe do terminal.
///
/// Vale só enquanto o filho roda: o `after()` e o `history::append` de `apply`/`undo` ficam sem
/// proteção, e SIGTERM/SIGHUP não são tratados (limites do ADR 0037, emenda de 2026-12-02).
struct Protecao {
    matar: Arc<AtomicBool>,
    ativas: Mutex<usize>,
}

static PROTECAO: OnceLock<Result<Protecao, String>> = OnceLock::new();

fn protecao() -> Result<&'static Protecao, String> {
    PROTECAO
        .get_or_init(|| {
            let matar = Arc::new(AtomicBool::new(true));
            for sinal in [SIGINT, SIGQUIT] {
                flag::register_conditional_default(sinal, Arc::clone(&matar))
                    .map_err(|e| format!("não deu para proteger o nodus do Ctrl-C: {e}"))?;
            }
            Ok(Protecao {
                matar,
                ativas: Mutex::new(0),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Vale enquanto vive: conta as execuções ativas (testes e threads podem sobrepor) e só volta ao
/// comportamento padrão quando a última termina.
struct Guarda(&'static Protecao);

impl Guarda {
    fn nova() -> Result<Self, String> {
        let p = protecao()?;
        let mut ativas = p.ativas.lock().unwrap_or_else(PoisonError::into_inner);
        *ativas += 1;
        p.matar.store(false, Ordering::SeqCst);
        Ok(Self(p))
    }
}

impl Drop for Guarda {
    fn drop(&mut self) {
        let mut ativas = self.0.ativas.lock().unwrap_or_else(PoisonError::into_inner);
        *ativas -= 1;
        if *ativas == 0 {
            self.0.matar.store(true, Ordering::SeqCst);
        }
    }
}

/// Executa com o terminal herdado (stdin, stdout e stderr do nodus): `sudo` e `pacman` falam direto
/// com o usuário (senha, `[Y/n]`). O nodus não vê nem guarda o que passa por ali; só o status.
/// Ctrl-C durante a execução não mata o nodus: ele espera o filho e devolve o status dele.
pub fn run_interactive(program: &str, args: &[&str]) -> Result<(), RunnerError> {
    let _guarda = Guarda::nova().map_err(|reason| RunnerError::Spawn {
        program: program.to_string(),
        reason,
    })?;
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| spawn_error(program, e))?;
    if !status.success() {
        return Err(RunnerError::Failed {
            program: program.to_string(),
            code: status.code(),
        });
    }
    Ok(())
}

/// Resultado de um processo cuja saída padrão foi capturada, mesmo quando ele falha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
}

/// Captura o stdout e deixa o stderr herdado (a mensagem do pacman aparece direto no terminal). Falhar
/// não é erro aqui: o `pacman -Rs --print` lista no stdout as dependências quebradas (medido: 979
/// linhas com `glibc`), e quem chama precisa ver isso junto do código de saída. `Err` só se o
/// processo nem iniciou.
pub fn run_capture(program: &str, args: &[&str]) -> Result<Capture, RunnerError> {
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| spawn_error(program, e))?;
    Ok(Capture {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
    })
}

impl CommandRunner for RealRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, RunnerError> {
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| spawn_error(program, e))?;
        if !output.status.success() {
            return Err(RunnerError::Failed {
                program: program.to_string(),
                code: output.status.code(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodus_core::runner::{CommandRunner, RunnerError};

    /// Prende a premissa do texto "interrompido por sinal": `code: None` vem de morte por sinal.
    #[test]
    fn programa_morto_por_sinal_vira_code_none_e_o_texto_diz_sinal() {
        let erro = RealRunner.run("sh", &["-c", "kill -TERM $$"]).unwrap_err();
        assert_eq!(
            erro,
            RunnerError::Failed {
                program: "sh".into(),
                code: None
            }
        );
        assert_eq!(
            erro.to_string(),
            "`sh` terminou com erro (interrompido por sinal)"
        );
    }

    #[test]
    fn devolve_a_saida_padrao() {
        let saida = RealRunner.run("echo", &["oi"]).unwrap();
        assert_eq!(saida, "oi\n");
    }

    #[test]
    fn argumento_com_metacaracteres_de_shell_e_literal() {
        let saida = RealRunner.run("echo", &["a; rm -rf / $(id)"]).unwrap();
        assert_eq!(saida, "a; rm -rf / $(id)\n");
    }

    #[test]
    fn codigo_de_saida_diferente_de_zero_e_falha() {
        let erro = RealRunner.run("false", &[]).unwrap_err();
        assert_eq!(
            erro,
            RunnerError::Failed {
                program: "false".into(),
                code: Some(1)
            }
        );
    }

    #[test]
    fn programa_inexistente_e_nao_encontrado() {
        let erro = RealRunner
            .run("nodus-programa-que-nao-existe", &[])
            .unwrap_err();
        assert_eq!(
            erro,
            RunnerError::NotFound {
                program: "nodus-programa-que-nao-existe".into()
            }
        );
    }

    #[test]
    fn programa_sem_permissao_de_execucao_e_erro_de_inicio_e_nao_nao_encontrado() {
        let dir = std::env::temp_dir().join(format!("nodus-teste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let arquivo = dir.join("sem-permissao");
        std::fs::write(&arquivo, "#!/bin/sh\n").unwrap();
        let erro = RealRunner.run(arquivo.to_str().unwrap(), &[]).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(erro, RunnerError::Spawn { .. }));
    }

    // --- run_interactive (stdio herdado: só o status importa) ---

    #[test]
    fn interativo_com_sucesso_e_ok() {
        assert_eq!(run_interactive("true", &[]), Ok(()));
    }

    #[test]
    fn interativo_com_codigo_diferente_de_zero_e_falha_com_o_codigo() {
        assert_eq!(
            run_interactive("sh", &["-c", "exit 3"]),
            Err(RunnerError::Failed {
                program: "sh".into(),
                code: Some(3)
            })
        );
    }

    // --- run_interactive e Ctrl-C (P-26 I-1): o terminal manda SIGINT/SIGQUIT ao grupo todo; o nodus
    // não pode morrer enquanto o filho (sudo/pacman) segue. O filho manda o sinal ao nodus (`$PPID`):
    // sem a correção o processo de teste morre ali, então "chegar ao assert" já é parte da prova. ---

    #[test]
    fn interativo_sobrevive_a_sigint_e_espera_o_filho() {
        let inicio = std::time::Instant::now();
        let resultado = run_interactive("sh", &["-c", "kill -INT $PPID; sleep 0.2"]);
        assert_eq!(resultado, Ok(()));
        assert!(inicio.elapsed() >= std::time::Duration::from_millis(200));
    }

    #[test]
    fn interativo_sobrevive_a_sigquit() {
        assert_eq!(
            run_interactive("sh", &["-c", "kill -QUIT $PPID; sleep 0.2"]),
            Ok(())
        );
    }

    #[test]
    fn interativo_apos_sigint_devolve_o_status_do_filho_e_nao_o_do_sinal() {
        assert_eq!(
            run_interactive("sh", &["-c", "kill -INT $PPID; sleep 0.2; exit 3"]),
            Err(RunnerError::Failed {
                program: "sh".into(),
                code: Some(3)
            })
        );
    }

    // Sobreposição: outra execução termina (0,05 s) enquanto esta ainda roda, e o sinal chega depois
    // (0,3 s). Os outros testes do binário também chamam `run_interactive` em paralelo e religariam
    // a proteção no meio do caminho, então o cenário roda sozinho num processo próprio (o teste se
    // reexecuta), como o teste de "volta a matar" mais abaixo. O filho deve sair com 0.
    const FILHO_SOBREPOSTO: &str = "NODUS_TESTE_FILHO_SOBREPOSTO";

    #[test]
    fn filho_do_teste_de_execucoes_sobrepostas() {
        if std::env::var_os(FILHO_SOBREPOSTO).is_none() {
            return; // rodando como teste normal: quem importa é o teste abaixo
        }
        let outra = std::thread::spawn(|| run_interactive("sh", &["-c", "sleep 0.05"]));
        let resultado = run_interactive("sh", &["-c", "sleep 0.3; kill -INT $PPID; sleep 0.2"]);
        assert_eq!(outra.join().unwrap(), Ok(()));
        assert_eq!(resultado, Ok(()));
    }

    #[test]
    fn interativo_segue_protegido_depois_de_outra_execucao_terminar() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::filho_do_teste_de_execucoes_sobrepostas",
            ])
            .env(FILHO_SOBREPOSTO, "1")
            .status()
            .unwrap();
        assert!(status.success(), "o filho devia sobreviver: {status:?}");
    }

    #[test]
    fn interativo_protege_de_novo_numa_segunda_chamada() {
        for _ in 0..2 {
            assert_eq!(
                run_interactive("sh", &["-c", "kill -INT $PPID; sleep 0.1"]),
                Ok(())
            );
        }
    }

    // Depois da última execução o Ctrl-C volta a matar o nodus. Precisa de processo próprio: o teste
    // se reexecuta (`current_exe`) com `NODUS_TESTE_FILHO_CTRL_C` e confere que o filho morreu por SIGINT.
    const FILHO_CTRL_C: &str = "NODUS_TESTE_FILHO_CTRL_C";

    #[test]
    fn filho_do_teste_de_ctrl_c_depois_da_execucao() {
        if std::env::var_os(FILHO_CTRL_C).is_none() {
            return; // rodando como teste normal: quem importa é o teste abaixo
        }
        assert_eq!(run_interactive("true", &[]), Ok(()));
        let _ = Command::new("kill")
            .args(["-INT", &std::process::id().to_string()])
            .status();
        std::thread::sleep(std::time::Duration::from_secs(2)); // se sobreviver, sai com 0
    }

    #[test]
    fn depois_da_ultima_execucao_o_ctrl_c_volta_a_matar_o_nodus() {
        use std::os::unix::process::ExitStatusExt;
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::filho_do_teste_de_ctrl_c_depois_da_execucao",
            ])
            .env(FILHO_CTRL_C, "1")
            .status()
            .unwrap();
        assert_eq!(
            status.signal(),
            Some(2),
            "o filho devia morrer por SIGINT: {status:?}"
        );
    }

    // --- run_capture: stdout capturado mesmo na falha; stderr herdado (não entra na captura) ---

    #[test]
    fn captura_so_a_saida_padrao() {
        let c = run_capture("sh", &["-c", "echo out; echo err >&2"]).unwrap();
        assert_eq!(
            c,
            Capture {
                success: true,
                code: Some(0),
                stdout: "out\n".into()
            }
        );
    }

    #[test]
    fn falha_nao_e_erro_e_devolve_codigo_e_saida() {
        // O pacman escreve a lista de dependências quebradas no stdout mesmo ao falhar.
        let c = run_capture("sh", &["-c", "echo detalhe; exit 3"]).unwrap();
        assert_eq!(
            c,
            Capture {
                success: false,
                code: Some(3),
                stdout: "detalhe\n".into()
            }
        );
    }

    #[test]
    fn captura_programa_inexistente_e_nao_encontrado() {
        assert_eq!(
            run_capture("nodus-programa-que-nao-existe", &[]),
            Err(RunnerError::NotFound {
                program: "nodus-programa-que-nao-existe".into()
            })
        );
    }

    #[test]
    fn interativo_programa_inexistente_e_nao_encontrado() {
        assert_eq!(
            run_interactive("nodus-programa-que-nao-existe", &[]),
            Err(RunnerError::NotFound {
                program: "nodus-programa-que-nao-existe".into()
            })
        );
    }
}
