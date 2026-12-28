//! `nodusctl history undo <n>`: a segunda operação privilegiada (ADR 0011, SECURITY.md T5). Simula com
//! o pacman, mostra o plano inteiro e o comando exato, pede confirmação (padrão N) e só então
//! executa. O histórico não é assinado: o que barra uma linha plantada é o dono ler este plano.

use crate::apply::confirm;
use crate::process::Capture;
use anyhow::{Context, Result, bail};
use nodus_core::history::{ExecResult, HistoryEntry};
use nodus_core::runner::{RunnerError, exit_description};
use nodus_core::undo::{
    check_plan_covers, entry_for_undo, parse_remove_plan, remove_command, remove_print_command,
    select_entry, undo_candidates,
};
use std::io::{BufRead, Write};
use std::path::Path;

/// Quantas linhas da saída de uma simulação que falhou vão para a tela (o pacman lista uma linha por
/// dependência quebrada: 979 com `glibc`). O stderr dele já aparece inteiro no terminal.
const FAILED_PREVIEW_LINES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    NothingToDo,
    Declined,
    Executed,
}

pub struct Request<'a> {
    pub entries: &'a [HistoryEntry],
    /// Número da entrada, a partir de 1.
    pub n: u32,
    /// `pacman -Q` (nomes).
    pub installed: &'a [String],
    /// `pacman -Qe` (nomes).
    pub explicit: &'a [String],
    /// A entrada é um terminal (sem ele não há como confirmar, e não existe "sim para tudo").
    pub interactive: bool,
    pub now_unix: u64,
}

