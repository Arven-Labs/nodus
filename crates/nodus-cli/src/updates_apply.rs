//! `nodusctl updates apply` (ADR 0037): mostra o que há para atualizar, pede uma confirmação por
//! passo e roda `sudo pacman -Syu` e, se houver, `flatpak update`. O nodus não escolhe pacotes, não
//! passa `--noconfirm` e não grava histórico nesta fatia; o `[Y/n]` do pacman é a lista autoritativa.

use anyhow::{Result, anyhow, bail};
use nodus_core::updates::{PacmanSource, Updates};
use std::io::{BufRead, Write};

/// Tudo o que o `apply` precisa saber, já resolvido pelo `main`.
pub struct Request {
    /// A entrada é um terminal: sem ele não há confirmação possível.
    pub interactive: bool,
    /// Só mostra o plano em JSON; não pergunta nem executa.
    pub json: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nem pacman nem Flatpak têm o que atualizar: não pergunta.
    NothingToDo,
    /// `--json`: só o plano.
    PlanOnly,
    /// Todos os passos oferecidos foram recusados.
    Declined,
    /// Pelo menos um passo rodou até o fim.
    Executed { pacman: bool, flatpak: bool },
}

/// O pacman sempre atualiza o sistema inteiro: `-Sy` sozinho (ou com pacote) é atualização parcial.
/// Sem `--noconfirm`: o `[Y/n]` do próprio pacman fica com o usuário (ADR 0037).
const PACMAN_COMMAND: [&str; 3] = ["sudo", "pacman", "-Syu"];
const FLATPAK_COMMAND: [&str; 2] = ["flatpak", "update"];

/// Mostra o plano e, com terminal, pergunta e roda um passo por vez: pacman, depois Flatpak. Recusar
/// um passo não impede o outro; a falha do pacman interrompe tudo (o Flatpak nem é perguntado).
/// `exec` recebe o comando exato; no programa real ele herda o terminal.
pub fn run(
    updates: &Updates,
    req: &Request,
    input: &mut impl BufRead,
    output: &mut impl Write,
    mut exec: impl FnMut(&[String]) -> Result<()>,
) -> Result<Outcome> {
    if req.json {
        writeln!(output, "{}", serde_json::to_string_pretty(updates)?)?;
        return Ok(Outcome::PlanOnly);
    }
    write!(output, "{}", crate::render::render_updates(updates))?;
    let pacman_pending = !updates.pacman.is_empty();
    let flatpak_pending = updates
        .flatpak
        .as_ref()
        .is_some_and(|apps| !apps.is_empty());
    if !pacman_pending && !flatpak_pending {
        if updates.pacman_source == PacmanSource::PacmanQu {
            writeln!(
                output,
                "Nada a atualizar segundo o banco local (`checkupdates` indisponível ou com erro): isto não prova que o sistema está em dia."
            )?;
        } else {
            writeln!(output, "Nada a atualizar.")?;
        }
        return Ok(Outcome::NothingToDo);
    }
    if !req.interactive {
        bail!(
            "`updates apply` precisa de terminal interativo para confirmar (não há modo automático)"
        );
    }
    writeln!(
        output,
        "O nodus não grava esta atualização no histórico e não a desfaz."
    )?;
    let mut pacman_ran = false;
    let mut flatpak_ran = false;
    if pacman_pending {
        writeln!(output, "Comando: {}", PACMAN_COMMAND.join(" "))?;
        if crate::apply::confirm(input, output)? {
            let flatpak_nota = if flatpak_pending {
                " O Flatpak não foi tocado."
            } else {
                ""
            };
            exec(&owned(&PACMAN_COMMAND)).map_err(|erro| {
                anyhow!(
                    "`{}` não concluiu: {erro}.{flatpak_nota}",
                    PACMAN_COMMAND.join(" ")
                )
            })?;
            pacman_ran = true;
            writeln!(
                output,
                "Se o kernel foi atualizado, `nodusctl health` diz se falta reiniciar. O nodus não reinicia."
            )?;
        } else {
            writeln!(output, "Nada foi executado.")?;
        }
    }
    if flatpak_pending {
        writeln!(output, "Comando: {}", FLATPAK_COMMAND.join(" "))?;
        if crate::apply::confirm(input, output)? {
            let pacman_nota = if pacman_ran {
                " O pacman já foi atualizado."
            } else {
                ""
            };
            exec(&owned(&FLATPAK_COMMAND)).map_err(|erro| {
                anyhow!(
                    "`{}` não concluiu: {erro}.{pacman_nota}",
                    FLATPAK_COMMAND.join(" ")
                )
            })?;
            flatpak_ran = true;
        } else {
            writeln!(output, "Nada foi executado.")?;
        }
    }
    Ok(if pacman_ran || flatpak_ran {
        Outcome::Executed {
            pacman: pacman_ran,
            flatpak: flatpak_ran,
        }
    } else {
        Outcome::Declined
    })
}

