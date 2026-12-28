//! `nodusctl preset apply`: a primeira operação privilegiada (SECURITY.md §4). Dois passos em
//! sequência, pacman e depois Flatpak. Cada um mostra o comando exato, pede confirmação (padrão N) e
//! só então executa; o `[Y/n]` do pacman e o prompt do Flatpak vêm depois, com as dependências.

use anyhow::{Context, Result, bail};
use nodus_core::history::{ExecResult, Manager, entry_from, entry_from_flatpak};
use nodus_core::preset::{Plan, flatpak_install_command, pacman_install_command};
use nodus_core::runner::RunnerError;
use std::io::{self, BufRead, Write};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    NothingToDo,
    /// Havia o que instalar e todos os passos foram recusados.
    Declined,
    /// Pelo menos um passo foi executado (o outro pode ter sido recusado).
    Executed,
}

/// Pergunta `Executar? [s/N]`. Só `s` ou `sim` (sem diferenciar maiúscula) confirmam; vazio, fim da
/// entrada e qualquer outra coisa são "não".
pub fn confirm(input: &mut impl BufRead, output: &mut impl Write) -> io::Result<bool> {
    write!(output, "Executar? [s/N] ")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let answer = answer.trim().to_lowercase();
    Ok(answer == "s" || answer == "sim")
}

/// Executa o plano em dois passos, pacman e depois Flatpak, cada um com o comando exato e a sua
/// confirmação. Recusar um passo não impede o outro; a falha de um passo interrompe o resto.
/// `interactive`: a entrada é um terminal (sem ele não há confirmação possível, e não existe "sim
/// para tudo"). `flathub` diz se o remote existe e só é consultado se há app Flatpak a instalar; sem
/// ele (ou sem Flatpak) o apply para **antes de qualquer pergunta**, para não instalar o pacman e só
/// então descobrir que o segundo passo é inviável. `exec` recebe o gerenciador e o comando exato;
/// no programa real ele herda o terminal.
pub fn apply(
    plan: &Plan,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    flathub: impl FnOnce() -> Result<bool>,
    mut exec: impl FnMut(Manager, &[String]) -> Result<()>,
) -> Result<Outcome> {
    let flatpak_command = flatpak_install_command(plan);
    if flatpak_command.is_some() {
        if !plan.flatpak_installed {
            bail!(
                "Flatpak não está instalado, e o nodus não o instala: instale-o ou tire os apps Flatpak do preset"
            );
        }
        if !flathub()? {
            bail!(
                "o remote `flathub` não está configurado para o usuário (`flatpak remotes --user`): adicione-o ou tire os apps Flatpak do preset"
            );
        }
    }
    let steps = [
        (Manager::Pacman, pacman_install_command(plan)),
        (Manager::Flatpak, flatpak_command),
    ];
    let mut outcome = Outcome::NothingToDo;
    for (manager, command) in steps {
        let Some(command) = command else { continue };
        writeln!(output, "Comando: {}", command.join(" "))?;
        if !interactive {
            bail!(
                "`preset apply` precisa de terminal interativo para confirmar (não há modo automático)"
            );
        }
        if !confirm(input, output)? {
            writeln!(output, "Nada foi executado.")?;
            if outcome == Outcome::NothingToDo {
                outcome = Outcome::Declined;
            }
            continue;
        }
        exec(manager, &command)?;
        outcome = Outcome::Executed;
    }
    Ok(outcome)
}

/// Plano sem os apps Flatpak a instalar (`--skip-flatpak`), mais a lista do que ficou de fora. Só
/// `flatpak_missing` muda: o pacman, os indisponíveis e a capacidade Flatpak seguem como estavam.
/// Sem apps no plano, o passo Flatpak não existe, então o `apply` nem consulta o `flathub`.
pub fn without_flatpak(plan: &Plan) -> (Plan, Vec<String>) {
    let mut sem = plan.clone();
    let skipped = std::mem::take(&mut sem.flatpak_missing);
    (sem, skipped)
}

#[derive(Debug)]
pub struct Applied {
    pub outcome: Outcome,
    /// O plano recalculado depois do último passo executado; `None` se nada foi executado.
    pub after: Option<Plan>,
    /// Os gerenciadores cujo passo chegou a rodar, na ordem.
    pub executed: Vec<Manager>,
}

