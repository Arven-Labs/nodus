//! `nodusctl updates apply` (ADR 0037): mostra o que há para atualizar, pede uma confirmação por
//! passo e roda `sudo pacman -Syu` e, se houver, `flatpak update`. O nodus não escolhe pacotes, não
//! passa `--noconfirm`; o `[Y/n]` do pacman é a lista autoritativa. Cada passo que rodou grava uma
//! entrada v6 no histórico (plano e resultado, ADR 0037 decisão 8); o nodus não confere o que o
//! `-Syu` instalou de fato.

use anyhow::{Result, anyhow, bail};
use nodus_core::history::{
    ExecResult, HistoryEntry, MAX_UPDATE_NAMES, Manager, UPDATE_FLATPAK_COMMAND,
    UPDATE_PACMAN_COMMAND, entry_from_update, parse_line, to_line, update_names_for_history,
};
use nodus_core::runner::RunnerError;
use nodus_core::updates::{PacmanSource, Updates};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Tudo o que o `apply` precisa saber, já resolvido pelo `main`.
pub struct Request {
    /// A entrada é um terminal: sem ele não há confirmação possível.
    pub interactive: bool,
    /// Só mostra o plano em JSON; não pergunta nem executa.
    pub json: bool,
    /// Hora da execução, em segundos desde 1970 (UTC), para a entrada do histórico.
    pub now_unix: u64,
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

/// Mostra o plano e, com terminal, pergunta e roda um passo por vez: pacman, depois Flatpak. Recusar
/// um passo não impede o outro; a falha do pacman interrompe tudo (o Flatpak nem é perguntado).
/// `resolve_history` só é chamado depois do `--json`, do "nada a atualizar" e da recusa sem
/// terminal: nada disso grava histórico e não depende de onde ele mora (P-26 S5). `exec` recebe o
/// comando exato; no programa real ele herda o terminal.
pub fn run(
    updates: &Updates,
    req: &Request,
    input: &mut impl BufRead,
    output: &mut impl Write,
    resolve_history: impl FnOnce() -> Result<PathBuf>,
    mut exec: impl FnMut(&[String]) -> Result<(), RunnerError>,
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
    let history_path = resolve_history()?;
    // Descobre agora, antes de qualquer pergunta, o que a gravação descobriria depois de o sistema
    // já ter mudado (permissão larga, symlink, pasta sem escrita, teto de 8 MiB). A reserva é o
    // tamanho máximo que cada passo pode gravar em `append` (linha v6 + `\n`, no pior resultado).
    let pacman_names: Vec<String> = updates.pacman.iter().map(|p| p.name.clone()).collect();
    let flatpak_names: Vec<String> = updates
        .flatpak
        .iter()
        .flatten()
        .map(|app| app.application.clone())
        .collect();
    let reserva = reserva_do_passo(
        Manager::Pacman,
        &update_names_for_history(Manager::Pacman, &pacman_names).0,
        &UPDATE_PACMAN_COMMAND,
        req.now_unix,
    ) + reserva_do_passo(
        Manager::Flatpak,
        &update_names_for_history(Manager::Flatpak, &flatpak_names).0,
        &UPDATE_FLATPAK_COMMAND,
        req.now_unix,
    );
    crate::history::check_writable(&history_path, reserva).map_err(|erro| {
        anyhow!(
            "`updates apply` registra cada passo no histórico e ele não pode ser gravado: {erro:#}. Nada foi executado."
        )
    })?;
    writeln!(
        output,
        "O nodus registra cada passo executado no histórico (`nodusctl history`) e não desfaz atualização."
    )?;
    let mut pacman_ran = false;
    let mut flatpak_ran = false;
    if pacman_pending {
        writeln!(output, "Comando: {}", UPDATE_PACMAN_COMMAND.join(" "))?;
        let planned = names_for_history(output, Manager::Pacman, &pacman_names)?;
        if crate::apply::confirm(input, output)? {
            let flatpak_nota = if flatpak_pending {
                " O Flatpak não foi tocado."
            } else {
                ""
            };
            run_step(
                req,
                &history_path,
                Manager::Pacman,
                planned,
                &UPDATE_PACMAN_COMMAND,
                flatpak_nota,
                &mut exec,
            )?;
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
        writeln!(output, "Comando: {}", UPDATE_FLATPAK_COMMAND.join(" "))?;
        let planned = names_for_history(output, Manager::Flatpak, &flatpak_names)?;
        if crate::apply::confirm(input, output)? {
            let pacman_nota = if pacman_ran {
                " O pacman já foi atualizado."
            } else {
                ""
            };
            run_step(
                req,
                &history_path,
                Manager::Flatpak,
                planned,
                &UPDATE_FLATPAK_COMMAND,
                pacman_nota,
                &mut exec,
            )?;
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

/// Tamanho máximo em bytes (linha + `\n`) que a entrada v6 do passo pode ocupar: usa os nomes que
/// `update_names_for_history` vai guardar e o pior resultado possível (falha com `i32::MIN`, o
/// código mais longo). Serve para a pré-checagem do teto de 8 MiB antes de executar; o `append`
/// depois do comando nunca precisa de mais do que isso.
fn reserva_do_passo(manager: Manager, planned: &[String], command: &[&str], now_unix: u64) -> u64 {
    if planned.is_empty() {
        return 0;
    }
    let command: Vec<String> = command.iter().map(|part| (*part).to_string()).collect();
    let resultados = [
        ExecResult::Ok,
        ExecResult::Failed { code: None },
        ExecResult::Failed {
            code: Some(i32::MIN),
        },
    ];
    resultados
        .iter()
        .map(|resultado| {
            let entry = entry_from_update(manager, planned, &command, resultado.clone(), now_unix);
            to_line(&entry).len() as u64 + 1
        })
        .max()
        .unwrap_or(0)
}

/// Os nomes do plano que a entrada v6 do passo vai guardar (os que a leitura estrita aceita, até
/// `MAX_UPDATE_NAMES`). Avisa, antes da pergunta, quando algum fica de fora: a atualização em si
/// não muda, só o que o histórico lista. Lista vazia quer dizer que o passo não será gravado.
fn names_for_history(
    output: &mut impl Write,
    manager: Manager,
    names: &[String],
) -> Result<Vec<String>> {
    let (kept, omitted) = update_names_for_history(manager, names);
    if kept.is_empty() {
        writeln!(
            output,
            "Aviso: nenhum nome do plano pode ser registrado no histórico (a regra de nomes não os aceita); este passo não será gravado."
        )?;
    } else if omitted > 0 {
        writeln!(
            output,
            "Aviso: {omitted} de {} nomes do plano não entram no histórico (a entrada guarda no máximo {MAX_UPDATE_NAMES} nomes, só os que a regra de nomes aceita); a atualização em si não muda.",
            names.len()
        )?;
    }
    Ok(kept)
}

/// Roda um passo e grava a entrada v6 dele, com sucesso ou não, se houver nome a registrar
/// (`planned` vazio: nada é gravado, e o aviso já foi dado). A entrada passa por `parse_line` antes
/// de ir ao arquivo, como rede de segurança: uma linha que a leitura estrita recusaria deixaria o
/// `history` inteiro ilegível. `nota` fecha a mensagem de erro (o que o outro passo deixou de fazer
/// ou já tinha feito).
fn run_step(
    req: &Request,
    history_path: &Path,
    manager: Manager,
    planned: Vec<String>,
    command: &[&str],
    nota: &str,
    exec: &mut impl FnMut(&[String]) -> Result<(), RunnerError>,
) -> Result<()> {
    let command_text = command.join(" ");
    let ran = exec(&owned(command));
    let result = match &ran {
        Ok(()) => ExecResult::Ok,
        Err(RunnerError::Failed { code, .. }) => ExecResult::Failed { code: *code },
        Err(_) => ExecResult::Failed { code: None },
    };
    let recorded = if planned.is_empty() {
        Ok(())
    } else {
        let entry = entry_from_update(manager, &planned, &owned(command), result, req.now_unix);
        record(history_path, &entry)
    };
    match (ran, recorded) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(erro)) => Err(anyhow!(
            "`{command_text}` rodou, mas não consegui gravar o histórico: {erro:#}.{nota}"
        )),
        (Err(erro), Ok(())) => Err(anyhow!("`{command_text}` não concluiu: {erro}.{nota}")),
        (Err(erro), Err(gravacao)) => Err(anyhow!(
            "`{command_text}` não concluiu: {erro}. Também não consegui gravar o histórico: {gravacao:#}.{nota}"
        )),
    }
}

/// Confere que a leitura estrita aceitaria a linha e só então a grava.
fn record(history_path: &Path, entry: &HistoryEntry) -> Result<()> {
    parse_line(&to_line(entry))?;
    crate::history::append(history_path, entry)
}

fn owned(command: &[&str]) -> Vec<String> {
    command.iter().map(|part| (*part).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use nodus_core::history::{Action, ExecResult, HistoryEntry, Manager};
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

    /// O que os testes escolhem do `Request`; o histórico e a hora o auxiliar monta.
    struct Modo {
        interactive: bool,
        json: bool,
    }

    const TERMINAL: Modo = Modo {
        interactive: true,
        json: false,
    };

    /// Hora fixa da execução: um valor que nenhum outro campo do teste usa.
    const AGORA: u64 = 1_700_000_500;

    struct Rodada {
        resultado: Result<Outcome>,
        saida: String,
        comandos: Vec<Vec<String>>,
        /// O histórico gravado (vazio se o arquivo não existe ou a pasta não era gravável).
        historico: Vec<HistoryEntry>,
        /// Caminho do histórico da rodada, ainda existente enquanto `_tmp` viver.
        caminho: PathBuf,
        _tmp: TmpDir,
    }

    /// Como o histórico é preparado ou estragado numa rodada de teste.
    #[derive(Clone, Copy, PartialEq)]
    enum Historico {
        /// `history.jsonl` na pasta temporária, gravável.
        Normal,
        /// O pai do histórico é um arquivo comum: a checagem antes das perguntas recusa.
        PaiEhArquivo,
        /// O arquivo já existe com permissão 0644 (larga demais): a checagem recusa.
        PermissaoLarga,
        /// O arquivo existe com 0400: `check_file` aceita, mas a abertura para escrita falha.
        SoLeitura,
        /// A pasta do histórico existe com 0500 e o arquivo não: criá-lo falha.
        PastaSemEscrita,
        /// Gravável na checagem; o `exec` o deixa com 0644, e só a gravação depois do comando falha.
        EstragadoPeloComando,
        /// O arquivo existe com este tamanho exato (0600), em JSONL válido: `planned` e `read()`.
        Tamanho(u64),
    }

    /// Monta um arquivo com `tamanho` bytes de linhas JSONL válidas (a última pode ter espaços antes
    /// do `\n` para fechar o tamanho). `append` não lê o arquivo, mas `read` sim; o tamanho exato
    /// permite montar o limite do teto sem preenchimento inválido.
    fn arquivo_valido_do_tamanho(path: &std::path::Path, tamanho: u64) {
        use std::os::unix::fs::PermissionsExt;
        let command: Vec<String> = ["sudo", "pacman", "-Syu"].map(String::from).to_vec();
        let base = to_line(&entry_from_update(
            Manager::Pacman,
            &["sl".to_string()],
            &command,
            ExecResult::Ok,
            1,
        ));
        let linha = base.len() as u64 + 1;
        let inteiras = tamanho / linha;
        let resto = tamanho % linha;
        assert!(inteiras > 0, "premissa: cabe ao menos uma linha");
        let mut texto = String::with_capacity(tamanho as usize);
        for _ in 0..inteiras {
            texto.push_str(&base);
            texto.push('\n');
        }
        if resto > 0 {
            texto.pop();
            texto.push_str(&" ".repeat(resto as usize));
            texto.push('\n');
        }
        assert_eq!(texto.len() as u64, tamanho);
        std::fs::write(path, texto).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// `falha_em`: o programa (`sudo` ou `flatpak`) cujo comando sai com erro (código 1); os outros
    /// saem bem. `historico`: o estado do arquivo do histórico.
    fn rodar_em(
        updates: &Updates,
        modo: &Modo,
        entrada: &str,
        falha_em: Option<&str>,
        historico: Historico,
    ) -> Rodada {
        use std::os::unix::fs::PermissionsExt;
        let historico_normal = historico == Historico::Normal;
        let tmp = TmpDir::novo();
        let caminho = match historico {
            Historico::PaiEhArquivo => {
                std::fs::write(tmp.path().join("arquivo"), "x").unwrap();
                tmp.path().join("arquivo/history.jsonl")
            }
            Historico::PastaSemEscrita => {
                let pasta = tmp.path().join("estado");
                std::fs::create_dir(&pasta).unwrap();
                std::fs::set_permissions(&pasta, std::fs::Permissions::from_mode(0o500)).unwrap();
                pasta.join("history.jsonl")
            }
            _ => tmp.path().join("history.jsonl"),
        };
        if historico == Historico::SoLeitura {
            std::fs::write(&caminho, "").unwrap();
            std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o400)).unwrap();
        }
        if historico == Historico::PermissaoLarga {
            std::fs::write(&caminho, "").unwrap();
            std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        if let Historico::Tamanho(tamanho) = historico {
            arquivo_valido_do_tamanho(&caminho, tamanho);
        }
        let req = Request {
            interactive: modo.interactive,
            json: modo.json,
            now_unix: AGORA,
        };
        let mut comandos: Vec<Vec<String>> = Vec::new();
        let mut saida = Vec::new();
        let resultado = run(
            updates,
            &req,
            &mut entrada.as_bytes(),
            &mut saida,
            || Ok(caminho.clone()),
            |comando| {
                comandos.push(comando.to_vec());
                if historico == Historico::EstragadoPeloComando {
                    assert!(caminho.exists(), "a checagem criou o arquivo antes do exec");
                    std::fs::set_permissions(&caminho, std::fs::Permissions::from_mode(0o644))
                        .unwrap();
                }
                if falha_em == Some(comando[0].as_str()) {
                    return Err(RunnerError::Failed {
                        program: comando[0].clone(),
                        code: Some(1),
                    });
                }
                Ok(())
            },
        );
        // Nos cenários com o arquivo estragado de propósito (pasta-arquivo, 0644) a leitura estrita
        // também recusa, então o histórico lido é vazio; no normal, erro de leitura derruba o teste
        // em vez de virar "vazio".
        let historico = if historico_normal {
            crate::history::read(&caminho).unwrap()
        } else {
            Vec::new()
        };
        Rodada {
            resultado,
            saida: String::from_utf8(saida).unwrap(),
            comandos,
            historico,
            caminho,
            _tmp: tmp,
        }
    }

    fn rodar_falhando(
        updates: &Updates,
        modo: &Modo,
        entrada: &str,
        falha_em: Option<&str>,
    ) -> Rodada {
        rodar_em(updates, modo, entrada, falha_em, Historico::Normal)
    }

    /// `pacman_falha`: o `sudo pacman` sai com erro (o Flatpak, se rodar, sai bem).
    fn rodar(updates: &Updates, modo: &Modo, entrada: &str, pacman_falha: bool) -> Rodada {
        rodar_falhando(updates, modo, entrada, pacman_falha.then_some("sudo"))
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
        let req = Modo {
            interactive: false,
            json: false,
        };
        let r = rodar(&os_dois(), &req, "s\n", false);
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("precisa de terminal interativo"), "{erro}");
        assert!(r.saida.contains("bash 5.2-1 -> 5.3-1"), "{}", r.saida);
        assert!(r.comandos.is_empty());
        assert!(r.historico.is_empty(), "nada rodou, nada se grava");
    }

    #[test]
    fn json_so_mostra_o_plano_e_nao_pergunta_nem_executa() {
        let req = Modo {
            interactive: true,
            json: true,
        };
        let r = rodar(&os_dois(), &req, "s\ns\n", false);
        assert!(r.historico.is_empty(), "só mostrar o plano não grava");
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
    fn depois_do_pacman_o_texto_manda_ver_o_reinicio_e_diz_que_registra_sem_desfazer() {
        let r = rodar(&so_pacman(), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert!(r.saida.contains("nodusctl health"), "{}", r.saida);
        assert!(
            r.saida.contains(
                "O nodus registra cada passo executado no histórico (`nodusctl history`) e não desfaz atualização."
            ),
            "{}",
            r.saida
        );
        assert!(!r.saida.contains("não grava"), "{}", r.saida);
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
        assert!(erro.contains("terminou (código 1)"), "{erro}");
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

    // ---- histórico v6 (ADR 0037, decisão 8) ----

    fn nomes(entrada: &HistoryEntry) -> Vec<&str> {
        entrada.requested.iter().map(String::as_str).collect()
    }

    #[test]
    fn pacman_que_rodou_grava_uma_entrada_v6_com_o_plano_e_a_hora() {
        let r = rodar(&so_pacman(), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        let e = &r.historico[0];
        assert_eq!(e.version, 6);
        assert_eq!(e.action, Action::Update);
        assert_eq!(e.manager, Manager::Pacman);
        assert_eq!(e.at_unix, AGORA);
        assert_eq!(e.command, pacman_cmd());
        assert_eq!(nomes(e), ["bash"]);
        assert!(e.installed.is_empty() && e.still_missing.is_empty());
        assert_eq!(e.result, ExecResult::Ok);
        assert_eq!(e.dir, None);
        assert_eq!(e.undoes, None);
    }

    #[test]
    fn flatpak_que_rodou_grava_uma_entrada_flatpak_com_os_ids_do_plano() {
        let r = rodar(&so_flatpak(), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        let e = &r.historico[0];
        assert_eq!(e.action, Action::Update);
        assert_eq!(e.manager, Manager::Flatpak);
        assert_eq!(e.command, flatpak_cmd());
        assert_eq!(nomes(e), ["org.example.App"]);
        assert_eq!(e.result, ExecResult::Ok);
    }

    #[test]
    fn os_dois_passos_gravam_duas_entradas_na_ordem_em_que_rodaram() {
        let r = rodar(&os_dois(), &TERMINAL, "s\ns\n", false);
        assert!(r.resultado.is_ok());
        let managers: Vec<Manager> = r.historico.iter().map(|e| e.manager).collect();
        assert_eq!(managers, [Manager::Pacman, Manager::Flatpak]);
        assert_eq!(nomes(&r.historico[0]), ["bash"]);
        assert_eq!(nomes(&r.historico[1]), ["org.example.App"]);
    }

    #[test]
    fn pacman_que_falha_grava_a_entrada_com_o_codigo_e_nao_pergunta_do_flatpak() {
        let r = rodar(&os_dois(), &TERMINAL, "s\ns\n", true);
        let erro = r.resultado.unwrap_err().to_string();
        assert!(erro.contains("`sudo pacman -Syu` não concluiu"), "{erro}");
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        let e = &r.historico[0];
        assert_eq!(e.manager, Manager::Pacman);
        assert_eq!(e.result, ExecResult::Failed { code: Some(1) });
        assert_eq!(nomes(e), ["bash"]);
        assert_eq!(perguntas(&r.saida), 1);
    }

    #[test]
    fn flatpak_que_falha_depois_do_pacman_ok_grava_as_duas_entradas() {
        let r = rodar_falhando(&os_dois(), &TERMINAL, "s\ns\n", Some("flatpak"));
        assert!(r.resultado.is_err());
        assert_eq!(r.historico.len(), 2, "{:?}", r.historico);
        assert_eq!(r.historico[0].result, ExecResult::Ok);
        assert_eq!(r.historico[1].manager, Manager::Flatpak);
        assert_eq!(r.historico[1].result, ExecResult::Failed { code: Some(1) });
    }

    #[test]
    fn passo_recusado_nao_grava_nada() {
        // Premissa do caso `s` + `n`: o pacman rodou (1 entrada), o Flatpak recusado não conta.
        let r = rodar(&os_dois(), &TERMINAL, "s\nn\n", false);
        assert_eq!(r.comandos, vec![pacman_cmd()]);
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        assert_eq!(r.historico[0].manager, Manager::Pacman);
        let r = rodar(&os_dois(), &TERMINAL, "n\nn\n", false);
        assert_eq!(r.resultado.unwrap(), Outcome::Declined);
        assert!(r.historico.is_empty(), "{:?}", r.historico);
    }

    #[test]
    fn a_fonte_pacman_qu_tambem_grava() {
        let updates = Updates {
            pacman_source: PacmanSource::PacmanQu,
            ..so_pacman()
        };
        let r = rodar(&updates, &TERMINAL, "s\n", false);
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        assert_eq!(nomes(&r.historico[0]), ["bash"]);
    }

    #[test]
    fn sem_nada_a_atualizar_nao_grava() {
        let updates = Updates {
            pacman_source: PacmanSource::Checkupdates,
            pacman: vec![],
            flatpak: Some(vec![]),
        };
        let r = rodar(&updates, &TERMINAL, "s\n", false);
        assert_eq!(r.resultado.unwrap(), Outcome::NothingToDo);
        assert!(r.historico.is_empty());
    }

    #[test]
    fn historico_que_nao_grava_depois_do_pacman_diz_que_ele_rodou_e_nao_toca_no_flatpak() {
        let r = rodar_em(
            &os_dois(),
            &TERMINAL,
            "s\ns\n",
            None,
            Historico::EstragadoPeloComando,
        );
        let erro = format!("{:#}", r.resultado.unwrap_err());
        assert!(
            erro.contains("`sudo pacman -Syu` rodou, mas não consegui gravar o histórico"),
            "{erro}"
        );
        assert!(erro.contains("O Flatpak não foi tocado"), "{erro}");
        assert_eq!(r.comandos, vec![pacman_cmd()]);
        assert_eq!(perguntas(&r.saida), 1);
    }

    #[test]
    fn pacman_que_falha_e_historico_que_nao_grava_dizem_as_duas_coisas() {
        let r = rodar_em(
            &so_pacman(),
            &TERMINAL,
            "s\n",
            Some("sudo"),
            Historico::EstragadoPeloComando,
        );
        let erro = format!("{:#}", r.resultado.unwrap_err());
        assert!(erro.contains("`sudo pacman -Syu` não concluiu"), "{erro}");
        assert!(erro.contains("terminou (código 1)"), "{erro}");
        assert!(erro.contains("não consegui gravar o histórico"), "{erro}");
    }

    #[test]
    fn historico_que_nao_pode_ser_gravado_recusa_antes_de_perguntar_e_de_rodar_qualquer_coisa() {
        // (estado, trecho da causa que a mensagem tem de carregar para a pessoa saber o que corrigir)
        let casos = [
            (Historico::PaiEhArquivo, "criando"),
            (Historico::PermissaoLarga, "permissão"),
            (Historico::SoLeitura, "abrindo"),
            (Historico::PastaSemEscrita, "abrindo"),
            (
                Historico::Tamanho(crate::history::MAX_HISTORY_BYTES - 1),
                "passaria de 8 MiB",
            ),
        ];
        for (estado, causa) in casos {
            let r = rodar_em(&os_dois(), &TERMINAL, "s\ns\n", None, estado);
            let erro = format!("{:#}", r.resultado.unwrap_err());
            assert!(
                erro.contains("não pode ser gravado") && erro.contains("Nada foi executado."),
                "{erro}"
            );
            assert!(erro.contains(causa), "a causa `{causa}` falta: {erro}");
            assert!(r.comandos.is_empty(), "nada rodou");
            assert_eq!(perguntas(&r.saida), 0, "{}", r.saida);
        }
    }

    #[test]
    fn reserva_do_passo_cobre_todos_os_resultados_e_os_dois_gerenciadores() {
        let casos = [
            (
                Manager::Pacman,
                vec!["bash".to_string(), "sl".to_string()],
                &UPDATE_PACMAN_COMMAND[..],
            ),
            (
                Manager::Flatpak,
                vec!["org.example.App".to_string()],
                &UPDATE_FLATPAK_COMMAND[..],
            ),
        ];
        let resultados = [
            ExecResult::Ok,
            ExecResult::Failed { code: None },
            ExecResult::Failed { code: Some(0) },
            ExecResult::Failed { code: Some(-1) },
            ExecResult::Failed {
                code: Some(i32::MIN),
            },
            ExecResult::Failed {
                code: Some(i32::MAX),
            },
        ];
        let mut errados = Vec::new();
        for (manager, planned, command) in &casos {
            let reserva = reserva_do_passo(*manager, planned, command, AGORA);
            let command: Vec<String> = command.iter().map(|p| (*p).to_string()).collect();
            for resultado in &resultados {
                let entry =
                    entry_from_update(*manager, planned, &command, resultado.clone(), AGORA);
                let precisa = to_line(&entry).len() as u64 + 1;
                if precisa > reserva {
                    errados.push(format!(
                        "{manager:?} {resultado:?}: precisa {precisa}, reserva {reserva}"
                    ));
                }
            }
        }
        assert!(errados.is_empty(), "{errados:#?}");
        assert_eq!(
            reserva_do_passo(Manager::Pacman, &[], &UPDATE_PACMAN_COMMAND, AGORA),
            0,
            "passo sem nome não grava entrada"
        );
    }

    #[test]
    fn historico_no_limite_da_reserva_roda_os_dois_passos_e_um_byte_a_menos_recusa_antes() {
        let pacman = vec!["bash".to_string()];
        let flatpak = vec!["org.example.App".to_string()];
        let reserva = reserva_do_passo(Manager::Pacman, &pacman, &UPDATE_PACMAN_COMMAND, AGORA)
            + reserva_do_passo(Manager::Flatpak, &flatpak, &UPDATE_FLATPAK_COMMAND, AGORA);
        assert!(reserva > 2, "premissa: a reserva é a das duas entradas");
        let cabe = crate::history::MAX_HISTORY_BYTES - reserva;
        let r = rodar_em(
            &os_dois(),
            &TERMINAL,
            "s\ns\n",
            None,
            Historico::Tamanho(cabe),
        );
        if let Err(erro) = &r.resultado {
            panic!("{:?}", format!("{erro:#}"));
        }
        assert_eq!(r.comandos, vec![pacman_cmd(), flatpak_cmd()]);
        let tamanho = std::fs::metadata(&r.caminho).unwrap().len();
        assert!(
            tamanho > cabe && tamanho <= crate::history::MAX_HISTORY_BYTES,
            "tamanho final {tamanho}, antes {cabe}, teto {}",
            crate::history::MAX_HISTORY_BYTES
        );
        let lidas = crate::history::read(&r.caminho).unwrap();
        assert!(lidas.len() > 2, "o arquivo válido continua legível");
        let nao_cabe = cabe + 1;
        let r = rodar_em(
            &os_dois(),
            &TERMINAL,
            "s\ns\n",
            None,
            Historico::Tamanho(nao_cabe),
        );
        let erro = format!("{:#}", r.resultado.unwrap_err());
        assert!(erro.contains("não pode ser gravado"), "{erro}");
        assert!(erro.contains("Nada foi executado."), "{erro}");
        assert!(erro.contains("passaria de 8 MiB"), "{erro}");
        assert!(r.comandos.is_empty());
        assert_eq!(perguntas(&r.saida), 0);
    }

    #[test]
    fn sem_terminal_a_recusa_e_a_do_terminal_mesmo_com_o_historico_estragado() {
        let sem_terminal = Modo {
            interactive: false,
            json: false,
        };
        let r = rodar_em(
            &so_pacman(),
            &sem_terminal,
            "",
            None,
            Historico::PermissaoLarga,
        );
        let erro = format!("{:#}", r.resultado.unwrap_err());
        assert!(erro.contains("precisa de terminal interativo"), "{erro}");
    }

    #[test]
    fn historico_sem_permissao_so_atrapalha_quando_ha_o_que_executar() {
        // O plano em JSON e o "nada a atualizar" não gravam nada e não dependem do histórico.
        let nada = Updates {
            pacman_source: PacmanSource::Checkupdates,
            pacman: vec![],
            flatpak: Some(vec![]),
        };
        let json = Modo {
            json: true,
            ..TERMINAL
        };
        assert!(
            rodar_em(&so_pacman(), &json, "", None, Historico::PermissaoLarga)
                .resultado
                .is_ok()
        );
        assert!(
            rodar_em(&nada, &TERMINAL, "", None, Historico::PermissaoLarga)
                .resultado
                .is_ok()
        );
    }

    #[test]
    fn resolver_do_historico_so_e_chamado_com_terminal_e_o_que_executar() {
        // P-26 S5: `--json`, "nada a atualizar" e a recusa sem terminal não resolvem nem leem o
        // histórico; com terminal e pendência, o erro do resolvedor sobe antes de perguntar.
        fn sem_historico() -> Result<PathBuf> {
            Err(anyhow::anyhow!("sem histórico no teste"))
        }
        let nada = Updates {
            pacman_source: PacmanSource::Checkupdates,
            pacman: vec![],
            flatpak: Some(vec![]),
        };
        let json = Request {
            interactive: true,
            json: true,
            now_unix: AGORA,
        };
        let mut saida = Vec::new();
        let r = run(
            &so_pacman(),
            &json,
            &mut "".as_bytes(),
            &mut saida,
            sem_historico,
            |_| panic!("o plano em JSON não executa"),
        );
        assert_eq!(r.unwrap(), Outcome::PlanOnly);

        let com_terminal = Request {
            interactive: true,
            json: false,
            now_unix: AGORA,
        };
        let mut saida = Vec::new();
        let r = run(
            &nada,
            &com_terminal,
            &mut "".as_bytes(),
            &mut saida,
            sem_historico,
            |_| panic!("nada a atualizar não executa"),
        );
        assert_eq!(r.unwrap(), Outcome::NothingToDo);

        let sem_terminal = Request {
            interactive: false,
            json: false,
            now_unix: AGORA,
        };
        let mut saida = Vec::new();
        let r = run(
            &so_pacman(),
            &sem_terminal,
            &mut "".as_bytes(),
            &mut saida,
            sem_historico,
            |_| panic!("sem terminal não executa"),
        );
        let erro = format!("{:#}", r.unwrap_err());
        assert!(erro.contains("precisa de terminal interativo"), "{erro}");
        assert!(!erro.contains("sem histórico no teste"), "{erro}");

        let mut saida = Vec::new();
        let r = run(
            &so_pacman(),
            &com_terminal,
            &mut "s\n".as_bytes(),
            &mut saida,
            sem_historico,
            |_| panic!("sem histórico não chega ao exec"),
        );
        let erro = format!("{:#}", r.unwrap_err());
        assert!(erro.contains("sem histórico no teste"), "{erro}");
        let texto = String::from_utf8_lossy(&saida);
        assert!(!texto.contains("Executar? [s/N]"), "{texto}");
        assert!(texto.contains("Pacman (1):"), "{texto}");
    }

    #[test]
    fn programa_que_nao_inicia_grava_falha_sem_codigo_e_diz_que_nao_encontrou() {
        let tmp = TmpDir::novo();
        let caminho = tmp.path().join("history.jsonl");
        let req = Request {
            interactive: true,
            json: false,
            now_unix: AGORA,
        };
        let mut saida = Vec::new();
        let resultado = run(
            &so_pacman(),
            &req,
            &mut "s\n".as_bytes(),
            &mut saida,
            || Ok(caminho.clone()),
            |_| {
                Err(RunnerError::NotFound {
                    program: "sudo".into(),
                })
            },
        );
        let erro = format!("{:#}", resultado.unwrap_err());
        assert!(erro.contains("`sudo pacman -Syu` não concluiu"), "{erro}");
        assert!(erro.contains("`sudo` não encontrado"), "{erro}");
        let historico = crate::history::read(&caminho).unwrap();
        assert_eq!(historico.len(), 1, "{historico:?}");
        assert_eq!(historico[0].result, ExecResult::Failed { code: None });
        assert_eq!(historico[0].requested, vec!["bash".to_string()]);
    }

    #[test]
    fn plano_so_com_nomes_que_o_historico_recusa_roda_avisa_antes_e_nao_grava() {
        // Uma linha que `parse_line` recusa deixaria o `history` inteiro ilegível (leitura estrita).
        let updates = Updates {
            pacman: vec![pacote("--noconfirm", "1-1", "2-1")],
            ..so_pacman()
        };
        let r = rodar(&updates, &TERMINAL, "s\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: true,
                flatpak: false
            }
        );
        assert_eq!(r.comandos, vec![pacman_cmd()], "o -Syu rodou");
        assert!(r.historico.is_empty());
        let aviso = "Aviso: nenhum nome do plano pode ser registrado no histórico";
        assert!(r.saida.contains(aviso), "{}", r.saida);
        assert!(
            r.saida.contains("este passo não será gravado"),
            "{}",
            r.saida
        );
        assert!(
            r.saida.find(aviso).unwrap() < r.saida.find("Executar? [s/N]").unwrap(),
            "o aviso vem antes da pergunta: {}",
            r.saida
        );
    }

    #[test]
    fn nome_recusado_no_meio_do_plano_grava_so_os_validos_e_o_flatpak_continua() {
        let updates = Updates {
            pacman: vec![
                pacote("bash", "5.2-1", "5.3-1"),
                pacote("Foo", "1-1", "2-1"),
                pacote("linux", "6.1-1", "6.2-1"),
            ],
            ..os_dois()
        };
        let r = rodar(&updates, &TERMINAL, "s\ns\n", false);
        assert_eq!(
            r.resultado.unwrap(),
            Outcome::Executed {
                pacman: true,
                flatpak: true
            }
        );
        assert_eq!(r.comandos, vec![pacman_cmd(), flatpak_cmd()]);
        assert_eq!(r.historico.len(), 2, "{:?}", r.historico);
        assert_eq!(nomes(&r.historico[0]), ["bash", "linux"]);
        assert_eq!(nomes(&r.historico[1]), ["org.example.App"]);
        let aviso = "Aviso: 1 de 3 nomes do plano não entram no histórico";
        assert!(r.saida.contains(aviso), "{}", r.saida);
        assert!(
            r.saida.find(aviso).unwrap() < r.saida.find("Executar? [s/N]").unwrap(),
            "o aviso vem antes da pergunta: {}",
            r.saida
        );
        assert_eq!(perguntas(&r.saida), 2);
    }

    fn plano_de(n: usize) -> Updates {
        Updates {
            pacman: (0..n)
                .map(|i| pacote(&format!("pkg{i}"), "1-1", "2-1"))
                .collect(),
            ..so_pacman()
        }
    }

    #[test]
    fn plano_acima_do_limite_grava_os_primeiros_50_e_avisa_quantos_ficaram_de_fora() {
        let r = rodar(&plano_de(60), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        let guardados = nomes(&r.historico[0]);
        assert_eq!(guardados.len(), 50);
        assert_eq!(guardados.first(), Some(&"pkg0"));
        assert_eq!(guardados.last(), Some(&"pkg49"));
        assert!(
            r.saida
                .contains("Aviso: 10 de 60 nomes do plano não entram no histórico"),
            "{}",
            r.saida
        );
        assert_eq!(r.comandos, vec![pacman_cmd()]);
    }

    #[test]
    fn plano_de_exatamente_50_nomes_grava_todos_sem_aviso() {
        let r = rodar(&plano_de(50), &TERMINAL, "s\n", false);
        assert!(r.resultado.is_ok());
        assert_eq!(r.historico.len(), 1, "{:?}", r.historico);
        assert_eq!(r.historico[0].requested.len(), 50);
        assert!(!r.saida.contains("Aviso:"), "{}", r.saida);
    }
}