fn owned(command: &[&str]) -> Vec<String> {
    command.iter().map(|part| (*part).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use nodus_core::updates::{FlatpakUpdate, PacmanUpdate};

    fn pacote(nome: &str, velha: &str, nova: &str) -> PacmanUpdate {
        PacmanUpdate {
            name: nome.into(),
            old_version: velha.into(),
            new_version: nova.into(),
        }
    }

    fn app(id: &str) -> FlatpakUpdate {
        FlatpakUpdate {
            application: id.into(),
            version: None,
            branch: "stable".into(),
        }
    }

    /// `bash` (pacman) e `org.example.App` (Flatpak), pela fonte `checkupdates`.
    fn os_dois() -> Updates {
        Updates {
            pacman_source: PacmanSource::Checkupdates,
            pacman: vec![pacote("bash", "5.2-1", "5.3-1")],
            flatpak: Some(vec![app("org.example.App")]),
        }
    }

    fn so_pacman() -> Updates {
        Updates {
            flatpak: Some(vec![]),
            ..os_dois()
        }
    }

    fn so_flatpak() -> Updates {
        Updates {
            pacman: vec![],
            ..os_dois()
        }
    }

    const TERMINAL: Request = Request {
        interactive: true,
        json: false,
    };

    struct Rodada {
        resultado: Result<Outcome>,
        saida: String,
        comandos: Vec<Vec<String>>,
    }

    /// `falha_em`: o programa (`sudo` ou `flatpak`) cujo comando sai com erro; os outros saem bem.
    fn rodar_falhando(
        updates: &Updates,
        req: &Request,
        entrada: &str,
        falha_em: Option<&str>,
    ) -> Rodada {
        let mut comandos: Vec<Vec<String>> = Vec::new();
        let mut saida = Vec::new();
        let resultado = run(
            updates,
            req,
            &mut entrada.as_bytes(),
            &mut saida,
            |comando| {
                comandos.push(comando.to_vec());
                if falha_em == Some(comando[0].as_str()) {
                    bail!("`{}` saiu com código 1", comando[0]);
                }
                Ok(())
            },
        );
        Rodada {
            resultado,
            saida: String::from_utf8(saida).unwrap(),
            comandos,
        }
    }

    /// `pacman_falha`: o `sudo pacman` sai com erro (o Flatpak, se rodar, sai bem).
    fn rodar(updates: &Updates, req: &Request, entrada: &str, pacman_falha: bool) -> Rodada {
        rodar_falhando(updates, req, entrada, pacman_falha.then_some("sudo"))
    }

    fn pacman_cmd() -> Vec<String> {
        ["sudo", "pacman", "-Syu"].map(String::from).to_vec()
    }

    fn flatpak_cmd() -> Vec<String> {
        ["flatpak", "update"].map(String::from).to_vec()
    }

    fn perguntas(saida: &str) -> usize {
        saida.matches("Executar? [s/N]").count()
    }

    #[test]
    fn sem_terminal_mostra_o_plano_e_recusa_sem_executar() {
        let req = Request {
            interactive: false,
            json: false,
        };
        let r = rodar(&os_dois(), &req, "s\n", false);
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("precisa de terminal interativo"), "{erro}");
        assert!(r.saida.contains("bash 5.2-1 -> 5.3-1"), "{}", r.saida);
        assert!(r.comandos.is_empty());
    }

    #[test]
    fn json_so_mostra_o_plano_e_nao_pergunta_nem_executa() {
        let req = Request {
            interactive: true,
            json: true,
        };
        let r = rodar(&os_dois(), &req, "s\ns\n", false);
        assert_eq!(r.resultado.unwrap(), Outcome::PlanOnly);
        let json: serde_json::Value = serde_json::from_str(&r.saida).unwrap();
        assert_eq!(json["pacman"][0]["name"], "bash");
        assert_eq!(json["flatpak"][0]["application"], "org.example.App");
        assert_eq!(perguntas(&r.saida), 0);
        assert!(r.comandos.is_empty());
    }

    #[test]
    fn lista_vazia_pela_fonte_pacman_qu_nao_afirma_que_o_sistema_esta_em_dia() {
        // Auditor do #585: banco local velho + `checkupdates` com falha dá lista vazia; "Nada a
        // atualizar." seria falsa segurança (era impossível antes de P-27, a falha abortava).
        let updates = Updates {
            pacman_source: PacmanSource::PacmanQu,
            pacman: vec![],
            flatpak: Some(vec![]),
        };
        let r = rodar(&updates, &TERMINAL, "s\n", false);
        assert_eq!(r.resultado.unwrap(), Outcome::NothingToDo);
        assert!(
            r.saida.contains("não prova que o sistema está em dia"),
            "{}",
            r.saida
        );
        assert!(!r.saida.contains("Nada a atualizar.\n"), "{}", r.saida);
        assert_eq!(perguntas(&r.saida), 0);
        assert!(r.comandos.is_empty());
    }

    #[test]
    fn sem_nada_a_atualizar_nao_pergunta_nem_executa() {
        for flatpak in [None, Some(vec![])] {
            let updates = Updates {
                pacman_source: PacmanSource::Checkupdates,
                pacman: vec![],
                flatpak,
            };
            let r = rodar(&updates, &TERMINAL, "s\n", false);
            assert_eq!(r.resultado.unwrap(), Outcome::NothingToDo);
            assert!(r.saida.contains("Nada a atualizar."), "{}", r.saida);
            assert_eq!(perguntas(&r.saida), 0);
            assert!(r.comandos.is_empty());
        }
    }

    #[test]
    fn responder_n_nao_executa_nada() {
        for entrada in ["n\n", "\n", ""] {
            let r = rodar(&so_pacman(), &TERMINAL, entrada, false);
            assert_eq!(r.resultado.unwrap(), Outcome::Declined, "{entrada:?}");
            assert!(r.saida.contains("Nada foi executado."), "{}", r.saida);
            assert!(r.comandos.is_empty(), "{entrada:?}");
        }
    }

    #[test]
    fn responder_s_roda_exatamente_sudo_pacman_syu() {
        let r = rodar(&so_pacman(), &TERMINAL, "s\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: true,
                flatpak: false
            }
        );
        assert_eq!(r.comandos, vec![pacman_cmd()]);
        assert!(r.saida.contains("Comando: sudo pacman -Syu"), "{}", r.saida);
        assert_eq!(perguntas(&r.saida), 1);
    }

    #[test]
    fn depois_do_pacman_o_texto_manda_ver_o_reinicio_e_diz_que_nao_ha_historico() {
        let r = rodar(&so_pacman(), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert!(r.saida.contains("nodusctl health"), "{}", r.saida);
        assert!(r.saida.contains("histórico"), "{}", r.saida);
    }

    #[test]
    fn pacman_que_falha_para_e_nao_pergunta_do_flatpak() {
        let r = rodar(&os_dois(), &TERMINAL, "s\ns\n", true);
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("`sudo pacman -Syu` não concluiu"), "{erro}");
        assert!(erro.contains("O Flatpak não foi tocado"), "{erro}");
        assert_eq!(r.comandos, vec![pacman_cmd()]);
        assert_eq!(perguntas(&r.saida), 1);
        assert!(!r.saida.contains("nodusctl health"), "{}", r.saida);
    }

    #[test]
    fn pacman_que_falha_sem_flatpak_pendente_nao_cita_o_flatpak() {
        let r = rodar(&so_pacman(), &TERMINAL, "s\n", true);
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("`sudo pacman -Syu` não concluiu"), "{erro}");
        assert!(erro.contains("código 1"), "{erro}");
        assert!(!erro.contains("Flatpak"), "{erro}");
    }

    #[test]
    fn flatpak_que_falha_depois_do_pacman_diz_que_o_pacman_ja_atualizou() {
        let r = rodar_falhando(&os_dois(), &TERMINAL, "s\ns\n", Some("flatpak"));
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("`flatpak update` não concluiu"), "{erro}");
        assert!(erro.contains("O pacman já foi atualizado"), "{erro}");
        assert_eq!(r.comandos, vec![pacman_cmd(), flatpak_cmd()]);
    }

    #[test]
    fn flatpak_que_falha_sem_o_pacman_ter_rodado_nao_diz_que_o_pacman_atualizou() {
        for (updates, entrada) in [(so_flatpak(), "s\n"), (os_dois(), "n\ns\n")] {
            let r = rodar_falhando(&updates, &TERMINAL, entrada, Some("flatpak"));
            let erro = r.resultado.unwrap_err().to_string();
            assert!(erro.contains("`flatpak update` não concluiu"), "{erro}");
            assert!(!erro.contains("pacman"), "{erro}");
        }
    }

    #[test]
    fn pacman_ok_e_flatpak_confirmado_roda_os_dois_em_ordem() {
        let r = rodar(&os_dois(), &TERMINAL, "s\ns\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: true,
                flatpak: true
            }
        );
        assert_eq!(r.comandos, vec![pacman_cmd(), flatpak_cmd()]);
        assert_eq!(perguntas(&r.saida), 2);
    }

    #[test]
    fn flatpak_recusado_nao_roda_e_o_pacman_ja_feito_conta() {
        let r = rodar(&os_dois(), &TERMINAL, "s\nn\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: true,
                flatpak: false
            }
        );
        assert_eq!(r.comandos, vec![pacman_cmd()]);
        assert!(r.saida.contains("Nada foi executado."), "{}", r.saida);
    }

    #[test]
    fn pacman_recusado_ainda_pergunta_do_flatpak() {
        let r = rodar(&os_dois(), &TERMINAL, "n\ns\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: false,
                flatpak: true
            }
        );
        assert_eq!(r.comandos, vec![flatpak_cmd()]);
        assert_eq!(perguntas(&r.saida), 2);
    }

    #[test]
    fn so_flatpak_com_atualizacao_nao_roda_pacman() {
        let r = rodar(&so_flatpak(), &TERMINAL, "s\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: false,
                flatpak: true
            }
        );
        assert_eq!(r.comandos, vec![flatpak_cmd()]);
        assert_eq!(perguntas(&r.saida), 1);
        assert!(r.saida.contains("Comando: flatpak update"), "{}", r.saida);
    }

    #[test]
    fn fonte_pacman_qu_avisa_que_a_lista_pode_estar_velha_e_continua_valendo() {
        let updates = Updates {
            pacman_source: PacmanSource::PacmanQu,
            ..so_pacman()
        };
        let r = rodar(&updates, &TERMINAL, "s\n", false);
        assert!(r.saida.contains("pode estar desatualizado"), "{}", r.saida);
        assert_eq!(r.comandos, vec![pacman_cmd()]);
    }
}