/// `apply` mais o registro no histórico: uma entrada por passo executado. Grava quando o comando
/// chegou a rodar, mesmo que tenha falhado (é quando o registro mais importa); não grava em recusa,
/// plano vazio, remote ausente nem sem terminal, porque nada mudou. Também não grava o passo cuja
/// conferência do estado depois falha: o comando rodou, e o erro diz que não houve registro. Essa
/// falha, ou a de gravação, encerra o apply: se foi no pacman e havia passo de Flatpak, o erro diz
/// que ele não foi executado. O mesmo vale quando só o comando do pacman não conclui.
/// `now_unix` é o momento em que o apply começou (antes da confirmação). Com terminal e algo a
/// instalar, o histórico é conferido antes da primeira pergunta, com espaço para todos os passos;
/// se mesmo assim não der para gravar depois, o erro diz o que já aconteceu. A conferência vem
/// antes das recusas do Flatpak em `apply`: com os dois problemas, o erro do histórico aparece
/// primeiro, e a recusa por falta do Flatpak ou do `flathub` deixa o arquivo vazio criado.
#[allow(clippy::too_many_arguments)]
pub fn apply_with_history(
    plan: &Plan,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    flathub: impl FnOnce() -> Result<bool>,
    mut exec: impl FnMut(&[String]) -> Result<()>,
    mut after: impl FnMut() -> Result<Plan>,
    history_path: &Path,
    now_unix: u64,
) -> Result<Applied> {
    // Uma entrada por passo, como se nada tivesse sido instalado: a linha mais longa que cabe gravar.
    let mut expected = Vec::new();
    if let Some(command) = pacman_install_command(plan) {
        let result = crate::history::longest_result();
        expected.push(entry_from(plan, plan, &command, result, now_unix));
    }
    if let Some(command) = flatpak_install_command(plan) {
        let result = crate::history::longest_result();
        expected.push(entry_from_flatpak(plan, plan, &command, result, now_unix));
    }
    if interactive && !expected.is_empty() {
        crate::history::check_before(
            history_path,
            "preset apply",
            &expected,
            "Nada foi executado.",
        )?;
    }

    let mut executed = Vec::new();
    let mut last_after = None;
    let outcome = apply(
        plan,
        interactive,
        input,
        output,
        flathub,
        |manager, command| {
            let run = exec(command);
            let result = match &run {
                Ok(()) => ExecResult::Ok,
                Err(e) => ExecResult::Failed {
                    code: match e.downcast_ref::<RunnerError>() {
                        Some(RunnerError::Failed { code, .. }) => *code,
                        _ => None,
                    },
                },
            };
            let (program, step) = match manager {
                Manager::Pacman => ("sudo`/`pacman", "pacman"),
                Manager::Flatpak => ("flatpak", "Flatpak"),
                Manager::Dotfiles => ("dotfiles", "dotfiles"),
                Manager::Repos => ("git", "git"),
            };
            // O erro daqui encerra o `apply` inteiro: depois do pacman, o Flatpak nem é perguntado.
            let flatpak_left =
                matches!(manager, Manager::Pacman) && flatpak_install_command(plan).is_some();
            let what_happened = match &run {
                Err(e) => format!("o `{program}` não concluiu ({e:#}) e, além disso, não consegui"),
                Ok(()) => "a instalação foi feita, mas não consegui".to_string(),
            };
            let after_plan = after().with_context(|| {
                let not_run = if flatpak_left {
                    " e o passo do Flatpak não foi executado"
                } else {
                    ""
                };
                format!(
                    "{what_happened} conferir o estado depois, então o passo do {step} não foi \
                     registrado no histórico{not_run}"
                )
            })?;
            let entry = match manager {
                Manager::Pacman => entry_from(plan, &after_plan, command, result, now_unix),
                Manager::Flatpak => {
                    entry_from_flatpak(plan, &after_plan, command, result, now_unix)
                }
                // O `apply` só monta passos de pacman e Flatpak; dotfile tem comando próprio.
                Manager::Dotfiles => bail!("o apply não instala dotfiles"),
                Manager::Repos => bail!("o apply não avança repositórios"),
            };
            crate::history::append(history_path, &entry).with_context(|| {
                let not_run = if flatpak_left {
                    " (o passo do Flatpak não foi executado)"
                } else {
                    ""
                };
                format!("{what_happened} gravar o passo do {step} no histórico{not_run}")
            })?;
            executed.push(manager);
            last_after = Some(after_plan);
            run.map_err(|e| {
                if flatpak_left {
                    anyhow::anyhow!(
                        "o `{program}` não concluiu ({e:#}), então o passo do Flatpak não foi executado"
                    )
                } else {
                    e
                }
            })
        },
    )?;
    Ok(Applied {
        outcome,
        after: last_after,
        executed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodus_core::preset::Plan;
    use std::io::Cursor;

    fn plano(pacman: &[&str], flatpak: &[&str]) -> Plan {
        Plan {
            pacman_missing: pacman.iter().map(|s| s.to_string()).collect(),
            pacman_present: 3,
            pacman_unavailable: vec![],
            flatpak_missing: flatpak.iter().map(|s| s.to_string()).collect(),
            flatpak_present: 0,
            flatpak_installed: true,
        }
    }

    type Executado = (Manager, Vec<String>);

    /// Roda `apply` com a entrada dada, `flathub` configurado e um executor falso que só registra o
    /// que receberia. `falha_em`: o passo desse gerenciador termina com erro.
    fn rodar(
        plan: &Plan,
        interactive: bool,
        entrada: &str,
        falha_em: Option<Manager>,
    ) -> (anyhow::Result<Outcome>, String, Vec<Executado>) {
        rodar_com_flathub(plan, interactive, entrada, falha_em, || Ok(true))
    }

    fn rodar_com_flathub(
        plan: &Plan,
        interactive: bool,
        entrada: &str,
        falha_em: Option<Manager>,
        flathub: impl FnOnce() -> anyhow::Result<bool>,
    ) -> (anyhow::Result<Outcome>, String, Vec<Executado>) {
        let mut input = Cursor::new(entrada.as_bytes().to_vec());
        let mut output = Vec::new();
        let mut executados = Vec::new();
        let resultado = apply(
            plan,
            interactive,
            &mut input,
            &mut output,
            flathub,
            |manager, cmd| {
                executados.push((manager, cmd.to_vec()));
                if falha_em == Some(manager) {
                    anyhow::bail!("o comando terminou com erro (código 1)")
                }
                Ok(())
            },
        );
        (resultado, String::from_utf8(output).unwrap(), executados)
    }

    fn cmd_pacman(pacotes: &[&str]) -> Vec<String> {
        let mut c: Vec<String> = ["sudo", "pacman", "-S", "--needed", "--"]
            .map(String::from)
            .to_vec();
        c.extend(pacotes.iter().map(|s| s.to_string()));
        c
    }

    fn cmd_flatpak(apps: &[&str]) -> Vec<String> {
        let mut c: Vec<String> = ["flatpak", "install", "--user", "--", "flathub"]
            .map(String::from)
            .to_vec();
        c.extend(apps.iter().map(|s| s.to_string()));
        c
    }

    // --- confirm ---

    #[test]
    fn so_s_ou_sim_confirmam() {
        for sim in ["s\n", "S\n", "sim\n", "SIM\n", "  s  \n", "s"] {
            let mut out = Vec::new();
            assert!(
                confirm(&mut Cursor::new(sim), &mut out).unwrap(),
                "{sim:?} deveria confirmar"
            );
            assert_eq!(String::from_utf8(out).unwrap(), "Executar? [s/N] ");
        }
    }

    #[test]
    fn qualquer_outra_resposta_e_nao() {
        let recusas = [
            "\n",
            "",
            "n\n",
            "nao\n",
            "y\n",
            "yes\n",
            "sim por favor\n",
            "ss\n",
        ];
        for nao in recusas {
            assert!(
                !confirm(&mut Cursor::new(nao), &mut Vec::new()).unwrap(),
                "{nao:?} não deveria confirmar"
            );
        }
    }

    // --- apply ---

    #[test]
    fn plano_vazio_nao_pergunta_nem_executa_nem_consulta_o_flathub() {
        let (r, out, exec) = rodar_com_flathub(&plano(&[], &[]), true, "s\n", None, || {
            panic!("não há app Flatpak a instalar: o flathub não deveria ser consultado")
        });
        assert_eq!(r.unwrap(), Outcome::NothingToDo);
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"));
    }

    #[test]
    fn so_pacman_executa_o_comando_exato_uma_vez_sem_consultar_o_flathub() {
        let (r, out, exec) =
            rodar_com_flathub(&plano(&["sl", "zsh"], &[]), true, "s\n", None, || {
                panic!("não há app Flatpak a instalar: o flathub não deveria ser consultado")
            });
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl", "zsh"]))]);
        assert_eq!(
            out,
            "Comando: sudo pacman -S --needed -- sl zsh\nExecutar? [s/N] "
        );
    }

    #[test]
    fn indisponiveis_ficam_fora_do_comando_e_o_resto_instala() {
        let mut plan = plano(&["sl"], &[]);
        plan.pacman_unavailable = vec!["brave-bin".into()];
        let (r, out, exec) = rodar(&plan, true, "s\n", None);
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
        assert!(!out.contains("brave-bin"), "{out}");
    }

    #[test]
    fn so_indisponiveis_nao_pergunta_nem_executa() {
        let mut plan = plano(&[], &[]);
        plan.pacman_unavailable = vec!["brave-bin".into()];
        let (r, out, exec) = rodar(&plan, true, "s\n", None);
        assert_eq!(r.unwrap(), Outcome::NothingToDo);
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"), "{out}");
    }

    #[test]
    fn so_flatpak_executa_o_comando_exato_uma_vez() {
        let (r, out, exec) = rodar(
            &plano(&[], &["org.gnome.Calculator", "org.a.B"]),
            true,
            "s\n",
            None,
        );
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(
            exec,
            [(
                Manager::Flatpak,
                cmd_flatpak(&["org.gnome.Calculator", "org.a.B"])
            )]
        );
        assert_eq!(
            out,
            "Comando: flatpak install --user -- flathub org.gnome.Calculator org.a.B\nExecutar? [s/N] "
        );
    }

    #[test]
    fn pacman_e_flatpak_executam_em_sequencia_cada_um_com_a_sua_confirmacao() {
        let (r, out, exec) = rodar(&plano(&["sl"], &["org.a.B"]), true, "s\ns\n", None);
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(
            exec,
            [
                (Manager::Pacman, cmd_pacman(&["sl"])),
                (Manager::Flatpak, cmd_flatpak(&["org.a.B"])),
            ]
        );
        assert_eq!(
            out,
            "Comando: sudo pacman -S --needed -- sl\nExecutar? [s/N] \
             Comando: flatpak install --user -- flathub org.a.B\nExecutar? [s/N] "
        );
    }

    #[test]
    fn recusar_o_pacman_nao_impede_oferecer_o_flatpak() {
        let (r, out, exec) = rodar(&plano(&["sl"], &["org.a.B"]), true, "n\ns\n", None);
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Flatpak, cmd_flatpak(&["org.a.B"]))]);
        assert!(out.contains("Nada foi executado.\n"));
    }

    #[test]
    fn recusar_o_flatpak_depois_de_instalar_o_pacman_conta_como_executado() {
        let (r, _, exec) = rodar(&plano(&["sl"], &["org.a.B"]), true, "s\nn\n", None);
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
    }

    #[test]
    fn recusar_os_dois_nao_executa_nada() {
        let (r, out, exec) = rodar(&plano(&["sl"], &["org.a.B"]), true, "n\nn\n", None);
        assert_eq!(r.unwrap(), Outcome::Declined);
        assert!(exec.is_empty());
        assert!(out.ends_with("Nada foi executado.\n"));
    }

    #[test]
    fn fim_da_entrada_e_recusa() {
        let (r, _, exec) = rodar(&plano(&["sl"], &["org.a.B"]), true, "", None);
        assert_eq!(r.unwrap(), Outcome::Declined);
        assert!(exec.is_empty());
    }

    #[test]
    fn sem_terminal_interativo_e_erro_e_nao_executa() {
        for plan in [
            plano(&["sl"], &[]),
            plano(&[], &["org.a.B"]),
            plano(&["sl"], &["org.a.B"]),
        ] {
            let (r, out, exec) = rodar(&plan, false, "s\ns\n", None);
            let erro = r.unwrap_err().to_string();
            assert!(erro.contains("terminal interativo"), "{erro}");
            assert!(exec.is_empty());
            assert!(!out.contains("Executar?"));
        }
    }

    #[test]
    fn falha_do_pacman_interrompe_e_nao_oferece_o_flatpak() {
        let (r, out, exec) = rodar(
            &plano(&["sl"], &["org.a.B"]),
            true,
            "s\ns\n",
            Some(Manager::Pacman),
        );
        assert!(r.is_err());
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
        assert!(!out.contains("flatpak install"), "{out}");
    }

    #[test]
    fn falha_do_flatpak_vira_erro_depois_de_instalar_o_pacman() {
        let (r, _, exec) = rodar(
            &plano(&["sl"], &["org.a.B"]),
            true,
            "s\ns\n",
            Some(Manager::Flatpak),
        );
        assert!(r.is_err());
        assert_eq!(exec.len(), 2);
    }

    #[test]
    fn sem_o_remote_flathub_para_antes_de_qualquer_pergunta() {
        // Mesmo com pacman faltando: nada pode ser instalado se o passo Flatpak já se sabe inviável.
        let (r, out, exec) =
            rodar_com_flathub(&plano(&["sl"], &["org.a.B"]), true, "s\ns\n", None, || {
                Ok(false)
            });
        let erro = r.unwrap_err().to_string();
        assert!(erro.contains("flathub"), "{erro}");
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"), "{out}");
    }

    #[test]
    fn falha_ao_consultar_o_flathub_vira_erro_sem_executar() {
        let (r, out, exec) =
            rodar_com_flathub(&plano(&["sl"], &["org.a.B"]), true, "s\ns\n", None, || {
                anyhow::bail!("não consegui listar os remotes")
            });
        assert!(r.is_err());
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"), "{out}");
    }

    #[test]
    fn flatpak_nao_instalado_com_app_no_preset_e_erro_claro_sem_consultar_o_flathub() {
        let mut plan = plano(&["sl"], &["org.a.B"]);
        plan.flatpak_installed = false;
        let (r, out, exec) = rodar_com_flathub(&plan, true, "s\ns\n", None, || {
            panic!("sem Flatpak instalado não há o que consultar")
        });
        let erro = r.unwrap_err().to_string();
        assert!(erro.contains("Flatpak não está instalado"), "{erro}");
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"), "{out}");
    }

    #[test]
    fn flatpak_nao_instalado_sem_app_flatpak_no_preset_nao_atrapalha_o_pacman() {
        let mut plan = plano(&["sl"], &[]);
        plan.flatpak_installed = false;
        let (r, _, exec) = rodar(&plan, true, "s\n", None);
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
    }

    // --- --skip-flatpak: `without_flatpak` tira os apps Flatpak do plano antes do `apply` ---

    #[test]
    fn without_flatpak_zera_so_os_apps_e_devolve_os_pulados() {
        let mut original = plano(&["sl", "vim"], &["org.a.B", "org.c.D"]);
        original.flatpak_present = 2;
        original.pacman_unavailable = vec!["brave-bin".into()];
        let (plano_novo, pulados) = without_flatpak(&original);
        assert_eq!(pulados, ["org.a.B", "org.c.D"]);
        assert!(plano_novo.flatpak_missing.is_empty());
        assert_eq!(plano_novo.pacman_missing, original.pacman_missing);
        assert_eq!(plano_novo.pacman_present, 3);
        assert_eq!(plano_novo.pacman_unavailable, ["brave-bin"]);
        assert_eq!(plano_novo.flatpak_present, 2);
        assert_eq!(plano_novo.flatpak_installed, original.flatpak_installed);
    }

    #[test]
    fn sem_flatpak_a_flag_aplica_so_o_pacman_sem_consultar_o_flathub() {
        let mut original = plano(&["sl"], &["org.a.B"]);
        original.flatpak_installed = false;
        let (plano_novo, _) = without_flatpak(&original);
        let (r, out, exec) = rodar_com_flathub(&plano_novo, true, "s\n", None, || {
            panic!("com a flag não há app Flatpak a instalar, então não consulta o flathub")
        });
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
        assert!(!out.contains("flatpak install"), "{out}");
    }

    #[test]
    fn com_flatpak_instalado_a_flag_nao_oferece_o_passo_flatpak() {
        let (plano_novo, pulados) = without_flatpak(&plano(&["sl"], &["org.a.B"]));
        assert_eq!(pulados, ["org.a.B"]);
        let (r, out, exec) = rodar_com_flathub(&plano_novo, true, "s\ns\n", None, || {
            panic!("não consulta o flathub")
        });
        assert_eq!(r.unwrap(), Outcome::Executed);
        assert_eq!(exec, [(Manager::Pacman, cmd_pacman(&["sl"]))]);
        assert_eq!(out.matches("Executar?").count(), 1, "{out}");
    }

    #[test]
    fn preset_so_com_flatpak_e_a_flag_nao_faz_nada() {
        let (plano_novo, pulados) = without_flatpak(&plano(&[], &["org.a.B"]));
        assert_eq!(pulados, ["org.a.B"]);
        let (r, out, exec) = rodar(&plano_novo, true, "s\n", None);
        assert_eq!(r.unwrap(), Outcome::NothingToDo);
        assert!(exec.is_empty());
        assert!(!out.contains("Executar?"), "{out}");
    }

    // --- apply_with_history: registra o que de fato foi executado (SECURITY.md T5) ---

    use crate::testutil::{
        RespondeEEstraga, TmpDir, bytes_das_linhas, confere_recusa, historico_com_espaco,
        historico_impossivel, linhas_depois_do_enchimento, recusa_pelo_teto,
    };
    use nodus_core::history::{ExecResult, HistoryEntry, Manager};
    use nodus_core::runner::RunnerError;
    use std::cell::Cell;

    const AGORA: u64 = 1_794_626_444;

    /// Roda `apply_with_history` com executor e "Depois" falsos. Devolve o resultado, quantas vezes o
    /// executor e o "Depois" foram chamados, e o histórico gravado. `exec_falha`: o primeiro
    /// comando executado falha com esse erro (nos testes só com pacman, é o do pacman).
    fn rodar_com_historico(
        plan: &Plan,
        interactive: bool,
        entrada: &str,
        exec_falha: Option<anyhow::Error>,
        depois: Plan,
    ) -> (anyhow::Result<Applied>, usize, usize, Vec<HistoryEntry>) {
        let falha = exec_falha.map(|e| (Manager::Pacman, e));
        rodar_em_sequencia(plan, interactive, entrada, falha, vec![depois])
    }

    /// Como `rodar_com_historico`, para planos com os dois gerenciadores. `falha`: o passo desse
    /// gerenciador termina com esse erro. `depois`: o plano que cada conferência devolve, em ordem
    /// (a última é repetida se faltar).
    fn rodar_em_sequencia(
        plan: &Plan,
        interactive: bool,
        entrada: &str,
        falha: Option<(Manager, anyhow::Error)>,
        depois: Vec<Plan>,
    ) -> (anyhow::Result<Applied>, usize, usize, Vec<HistoryEntry>) {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let (r, execs, depois_chamado) = chamar(plan, interactive, entrada, falha, depois, &path);
        let gravado = crate::history::read(&path).unwrap();
        (r, execs, depois_chamado, gravado)
    }

    fn chamar(
        plan: &Plan,
        interactive: bool,
        entrada: &str,
        falha: Option<(Manager, anyhow::Error)>,
        depois: Vec<Plan>,
        path: &std::path::Path,
    ) -> (anyhow::Result<Applied>, usize, usize) {
        let mut input = Cursor::new(entrada.as_bytes().to_vec());
        let mut output = Vec::new();
        let execs = Cell::new(0);
        let depois_chamado = Cell::new(0);
        let mut falha = falha;
        let r = apply_with_history(
            plan,
            interactive,
            &mut input,
            &mut output,
            || Ok(true),
            |command| {
                execs.set(execs.get() + 1);
                let manager = if command[0] == "flatpak" {
                    Manager::Flatpak
                } else {
                    Manager::Pacman
                };
                match falha.take_if(|(m, _)| *m == manager) {
                    Some((_, e)) => Err(e),
                    None => Ok(()),
                }
            },
            || {
                let i = depois_chamado.get();
                depois_chamado.set(i + 1);
                Ok(depois[i.min(depois.len() - 1)].clone())
            },
            path,
            AGORA,
        );
        (r, execs.get(), depois_chamado.get())
    }

    #[test]
    fn dois_passos_gravam_uma_entrada_por_gerenciador_na_ordem() {
        let (r, execs, depois_chamado, hist) = rodar_em_sequencia(
            &plano(&["sl"], &["org.gnome.Calculator"]),
            true,
            "s\ns\n",
            None,
            // Depois do pacman o Flatpak ainda falta; depois do Flatpak, nada falta.
            vec![plano(&[], &["org.gnome.Calculator"]), plano(&[], &[])],
        );
        let aplicado = r.unwrap();
        assert_eq!(aplicado.outcome, Outcome::Executed);
        assert_eq!(aplicado.executed, [Manager::Pacman, Manager::Flatpak]);
        assert_eq!(aplicado.after, Some(plano(&[], &[])));
        assert_eq!((execs, depois_chamado), (2, 2));
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].manager, Manager::Pacman);
        assert_eq!(hist[0].requested, ["sl"]);
        assert_eq!(hist[0].installed, ["sl"]);
        assert_eq!(hist[1].manager, Manager::Flatpak);
        assert_eq!(hist[1].requested, ["org.gnome.Calculator"]);
        assert_eq!(hist[1].installed, ["org.gnome.Calculator"]);
        assert!(hist[1].still_missing.is_empty());
        assert_eq!(hist[1].result, ExecResult::Ok);
        assert_eq!(
            hist[1].command,
            [
                "flatpak",
                "install",
                "--user",
                "--",
                "flathub",
                "org.gnome.Calculator"
            ]
        );
        assert_eq!(hist[1].at_unix, AGORA);
    }

    #[test]
    fn historico_registra_so_os_instalaveis_e_nao_os_indisponiveis() {
        let mut plan = plano(&["sl"], &[]);
        plan.pacman_unavailable = vec!["brave-bin".into()];
        let (r, _, _, hist) = rodar_em_sequencia(&plan, true, "s\n", None, vec![plano(&[], &[])]);
        r.unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].requested, ["sl"]);
        assert_eq!(hist[0].installed, ["sl"]);
        assert!(!hist[0].command.iter().any(|a| a == "brave-bin"));
    }

    #[test]
    fn so_flatpak_grava_uma_entrada_flatpak() {
        let (r, _, _, hist) = rodar_em_sequencia(
            &plano(&[], &["org.a.B"]),
            true,
            "s\n",
            None,
            vec![plano(&[], &[])],
        );
        assert_eq!(r.unwrap().executed, [Manager::Flatpak]);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].manager, Manager::Flatpak);
    }

    #[test]
    fn falha_do_flatpak_grava_a_entrada_com_o_codigo_e_propaga_o_erro() {
        let falha = anyhow::Error::from(RunnerError::Failed {
            program: "flatpak".into(),
            code: Some(1),
        });
        let (r, execs, _, hist) = rodar_em_sequencia(
            &plano(&[], &["org.a.B"]),
            true,
            "s\n",
            Some((Manager::Flatpak, falha)),
            vec![plano(&[], &["org.a.B"])],
        );
        assert!(r.is_err());
        assert_eq!(execs, 1);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].manager, Manager::Flatpak);
        assert_eq!(hist[0].result, ExecResult::Failed { code: Some(1) });
        assert_eq!(hist[0].still_missing, ["org.a.B"]);
        assert!(hist[0].installed.is_empty());
    }

    /// O erro de um `apply` em que o comando de `quem` falha e o histórico é gravado.
    fn erro_do_comando(plan: &Plan, quem: Manager, programa: &str) -> String {
        let falha = anyhow::Error::from(RunnerError::Failed {
            program: programa.into(),
            code: Some(1),
        });
        let (r, ..) = rodar_em_sequencia(
            plan,
            true,
            "s\ns\n",
            Some((quem, falha)),
            vec![plan.clone()],
        );
        format!("{:#}", r.unwrap_err())
    }

    #[test]
    fn comando_do_pacman_que_falha_com_flatpak_no_plano_diz_que_o_flatpak_nao_rodou() {
        let plan = plano(&["sl"], &["org.a.B"]);
        assert_eq!(
            erro_do_comando(&plan, Manager::Pacman, "sudo"),
            "o `sudo`/`pacman` não concluiu (`sudo` terminou com erro (código 1)), então o passo do Flatpak não foi executado"
        );
        for (falha, causa) in [
            (
                RunnerError::Failed {
                    program: "sudo".into(),
                    code: None,
                },
                "`sudo` terminou com erro (encerrado por sinal)",
            ),
            (
                RunnerError::NotFound {
                    program: "sudo".into(),
                },
                "`sudo` não encontrado",
            ),
        ] {
            let (r, ..) = rodar_em_sequencia(
                &plan,
                true,
                "s\ns\n",
                Some((Manager::Pacman, falha.into())),
                vec![plan.clone()],
            );
            assert_eq!(
                format!("{:#}", r.unwrap_err()),
                format!(
                    "o `sudo`/`pacman` não concluiu ({causa}), então o passo do Flatpak não foi executado"
                )
            );
        }
    }

    #[test]
    fn comando_que_falha_sem_passo_por_rodar_mantem_o_erro_do_comando() {
        assert_eq!(
            erro_do_comando(&plano(&["sl"], &[]), Manager::Pacman, "sudo"),
            "`sudo` terminou com erro (código 1)"
        );
        assert_eq!(
            erro_do_comando(&plano(&["sl"], &["org.a.B"]), Manager::Flatpak, "flatpak"),
            "`flatpak` terminou com erro (código 1)"
        );
    }

    #[test]
    fn falha_do_pacman_grava_so_a_entrada_do_pacman() {
        let falha = anyhow::Error::from(RunnerError::Failed {
            program: "sudo".into(),
            code: Some(1),
        });
        let (r, execs, _, hist) = rodar_em_sequencia(
            &plano(&["sl"], &["org.a.B"]),
            true,
            "s\ns\n",
            Some((Manager::Pacman, falha)),
            vec![plano(&["sl"], &["org.a.B"])],
        );
        assert!(r.is_err());
        assert_eq!(execs, 1);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].manager, Manager::Pacman);
    }

    #[test]
    fn recusar_um_passo_nao_grava_entrada_dele() {
        let (r, execs, depois_chamado, hist) = rodar_em_sequencia(
            &plano(&["sl"], &["org.a.B"]),
            true,
            "n\ns\n",
            None,
            vec![plano(&["sl"], &[])],
        );
        assert_eq!(r.unwrap().executed, [Manager::Flatpak]);
        assert_eq!((execs, depois_chamado), (1, 1));
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].manager, Manager::Flatpak);
    }

    #[test]
    fn sem_flathub_nao_grava_nada() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let mut output = Vec::new();
        let r = apply_with_history(
            &plano(&["sl"], &["org.a.B"]),
            true,
            &mut Cursor::new(b"s\ns\n".to_vec()),
            &mut output,
            || Ok(false),
            |_| panic!("nada deveria ser executado"),
            || panic!("nada deveria ser conferido"),
            &path,
            AGORA,
        );
        assert!(r.is_err());
        assert!(crate::history::read(&path).unwrap().is_empty());
    }

    #[test]
    fn grava_em_sucesso_com_o_estado_de_depois() {
        let (r, execs, depois_chamado, hist) = rodar_com_historico(
            &plano(&["sl", "cowsay"], &[]),
            true,
            "s\n",
            None,
            plano(&[], &[]),
        );
        let aplicado = r.unwrap();
        assert_eq!(aplicado.outcome, Outcome::Executed);
        assert_eq!(aplicado.after, Some(plano(&[], &[])));
        assert_eq!((execs, depois_chamado), (1, 1));
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].at_unix, AGORA);
        assert_eq!(hist[0].requested, ["sl", "cowsay"]);
        assert_eq!(hist[0].installed, ["sl", "cowsay"]);
        assert!(hist[0].still_missing.is_empty());
        assert_eq!(hist[0].result, ExecResult::Ok);
        assert_eq!(
            hist[0].command,
            ["sudo", "pacman", "-S", "--needed", "--", "sl", "cowsay"]
        );
    }

    #[test]
    fn grava_em_falha_do_pacman_e_propaga_o_erro() {
        let falha = anyhow::Error::from(RunnerError::Failed {
            program: "sudo".into(),
            code: Some(1),
        });
        let (r, execs, _, hist) = rodar_com_historico(
            &plano(&["sl"], &[]),
            true,
            "s\n",
            Some(falha),
            plano(&["sl"], &[]),
        );
        assert!(r.is_err());
        assert_eq!(execs, 1);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].result, ExecResult::Failed { code: Some(1) });
        assert_eq!(hist[0].still_missing, ["sl"]);
        assert!(hist[0].installed.is_empty());
    }

    #[test]
    fn falha_sem_codigo_de_saida_grava_code_nenhum() {
        let (r, _, _, hist) = rodar_com_historico(
            &plano(&["sl"], &[]),
            true,
            "s\n",
            Some(anyhow::anyhow!("não consegui iniciar `sudo`")),
            plano(&["sl"], &[]),
        );
        assert!(r.is_err());
        assert_eq!(hist[0].result, ExecResult::Failed { code: None });
    }

    /// O passo termina com `falha` (ou dá certo) e o que vem depois dele falha: a gravação do
    /// histórico se `quebra_historico`, a conferência do estado se não.
    fn erro_depois_do_passo(
        plan: &Plan,
        falha: Option<RunnerError>,
        quebra_historico: bool,
        path: &std::path::Path,
    ) -> String {
        let mut output = Vec::new();
        let r = apply_with_history(
            plan,
            true,
            &mut Cursor::new(b"s\n".to_vec()),
            &mut output,
            || Ok(true),
            |_| {
                if quebra_historico {
                    crate::testutil::quebrar_historico(path);
                }
                match &falha {
                    Some(e) => Err(e.clone().into()),
                    None => Ok(()),
                }
            },
            || {
                if quebra_historico {
                    Ok(plan.clone())
                } else {
                    Err(anyhow::anyhow!("a leitura falhou"))
                }
            },
            path,
            AGORA,
        );
        format!("{:#}", r.err().unwrap())
    }

    #[test]
    fn passo_que_falha_sem_conferir_o_estado_diz_por_que_o_comando_falhou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let falha = RunnerError::Failed {
            program: "sudo".into(),
            code: Some(1),
        };
        assert_eq!(
            erro_depois_do_passo(&plano(&["sl"], &[]), Some(falha), false, &path),
            "o `sudo`/`pacman` não concluiu (`sudo` terminou com erro (código 1)) e, além disso, não consegui conferir o estado depois, então o passo do pacman não foi registrado no histórico: a leitura falhou"
        );
        assert!(crate::history::read(&path).unwrap().is_empty());
    }

    #[test]
    fn passo_que_nem_inicia_sem_gravar_o_historico_diz_por_que_o_comando_falhou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let falha = RunnerError::NotFound {
            program: "flatpak".into(),
        };
        assert_eq!(
            erro_depois_do_passo(&plano(&[], &["org.a.B"]), Some(falha), true, &path),
            format!(
                "o `flatpak` não concluiu (`flatpak` não encontrado) e, além disso, não consegui gravar o passo do Flatpak no histórico: {} não é um arquivo comum",
                path.display()
            )
        );
    }

    #[test]
    fn passo_que_deu_certo_sem_conferir_o_estado_diz_que_a_instalacao_foi_feita() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        assert_eq!(
            erro_depois_do_passo(&plano(&["sl"], &[]), None, false, &path),
            "a instalação foi feita, mas não consegui conferir o estado depois, então o passo do pacman não foi registrado no histórico: a leitura falhou"
        );
        assert!(crate::history::read(&path).unwrap().is_empty());
    }

    #[test]
    fn falha_na_conferencia_do_segundo_passo_mantem_o_primeiro_no_historico() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let plan = plano(&["sl"], &["org.a.B"]);
        let mut conferencias = 0;
        let r = apply_with_history(
            &plan,
            true,
            &mut Cursor::new(b"s\ns\n".to_vec()),
            &mut Vec::new(),
            || Ok(true),
            |_| Ok(()),
            || {
                conferencias += 1;
                if conferencias == 1 {
                    Ok(plano(&[], &["org.a.B"]))
                } else {
                    Err(anyhow::anyhow!("a leitura falhou"))
                }
            },
            &path,
            AGORA,
        );
        assert_eq!(
            format!("{:#}", r.err().unwrap()),
            "a instalação foi feita, mas não consegui conferir o estado depois, então o passo do Flatpak não foi registrado no histórico: a leitura falhou"
        );
        let gravado = crate::history::read(&path).unwrap();
        assert_eq!(gravado.len(), 1);
        assert_eq!(gravado[0].installed, ["sl"]);
    }

    #[test]
    fn conferencia_que_falha_no_pacman_diz_que_o_flatpak_nao_rodou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let execs = Cell::new(0);
        let r = apply_with_history(
            &plano(&["sl"], &["org.a.B"]),
            true,
            &mut Cursor::new(b"s\ns\n".to_vec()),
            &mut Vec::new(),
            || Ok(true),
            |_| {
                execs.set(execs.get() + 1);
                Ok(())
            },
            || Err(anyhow::anyhow!("a leitura falhou")),
            &path,
            AGORA,
        );
        assert_eq!(
            format!("{:#}", r.err().unwrap()),
            "a instalação foi feita, mas não consegui conferir o estado depois, então o passo do pacman não foi registrado no histórico e o passo do Flatpak não foi executado: a leitura falhou"
        );
        assert_eq!(execs.get(), 1);
        assert!(crate::history::read(&path).unwrap().is_empty());
    }

    #[test]
    fn gravacao_que_falha_no_pacman_diz_que_o_flatpak_nao_rodou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let plan = plano(&["sl"], &["org.a.B"]);
        let execs = Cell::new(0);
        let r = apply_with_history(
            &plan,
            true,
            &mut Cursor::new(b"s\ns\n".to_vec()),
            &mut Vec::new(),
            || Ok(true),
            |_| {
                execs.set(execs.get() + 1);
                crate::testutil::quebrar_historico(&path);
                Ok(())
            },
            || Ok(plan.clone()),
            &path,
            AGORA,
        );
        assert_eq!(
            format!("{:#}", r.err().unwrap()),
            format!(
                "a instalação foi feita, mas não consegui gravar o passo do pacman no histórico (o passo do Flatpak não foi executado): {} não é um arquivo comum",
                path.display()
            )
        );
        assert_eq!(execs.get(), 1);
    }

    #[test]
    fn pacman_que_falha_sem_conferir_o_estado_tambem_diz_que_o_flatpak_nao_rodou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let falha = RunnerError::Failed {
            program: "sudo".into(),
            code: Some(1),
        };
        assert_eq!(
            erro_depois_do_passo(&plano(&["sl"], &["org.a.B"]), Some(falha), false, &path),
            "o `sudo`/`pacman` não concluiu (`sudo` terminou com erro (código 1)) e, além disso, não consegui conferir o estado depois, então o passo do pacman não foi registrado no histórico e o passo do Flatpak não foi executado: a leitura falhou"
        );
    }

    #[test]
    fn pacman_que_falha_sem_gravar_o_historico_tambem_diz_que_o_flatpak_nao_rodou() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let falha = RunnerError::Failed {
            program: "sudo".into(),
            code: Some(1),
        };
        assert_eq!(
            erro_depois_do_passo(&plano(&["sl"], &["org.a.B"]), Some(falha), true, &path),
            format!(
                "o `sudo`/`pacman` não concluiu (`sudo` terminou com erro (código 1)) e, além disso, não consegui gravar o passo do pacman no histórico (o passo do Flatpak não foi executado): {} não é um arquivo comum",
                path.display()
            )
        );
    }

    #[test]
    fn nao_grava_na_recusa_nem_consulta_o_depois() {
        let (r, execs, depois_chamado, hist) =
            rodar_com_historico(&plano(&["sl"], &[]), true, "n\n", None, plano(&[], &[]));
        assert_eq!(r.unwrap().outcome, Outcome::Declined);
        assert_eq!((execs, depois_chamado), (0, 0));
        assert!(hist.is_empty());
    }

    #[test]
    fn nao_grava_com_plano_vazio() {
        let (r, execs, depois_chamado, hist) =
            rodar_com_historico(&plano(&[], &[]), true, "s\n", None, plano(&[], &[]));
        assert_eq!(r.unwrap().outcome, Outcome::NothingToDo);
        assert_eq!((execs, depois_chamado), (0, 0));
        assert!(hist.is_empty());
    }

    #[test]
    fn nao_grava_sem_terminal() {
        let (r, execs, _, hist) =
            rodar_com_historico(&plano(&["sl"], &[]), false, "s\n", None, plano(&[], &[]));
        assert!(r.is_err());
        assert_eq!(execs, 0);
        assert!(hist.is_empty());
    }

    #[test]
    fn falha_ao_gravar_avisa_que_a_instalacao_aconteceu() {
        // O histórico estraga depois da checagem, na hora da resposta.
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let execs = Cell::new(0);
        let r = apply_with_history(
            &plano(&["sl"], &[]),
            true,
            &mut RespondeEEstraga::novo("s\n", &path),
            &mut Vec::new(),
            || Ok(true),
            |_| {
                execs.set(execs.get() + 1);
                Ok(())
            },
            || Ok(plano(&[], &[])),
            &path,
            AGORA,
        );
        assert_eq!(execs.get(), 1);
        let erro = format!("{:#}", r.unwrap_err());
        assert!(erro.contains("instalação foi feita"), "{erro}");
        assert!(erro.contains("o passo do pacman no histórico: "), "{erro}");
    }

    // --- o histórico é conferido antes da pergunta (P-26) ---

    /// Roda o `preset apply` contra um histórico já preparado. Devolve o resultado, quantos
    /// comandos rodaram e o texto mostrado.
    fn aplicar_com(
        plan: &Plan,
        path: &std::path::Path,
    ) -> (anyhow::Result<Applied>, usize, String) {
        let execs = Cell::new(0);
        let mut output = Vec::new();
        let r = apply_with_history(
            plan,
            true,
            &mut Cursor::new(b"s\ns\n".to_vec()),
            &mut output,
            || Ok(true),
            |_| {
                execs.set(execs.get() + 1);
                Ok(())
            },
            || Ok(plano(&[], &[])),
            path,
            AGORA,
        );
        (r, execs.get(), String::from_utf8(output).unwrap())
    }

    /// As duas linhas mais longas que o plano com os dois passos pode gravar: nada instalado e o
    /// código de saída mais comprido.
    fn pior_caso_dos_dois_passos(plan: &Plan) -> u64 {
        let falhou = ExecResult::Failed {
            code: Some(i32::MIN),
        };
        let pacman = pacman_install_command(plan).unwrap();
        let flatpak = flatpak_install_command(plan).unwrap();
        bytes_das_linhas(&[
            entry_from(plan, plan, &pacman, falhou.clone(), AGORA),
            entry_from_flatpak(plan, plan, &flatpak, falhou, AGORA),
        ])
    }

    #[test]
    fn historico_que_nao_grava_recusa_antes_da_pergunta_e_nada_roda() {
        let tmp = TmpDir::novo();
        let path = historico_impossivel(tmp.path());
        let (r, execs, saida) = aplicar_com(&plano(&["sl"], &[]), &path);
        assert_eq!(execs, 0);
        confere_recusa(
            &format!("{:#}", r.unwrap_err()),
            "preset apply",
            "Nada foi executado.",
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn sem_terminal_e_sem_nada_a_instalar_nao_dependem_do_historico() {
        let tmp = TmpDir::novo();
        let path = historico_impossivel(tmp.path());

        let (r, execs, _) = chamar(&plano(&["sl"], &[]), false, "", None, vec![], &path);
        let erro = format!("{:#}", r.unwrap_err());
        assert!(erro.contains("terminal interativo"), "{erro}");
        assert_eq!(execs, 0);

        let (r, execs, _) = chamar(&plano(&[], &[]), true, "", None, vec![], &path);
        assert_eq!(r.unwrap().outcome, Outcome::NothingToDo);
        assert_eq!(execs, 0);
    }

    #[test]
    fn falta_um_byte_para_os_dois_passos_recusa_antes_do_primeiro() {
        let plan = plano(&["sl"], &["org.a.B"]);
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        historico_com_espaco(&path, pior_caso_dos_dois_passos(&plan) - 1);
        let (r, execs, saida) = aplicar_com(&plan, &path);
        assert_eq!(execs, 0);
        assert_eq!(
            format!("{:#}", r.unwrap_err()),
            recusa_pelo_teto("preset apply", &path, "Nada foi executado.")
        );
        assert!(!saida.contains("Executar?"), "{saida}");
    }

    #[test]
    fn espaco_exato_para_os_dois_passos_roda_e_grava() {
        let plan = plano(&["sl"], &["org.a.B"]);
        let livre = pior_caso_dos_dois_passos(&plan);
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        historico_com_espaco(&path, livre);
        let (r, execs, _) = aplicar_com(&plan, &path);
        r.unwrap();
        assert_eq!(execs, 2);
        assert_eq!(linhas_depois_do_enchimento(&path, livre).len(), 2);
    }
}