/// Desfaz a entrada `n` e registra a reversão. `simulate` roda o `pacman -Rs --print` (sem root),
/// `exec` roda o comando real com o terminal herdado e `after_installed` devolve o `pacman -Q` de
/// depois. Só grava no histórico quando o comando de remoção chegou a rodar, mesmo que tenha falhado.
pub fn undo(
    req: &Request,
    input: &mut impl BufRead,
    output: &mut impl Write,
    simulate: impl FnOnce(&[String]) -> Result<Capture>,
    mut exec: impl FnMut(&[String]) -> Result<()>,
    after_installed: impl FnOnce() -> Result<Vec<String>>,
    history_path: &Path,
) -> Result<Outcome> {
    let entry = select_entry(req.entries, req.n)?;
    let candidates = undo_candidates(entry, req.installed, req.explicit);
    for skipped in &candidates.skipped {
        writeln!(output, "ignorado: {} ({})", skipped.name, skipped.reason)?;
    }
    let (Some(print_command), Some(command)) = (
        remove_print_command(&candidates.remove),
        remove_command(&candidates.remove),
    ) else {
        writeln!(
            output,
            "nada a desfazer: nenhum pacote da entrada pode ser removido"
        )?;
        return Ok(Outcome::NothingToDo);
    };

    let capture = simulate(&print_command).context("não consegui rodar a simulação do pacman")?;
    if !capture.success {
        let lines: Vec<&str> = capture.stdout.lines().collect();
        for line in lines.iter().take(FAILED_PREVIEW_LINES) {
            writeln!(output, "{line}")?;
        }
        if lines.len() > FAILED_PREVIEW_LINES {
            writeln!(output, "(+{} linhas)", lines.len() - FAILED_PREVIEW_LINES)?;
        }
        let how = exit_description(capture.code);
        bail!("a simulação do pacman falhou ({how}); nada foi removido");
    }
    let plan = parse_remove_plan(&capture.stdout)?;
    check_plan_covers(&candidates.remove, &plan)?;

    writeln!(output, "Plano da remoção (simulação do pacman):")?;
    for removal in &plan {
        writeln!(output, "  {} {}", removal.name, removal.version)?;
    }
    writeln!(output, "Comando: {}", command.join(" "))?;
    if !req.interactive {
        bail!(
            "`history undo` precisa de terminal interativo para confirmar (não há modo automático)"
        );
    }
    let longest = entry_for_undo(
        req.n,
        &candidates.remove,
        &[],
        &command,
        crate::history::longest_result(),
        req.now_unix,
    );
    crate::history::check_before_undo(
        history_path,
        &[longest],
        "rode à mão o que o plano acima mostra",
        "Nada foi executado.",
    )?;
    if !confirm(input, output)? {
        writeln!(output, "Nada foi executado.")?;
        return Ok(Outcome::Declined);
    }

    let run = exec(&command);
    let result = match &run {
        Ok(()) => ExecResult::Ok,
        Err(e) => ExecResult::Failed {
            code: match e.downcast_ref::<RunnerError>() {
                Some(RunnerError::Failed { code, .. }) => *code,
                _ => None,
            },
        },
    };
    let what_happened = match &run {
        Err(e) => format!("o `sudo`/`pacman` não concluiu ({e:#}) e, além disso, não consegui"),
        Ok(()) => "a remoção foi feita, mas não consegui".to_string(),
    };
    let after = after_installed().with_context(|| {
        format!(
            "{what_happened} conferir o estado depois, então este passo não foi registrado no \
             histórico"
        )
    })?;
    let entry = entry_for_undo(
        req.n,
        &candidates.remove,
        &after,
        &command,
        result,
        req.now_unix,
    );
    crate::history::append(history_path, &entry)
        .with_context(|| format!("{what_happened} gravar o histórico"))?;
    run?;
    Ok(Outcome::Executed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Capture;
    use crate::testutil::{
        TmpDir, bytes_das_linhas, confere_causa_sem_teto, confere_recusa, historico_com_espaco,
        historico_impossivel, linhas_depois_do_enchimento, quebrar_historico,
        recusa_do_undo_pelo_teto,
    };
    use nodus_core::history::{Action, ExecResult, HistoryEntry, Manager};
    use nodus_core::runner::RunnerError;
    use std::io::Cursor;

    fn v(itens: &[&str]) -> Vec<String> {
        itens.iter().map(|s| s.to_string()).collect()
    }

    fn instalacao(installed: &[&str]) -> HistoryEntry {
        let mut command = v(&["sudo", "pacman", "-S", "--needed", "--"]);
        command.extend(v(installed));
        HistoryEntry {
            version: 3,
            at_unix: 1_700_000_000,
            command,
            requested: v(installed),
            installed: v(installed),
            still_missing: vec![],
            result: ExecResult::Ok,
            action: Action::Install,
            undoes: None,
            manager: Manager::Pacman,
            dir: None,
        }
    }

    fn remocao(undoes: u32) -> HistoryEntry {
        let mut e = instalacao(&[]);
        e.command = v(&["sudo", "pacman", "-Rs", "--", "sl"]);
        e.requested = v(&["sl"]);
        e.still_missing = v(&["sl"]);
        e.action = Action::Remove;
        e.undoes = Some(undoes);
        e
    }

    /// Plano que o pacman devolveu na medição de 2026-11-14 (explícito + duas dependências órfãs).
    fn plano_medido() -> Capture {
        Capture {
            success: true,
            code: Some(0),
            stdout: "abi-dumper 1.4-2\nvtable-dumper 1.2-3\nctags 1:6.2.1-1\n".into(),
        }
    }

    struct Cenario {
        entradas: Vec<HistoryEntry>,
        n: u32,
        instalados: Vec<String>,
        explicitos: Vec<String>,
        interativo: bool,
        resposta: &'static str,
        simulacao: Capture,
        sudo_falha: bool,
        depois: Option<Vec<String>>,
        /// O histórico passa na checagem de antes da pergunta e deixa de gravar durante o comando.
        quebra_historico: bool,
        /// Erro que o comando devolve, no lugar do código 1 de `sudo_falha`.
        erro_do_comando: Option<RunnerError>,
    }

    /// As formas de o comando não ter dado certo: saiu com erro, morreu por sinal, nem iniciou.
    fn erros_do_comando() -> [(RunnerError, &'static str); 3] {
        let program = || "sudo".to_string();
        [
            (
                RunnerError::Failed {
                    program: program(),
                    code: Some(1),
                },
                "`sudo` terminou com erro (código 1)",
            ),
            (
                RunnerError::Failed {
                    program: program(),
                    code: None,
                },
                "`sudo` terminou com erro (encerrado por sinal)",
            ),
            (
                RunnerError::NotFound { program: program() },
                "`sudo` não encontrado",
            ),
        ]
    }

    fn cenario() -> Cenario {
        Cenario {
            entradas: vec![instalacao(&["abi-dumper"])],
            n: 1,
            instalados: v(&["abi-dumper", "ctags", "vtable-dumper"]),
            explicitos: v(&["abi-dumper"]),
            interativo: true,
            resposta: "s\n",
            simulacao: plano_medido(),
            sudo_falha: false,
            depois: Some(vec![]),
            quebra_historico: false,
            erro_do_comando: None,
        }
    }

    struct Saida {
        resultado: anyhow::Result<Outcome>,
        texto: String,
        simulou: Vec<Vec<String>>,
        executou: Vec<Vec<String>>,
        arquivo_existe: bool,
        gravadas: Vec<HistoryEntry>,
    }

    fn rodar(c: Cenario) -> Saida {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let r = rodar_em(c, &path);
        Saida {
            resultado: r.resultado,
            texto: r.texto,
            simulou: r.simulou,
            executou: r.executou,
            arquivo_existe: path.exists(),
            gravadas: crate::history::read(&path).unwrap(),
        }
    }

    struct Rodada {
        resultado: anyhow::Result<Outcome>,
        texto: String,
        simulou: Vec<Vec<String>>,
        executou: Vec<Vec<String>>,
    }

    /// Como `rodar`, contra um histórico que o teste preparou.
    fn rodar_em(c: Cenario, path: &std::path::Path) -> Rodada {
        let req = Request {
            entries: &c.entradas,
            n: c.n,
            installed: &c.instalados,
            explicit: &c.explicitos,
            interactive: c.interativo,
            now_unix: 1_794_626_444,
        };
        let mut input = Cursor::new(c.resposta.as_bytes().to_vec());
        let mut output = Vec::new();
        let mut simulou = Vec::new();
        let mut executou = Vec::new();
        let resultado = undo(
            &req,
            &mut input,
            &mut output,
            |cmd| {
                simulou.push(cmd.to_vec());
                Ok(c.simulacao.clone())
            },
            |cmd| {
                executou.push(cmd.to_vec());
                if c.quebra_historico {
                    quebrar_historico(path);
                }
                if let Some(erro) = &c.erro_do_comando {
                    return Err(erro.clone().into());
                }
                if c.sudo_falha {
                    return Err(RunnerError::Failed {
                        program: "sudo".into(),
                        code: Some(1),
                    }
                    .into());
                }
                Ok(())
            },
            || {
                c.depois
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("pacman -Q falhou"))
            },
            path,
        );
        Rodada {
            resultado,
            texto: String::from_utf8(output).unwrap(),
            simulou,
            executou,
        }
    }

    // --- o comando rodou, mas o que vem depois falha: o erro diz o que já aconteceu (P-26) ---

    #[test]
    fn remocao_feita_sem_conferir_o_estado_diz_que_a_remocao_foi_feita() {
        let s = rodar(Cenario {
            depois: None,
            ..cenario()
        });
        assert_eq!(s.executou.len(), 1);
        assert!(s.gravadas.is_empty());
        assert_eq!(
            format!("{:#}", s.resultado.unwrap_err()),
            "a remoção foi feita, mas não consegui conferir o estado depois, então este passo não foi registrado no histórico: pacman -Q falhou"
        );
    }

    #[test]
    fn remocao_falha_sem_conferir_o_estado_diz_que_o_comando_falhou() {
        let errados: Vec<String> = erros_do_comando()
            .into_iter()
            .filter_map(|(falha, causa)| {
                let esperado = format!(
                    "o `sudo`/`pacman` não concluiu ({causa}) e, além disso, não consegui conferir o estado depois, então este passo não foi registrado no histórico: pacman -Q falhou"
                );
                let s = rodar(Cenario {
                    erro_do_comando: Some(falha.clone()),
                    depois: None,
                    ..cenario()
                });
                let dito = format!("{:#}", s.resultado.unwrap_err());
                let certo = dito == esperado && s.executou.len() == 1 && s.gravadas.is_empty();
                (!certo).then(|| format!("{falha:?}: {dito}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn remocao_feita_sem_gravar_o_historico_diz_que_a_remocao_foi_feita() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        let r = rodar_em(
            Cenario {
                quebra_historico: true,
                ..cenario()
            },
            &path,
        );
        assert_eq!(r.executou.len(), 1);
        assert_eq!(
            format!("{:#}", r.resultado.unwrap_err()),
            format!(
                "a remoção foi feita, mas não consegui gravar o histórico: {} não é um arquivo comum",
                path.display()
            )
        );
    }

    #[test]
    fn remocao_falha_sem_gravar_o_historico_diz_que_o_comando_falhou() {
        let errados: Vec<String> = erros_do_comando()
            .into_iter()
            .filter_map(|(falha, causa)| {
                let tmp = TmpDir::novo();
                let path = tmp.path().join("nodus/history.jsonl");
                let r = rodar_em(
                    Cenario {
                        erro_do_comando: Some(falha.clone()),
                        quebra_historico: true,
                        ..cenario()
                    },
                    &path,
                );
                let dito = format!("{:#}", r.resultado.unwrap_err());
                let esperado = format!(
                    "o `sudo`/`pacman` não concluiu ({causa}) e, além disso, não consegui gravar o histórico: {} não é um arquivo comum",
                    path.display()
                );
                let certo = dito == esperado && r.executou.len() == 1;
                (!certo).then(|| format!("{falha:?}: {dito}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    // --- o histórico é conferido antes da pergunta (P-26) ---

    fn pior_caso_do_undo() -> u64 {
        let pacotes = v(&["abi-dumper"]);
        let comando = remove_command(&pacotes).unwrap();
        let falhou = ExecResult::Failed {
            code: Some(i32::MIN),
        };
        bytes_das_linhas(&[entry_for_undo(
            1,
            &pacotes,
            &[],
            &comando,
            falhou,
            1_794_626_444,
        )])
    }

    #[test]
    fn historico_que_nao_grava_recusa_antes_da_pergunta_sem_remover() {
        let tmp = TmpDir::novo();
        let path = historico_impossivel(tmp.path());
        let r = rodar_em(cenario(), &path);
        assert!(r.executou.is_empty());
        let erro = format!("{:#}", r.resultado.unwrap_err());
        confere_recusa(&erro, "history undo", "Nada foi executado.");
        confere_causa_sem_teto(&erro, "criando");
        assert!(!r.texto.contains("Executar?"), "{}", r.texto);
    }

    #[test]
    fn falta_um_byte_para_o_pior_caso_recusa_sem_remover() {
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        historico_com_espaco(&path, pior_caso_do_undo() - 1);
        let r = rodar_em(cenario(), &path);
        assert!(r.executou.is_empty());
        assert_eq!(
            format!("{:#}", r.resultado.unwrap_err()),
            recusa_do_undo_pelo_teto(&path, "Nada foi executado.")
        );
        assert!(!r.texto.contains("Executar?"), "{}", r.texto);
    }

    #[test]
    fn espaco_exato_para_o_pior_caso_remove_e_grava() {
        let livre = pior_caso_do_undo();
        let tmp = TmpDir::novo();
        let path = tmp.path().join("nodus/history.jsonl");
        historico_com_espaco(&path, livre);
        let r = rodar_em(cenario(), &path);
        assert_eq!(r.resultado.unwrap(), Outcome::Executed);
        assert_eq!(r.executou.len(), 1);
        assert_eq!(linhas_depois_do_enchimento(&path, livre).len(), 1);
    }

    fn erro(s: &Saida) -> String {
        format!("{:#}", s.resultado.as_ref().unwrap_err())
    }

    // --- o caminho feliz, com o plano medido (ctags e vtable-dumper arrastados) ---

    #[test]
    fn fluxo_completo_simula_mostra_confirma_executa_e_grava() {
        let s = rodar(cenario());
        assert_eq!(s.resultado.as_ref().unwrap(), &Outcome::Executed);
        assert_eq!(
            s.simulou,
            vec![v(&[
                "pacman",
                "-Rs",
                "--print",
                "--print-format",
                "%n %v",
                "--",
                "abi-dumper"
            ])]
        );
        assert_eq!(
            s.executou,
            vec![v(&["sudo", "pacman", "-Rs", "--", "abi-dumper"])]
        );
        // O plano inteiro, com as dependências arrastadas, é a defesa contra histórico adulterado.
        for linha in ["abi-dumper 1.4-2", "vtable-dumper 1.2-3", "ctags 1:6.2.1-1"] {
            assert!(s.texto.contains(linha), "{linha} faltando em:\n{}", s.texto);
        }
        assert!(s.texto.contains("Comando: sudo pacman -Rs -- abi-dumper"));
        assert!(s.texto.contains("Executar? [s/N] "));
        assert_eq!(s.gravadas.len(), 1);
        let e = &s.gravadas[0];
        assert_eq!(e.action, Action::Remove);
        assert_eq!(e.undoes, Some(1));
        assert_eq!(e.requested, v(&["abi-dumper"]));
        assert!(e.installed.is_empty());
        assert_eq!(e.still_missing, v(&["abi-dumper"]));
        assert_eq!(e.result, ExecResult::Ok);
        assert_eq!(e.command, v(&["sudo", "pacman", "-Rs", "--", "abi-dumper"]));
        assert_eq!(e.at_unix, 1_794_626_444);
    }

    #[test]
    fn so_os_candidatos_vao_para_a_simulacao_e_os_ignorados_aparecem_na_tela() {
        let mut c = cenario();
        c.entradas = vec![instalacao(&["sl", "zsh", "cowsay"])];
        c.instalados = v(&["sl", "zsh"]);
        c.explicitos = v(&["sl"]);
        c.simulacao.stdout = "sl 1.0-1\n".into();
        let s = rodar(c);
        assert_eq!(s.simulou[0][s.simulou[0].len() - 1], "sl");
        assert_eq!(s.executou, vec![v(&["sudo", "pacman", "-Rs", "--", "sl"])]);
        assert!(
            s.texto
                .contains("ignorado: zsh (instalado como dependência, não explícito)"),
            "{}",
            s.texto
        );
        assert!(
            s.texto.contains("ignorado: cowsay (não está instalado)"),
            "{}",
            s.texto
        );
    }

    #[test]
    fn instalacao_que_falhou_mas_instalou_algo_pode_ser_desfeita() {
        let mut c = cenario();
        c.entradas[0].result = ExecResult::Failed { code: Some(1) };
        let s = rodar(c);
        assert_eq!(s.resultado.as_ref().unwrap(), &Outcome::Executed);
    }

    // --- nada a fazer: sem sudo, sem simulação, sem registro ---

    #[test]
    fn sem_candidatos_diz_nada_a_desfazer_e_nao_chama_nada() {
        let mut c = cenario();
        c.entradas = vec![instalacao(&["sl"])];
        c.instalados = v(&["zsh"]);
        c.explicitos = v(&["zsh"]);
        let s = rodar(c);
        assert_eq!(s.resultado.as_ref().unwrap(), &Outcome::NothingToDo);
        assert!(s.texto.contains("nada a desfazer"), "{}", s.texto);
        assert!(s.texto.contains("ignorado: sl (não está instalado)"));
        assert!(s.simulou.is_empty());
        assert!(s.executou.is_empty());
        assert!(!s.arquivo_existe);
    }

    // --- a simulação é obrigatória e manda: falhou, não há sudo ---

    #[test]
    fn simulacao_que_falha_para_sem_sudo_e_sem_registro() {
        let mut c = cenario();
        c.simulacao = Capture {
            success: false,
            code: Some(1),
            stdout: (1..=20).map(|i| format!("linha {i}\n")).collect(),
        };
        let s = rodar(c);
        let e = erro(&s);
        assert!(e.contains("simulação"), "{e}");
        assert!(e.contains("nada foi removido"), "{e}");
        assert!(s.executou.is_empty());
        assert!(!s.arquivo_existe);
        // A lista de dependências quebradas pode ter centenas de linhas (medido: 979 com `glibc`).
        assert!(s.texto.contains("linha 1\n"), "{}", s.texto);
        assert!(s.texto.contains("linha 5\n"), "{}", s.texto);
        assert!(!s.texto.contains("linha 6\n"), "{}", s.texto);
        assert!(s.texto.contains("+15 linhas"), "{}", s.texto);
    }

    #[test]
    fn simulacao_com_codigo_diz_o_numero() {
        let mut c = cenario();
        c.simulacao = Capture {
            success: false,
            code: Some(1),
            stdout: String::new(),
        };
        let s = rodar(c);
        assert_eq!(
            erro(&s),
            "a simulação do pacman falhou (código 1); nada foi removido"
        );
    }

    #[test]
    fn simulacao_morta_por_sinal_diz_encerrado_por_sinal() {
        let mut c = cenario();
        c.simulacao = Capture {
            success: false,
            code: None,
            stdout: String::new(),
        };
        let s = rodar(c);
        assert_eq!(
            erro(&s),
            "a simulação do pacman falhou (encerrado por sinal); nada foi removido"
        );
        assert!(s.executou.is_empty());
        assert!(!s.arquivo_existe);
    }

    #[test]
    fn plano_que_nao_cobre_um_candidato_para_sem_sudo() {
        let mut c = cenario();
        c.simulacao.stdout = "outro-pacote 1.0-1\n".into();
        let s = rodar(c);
        assert!(erro(&s).contains("abi-dumper"), "{}", erro(&s));
        assert!(s.executou.is_empty());
        assert!(!s.arquivo_existe);
    }

    #[test]
    fn plano_ilegivel_para_sem_sudo() {
        for lixo in ["", "lixo\n", "-Rdd 1.0-1\n", "sl 1.0 extra\n"] {
            let mut c = cenario();
            c.simulacao.stdout = lixo.into();
            let s = rodar(c);
            assert!(s.resultado.is_err(), "{lixo:?}");
            assert!(s.executou.is_empty(), "{lixo:?}");
            assert!(!s.arquivo_existe, "{lixo:?}");
        }
    }

    // --- confirmação do nodus: só `s`/`sim`; sem terminal não há como confirmar ---

    #[test]
    fn recusa_nao_executa_e_nao_grava() {
        for resposta in ["n\n", "\n", "", "nao\n", "y\n", "sim por favor\n"] {
            let mut c = cenario();
            c.resposta = resposta;
            let s = rodar(c);
            assert_eq!(
                s.resultado.as_ref().unwrap(),
                &Outcome::Declined,
                "{resposta:?}"
            );
            assert!(s.executou.is_empty(), "{resposta:?}");
            assert!(s.gravadas.is_empty(), "{resposta:?}");
            assert!(s.texto.contains("Nada foi executado."), "{resposta:?}");
        }
    }

    #[test]
    fn sem_terminal_mostra_o_plano_mas_nao_executa_nem_grava() {
        let mut c = cenario();
        c.interativo = false;
        c.resposta = "s\n";
        let s = rodar(c);
        assert!(erro(&s).contains("terminal interativo"), "{}", erro(&s));
        assert!(s.texto.contains("ctags 1:6.2.1-1"));
        assert!(s.executou.is_empty());
        assert!(!s.arquivo_existe);
    }

    // --- falhas depois de confirmar: o registro mais importa nesse momento ---

    #[test]
    fn falha_do_sudo_e_gravada_com_o_codigo() {
        let mut c = cenario();
        c.sudo_falha = true;
        c.depois = Some(v(&["abi-dumper", "ctags", "vtable-dumper"]));
        let s = rodar(c);
        assert!(s.resultado.is_err());
        assert_eq!(s.gravadas.len(), 1);
        let e = &s.gravadas[0];
        assert_eq!(e.action, Action::Remove);
        assert_eq!(e.result, ExecResult::Failed { code: Some(1) });
        assert_eq!(e.installed, v(&["abi-dumper"]));
        assert!(e.still_missing.is_empty());
    }

    #[test]
    fn remocao_parcial_separa_o_que_ficou_do_que_saiu() {
        let mut c = cenario();
        c.entradas = vec![instalacao(&["sl", "zsh"])];
        c.instalados = v(&["sl", "zsh"]);
        c.explicitos = v(&["sl", "zsh"]);
        c.simulacao.stdout = "sl 1.0-1\nzsh 5.9-1\n".into();
        c.depois = Some(v(&["zsh"]));
        let s = rodar(c);
        let e = &s.gravadas[0];
        assert_eq!(e.requested, v(&["sl", "zsh"]));
        assert_eq!(e.installed, v(&["zsh"]));
        assert_eq!(e.still_missing, v(&["sl"]));
    }

    // --- escolha da entrada ---

    #[test]
    fn numero_invalido_ou_entrada_de_remocao_nao_chama_nada() {
        for (entradas, n, trecho) in [
            (vec![instalacao(&["sl"])], 0, "fora"),
            (vec![instalacao(&["sl"])], 2, "fora"),
            (vec![], 1, "fora"),
            (
                vec![instalacao(&["sl"]), remocao(1)],
                2,
                "não é uma instalação",
            ),
        ] {
            let mut c = cenario();
            c.entradas = entradas;
            c.n = n;
            let s = rodar(c);
            assert!(erro(&s).contains(trecho), "n={n}: {}", erro(&s));
            assert!(s.simulou.is_empty());
            assert!(s.executou.is_empty());
            assert!(!s.arquivo_existe);
        }
    }
}
