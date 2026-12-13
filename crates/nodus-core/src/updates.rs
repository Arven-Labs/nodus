//! Verificação de atualizações pendentes de pacman e Flatpak (somente leitura, usa rede).

use crate::inventory::{InventoryError, ParseError};
use crate::runner::{CommandRunner, RunnerError};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PacmanUpdate {
    pub name: String,
    pub old_version: String,
    pub new_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlatpakUpdate {
    pub application: String,
    pub version: Option<String>,
    pub branch: String,
}

/// De onde veio a lista do pacman. `PacmanQu` olha o banco local e pode estar desatualizada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PacmanSource {
    Checkupdates,
    PacmanQu,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Updates {
    pub pacman_source: PacmanSource,
    pub pacman: Vec<PacmanUpdate>,
    /// `None` quando o Flatpak não está instalado.
    pub flatpak: Option<Vec<FlatpakUpdate>>,
}

/// Colunas pedidas ao Flatpak (ADR 0008): o parser depende desta ordem.
const FLATPAK_COLUMNS: &str = "--columns=application,version,branch";

/// Interpreta `checkupdates` ou `pacman -Qu`: uma linha `nome velha -> nova` por pacote.
pub fn parse_pacman_updates(output: &str) -> Result<Vec<PacmanUpdate>, ParseError> {
    let mut updates = Vec::new();
    for (index, line) in output.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let invalid = || ParseError::InvalidLine {
            number: index + 1,
            content: line.trim().to_string(),
        };
        if line.chars().any(char::is_control) {
            return Err(invalid());
        }
        let mut fields = line.split_whitespace();
        match (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) {
            (Some(name), Some(old), Some("->"), Some(new), None, None) => {
                updates.push(PacmanUpdate {
                    name: name.to_string(),
                    old_version: old.to_string(),
                    new_version: new.to_string(),
                })
            }
            // `pacman -Qu` (em inglês, `pacman_qu`) marca com `[ignored]` o pacote em `IgnorePkg`
            // (medido, pacman 7.1.0). O `checkupdates` o filtra (`grep -v '\[.*\]'`); que o `-Syu`
            // não o atualiza e outras causas do marcador (`IgnoreGroup`, `Usage`) não foram medidas.
            (Some(_), Some(_), Some("->"), Some(_), Some("[ignored]"), None) => {
                return Err(invalid());
            }
            _ => return Err(invalid()),
        }
    }
    Ok(updates)
}

/// Interpreta `flatpak remote-ls --updates` com as colunas de `FLATPAK_COLUMNS`, separadas por tabulação.
/// Campo vazio é dado (a versão pode faltar), por isso não se descartam campos vazios ao dividir.
pub fn parse_flatpak_updates(output: &str) -> Result<Vec<FlatpakUpdate>, ParseError> {
    let mut updates = Vec::new();
    for (index, line) in output.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let invalid = || ParseError::InvalidLine {
            number: index + 1,
            content: line.to_string(),
        };
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(invalid());
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [application, version, branch] = fields[..] else {
            return Err(invalid());
        };
        if application.is_empty() || branch.is_empty() {
            return Err(invalid());
        }
        updates.push(FlatpakUpdate {
            application: application.to_string(),
            version: (!version.is_empty()).then(|| version.to_string()),
            branch: branch.to_string(),
        });
    }
    Ok(updates)
}

/// Roda `program` e devolve a saída; `Failed` com o código `empty_code` significa "nada a atualizar".
pub(crate) fn run_or_empty(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    empty_code: i32,
) -> Result<String, RunnerError> {
    match runner.run(program, args) {
        Err(RunnerError::Failed {
            code: Some(code), ..
        }) if code == empty_code => Ok(String::new()),
        outro => outro,
    }
}

/// `pacman -Qu` em inglês: o pacman traduz o marcador `[ignored]` (pt_BR: `[ignorado]`, medido) e o
/// runner herda o idioma da sessão. O `env` repassa o código de saída do pacman (que só sai com 0
/// ou 1) e usa 125, 126 e 127 para erro próprio. Para o erro continuar dizendo `pacman` e não
/// `env`: 127 (o `env` não achou o pacman) volta a ser `NotFound`, como antes de existir o `env`;
/// os demais `Failed` só trocam o nome do programa (126 fica "código 126").
fn pacman_qu(runner: &dyn CommandRunner) -> Result<String, RunnerError> {
    run_or_empty(runner, "env", &["LC_ALL=C", "pacman", "-Qu"], 1).map_err(|erro| match erro {
        RunnerError::Failed {
            code: Some(127), ..
        } => RunnerError::NotFound {
            program: "pacman".into(),
        },
        RunnerError::Failed { code, .. } => RunnerError::Failed {
            program: "pacman".into(),
            code,
        },
        outro => outro,
    })
}

/// Levanta as atualizações pendentes. `checkupdates` é a fonte principal; se ele não existe, não
/// inicia ou sai com erro (sem `fakeroot`, sem rede: P-27), cai para `pacman -Qu` e marca a fonte.
/// Morte por sinal (`code: None`, Ctrl-C) continua erro: não é falha do programa.
pub fn collect_updates(runner: &dyn CommandRunner) -> Result<Updates, InventoryError> {
    // `checkupdates` sai com 2 quando não há atualização (lido no script, ADR 0008); `pacman -Qu` sai com 1.
    let (pacman_source, pacman_output) = match run_or_empty(runner, "checkupdates", &[], 2) {
        Ok(output) => (PacmanSource::Checkupdates, output),
        Err(
            RunnerError::NotFound { .. }
            | RunnerError::Spawn { .. }
            | RunnerError::Failed { code: Some(_), .. },
        ) => (PacmanSource::PacmanQu, pacman_qu(runner)?),
        Err(erro) => return Err(erro.into()),
    };
    let pacman = parse_pacman_updates(&pacman_output)?;
    // Flatpak é opcional: só "programa não encontrado" vira `None`.
    let flatpak = match runner.run("flatpak", &["remote-ls", "--updates", FLATPAK_COLUMNS]) {
        Ok(output) => Some(parse_flatpak_updates(&output)?),
        Err(RunnerError::NotFound { .. }) => None,
        Err(erro) => return Err(erro.into()),
    };
    Ok(Updates {
        pacman_source,
        pacman,
        flatpak,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::{InventoryError, ParseError};
    use crate::runner::{CommandRunner, RunnerError};
    use std::cell::RefCell;

    const CHECKUPDATES: &str = include_str!("../tests/fixtures/checkupdates.txt");
    const PACMAN_QU: &str = include_str!("../tests/fixtures/pacman_qu.txt");
    const FLATPAK_UPDATES: &str = include_str!("../tests/fixtures/flatpak_remote_ls_updates.tsv");
    const FLATPAK_COLUNAS: &str = "--columns=application,version,branch";

    fn ausente(programa: &str) -> RunnerError {
        RunnerError::NotFound {
            program: programa.into(),
        }
    }

    fn falhou(programa: &str, code: i32) -> RunnerError {
        RunnerError::Failed {
            program: programa.into(),
            code: Some(code),
        }
    }

    /// Runner falso: responde por programa e guarda as chamadas. Sem Flatpak por padrão.
    struct Falso {
        checkupdates: Result<String, RunnerError>,
        pacman: Result<String, RunnerError>,
        flatpak: Result<String, RunnerError>,
        chamadas: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl Falso {
        fn com_checkupdates(resposta: Result<String, RunnerError>) -> Self {
            Self {
                checkupdates: resposta,
                pacman: Err(ausente("pacman")),
                flatpak: Err(ausente("flatpak")),
                chamadas: RefCell::new(vec![]),
            }
        }
        fn com_pacman(mut self, resposta: Result<String, RunnerError>) -> Self {
            self.pacman = resposta;
            self
        }
        fn com_flatpak(mut self, resposta: Result<String, RunnerError>) -> Self {
            self.flatpak = resposta;
            self
        }
        /// Algum programa que roda o pacman (direto ou pelo `env LC_ALL=C`) foi chamado?
        fn chamou_o_pacman(&self) -> bool {
            self.programas().iter().any(|p| p == "pacman" || p == "env")
        }
        fn programas(&self) -> Vec<String> {
            self.chamadas
                .borrow()
                .iter()
                .map(|(p, _)| p.clone())
                .collect()
        }
    }

    impl CommandRunner for Falso {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, RunnerError> {
            self.chamadas.borrow_mut().push((
                program.to_string(),
                args.iter().map(|a| a.to_string()).collect(),
            ));
            match program {
                "checkupdates" => self.checkupdates.clone(),
                "pacman" => self.pacman.clone(),
                // `env LC_ALL=C pacman -Qu`: o `env` repassa o código do pacman.
                "env" => self.pacman.clone(),
                "flatpak" => self.flatpak.clone(),
                outro => panic!("programa inesperado no teste: {outro}"),
            }
        }
    }

    fn pacote(nome: &str, velha: &str, nova: &str) -> PacmanUpdate {
        PacmanUpdate {
            name: nome.into(),
            old_version: velha.into(),
            new_version: nova.into(),
        }
    }

    // --- parse_pacman_updates ---

    #[test]
    fn pacman_amostra_real_do_checkupdates() {
        let lista = parse_pacman_updates(CHECKUPDATES).unwrap();
        assert_eq!(lista.len(), 6);
        assert_eq!(
            lista[0],
            pacote("alsa-card-profiles", "1:1.6.10-1", "1:1.6.11-1")
        );
    }

    #[test]
    fn pacman_amostra_real_do_pacman_qu() {
        let lista = parse_pacman_updates(PACMAN_QU).unwrap();
        assert_eq!(lista.len(), 6);
        assert_eq!(lista[1], pacote("bluez", "5.87-2", "5.88-1"));
    }

    #[test]
    fn pacman_saida_vazia_e_lista_vazia() {
        assert_eq!(parse_pacman_updates("").unwrap(), vec![]);
        assert_eq!(parse_pacman_updates("\n\n").unwrap(), vec![]);
    }

    #[test]
    fn pacman_linha_sem_seta_e_erro() {
        let erro = parse_pacman_updates("bash 5.2-1 5.3-1\n").unwrap_err();
        assert_eq!(
            erro,
            ParseError::InvalidLine {
                number: 1,
                content: "bash 5.2-1 5.3-1".into()
            }
        );
    }

    #[test]
    fn pacman_linha_com_campo_a_menos_ou_a_mais_e_erro() {
        assert!(parse_pacman_updates("bash 5.2-1 ->\n").is_err());
        assert!(parse_pacman_updates("bash 5.2-1 -> 5.3-1 extra\n").is_err());
        assert!(parse_pacman_updates("bash\n").is_err());
    }

    #[test]
    fn pacman_caractere_de_controle_e_erro() {
        assert!(parse_pacman_updates("ba\x1bsh 5.2-1 -> 5.3-1\n").is_err());
    }

    /// Linha medida em 2026-12-13 (pacman 7.1.0, `IgnorePkg = bash`, `pacman -Qu`, código 0).
    const LINHA_IGNORADA: &str = "bash 5.3.10-1 -> 5.3.20-1 [ignored]";

    #[test]
    fn pacman_linha_ignored_e_descartada_e_as_outras_ficam() {
        let saida = format!(
            "alsa-card-profiles 1:1.6.10-1 -> 1:1.6.11-1\n{LINHA_IGNORADA}\nbluez 5.87-2 -> 5.88-1\n"
        );
        let lista = parse_pacman_updates(&saida).unwrap();
        let nomes: Vec<&str> = lista.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(nomes, ["alsa-card-profiles", "bluez"]);
    }

    #[test]
    fn pacman_so_com_linhas_ignored_devolve_lista_vazia() {
        let saida = format!("{LINHA_IGNORADA}\nlinux 6.1-1 -> 6.2-1 [ignored]\n");
        assert_eq!(parse_pacman_updates(&saida), Ok(vec![]));
    }

    #[test]
    fn pacman_quinto_campo_que_nao_e_ignored_continua_erro() {
        // `[ignorado]` (pt_BR) é o marcador traduzido: quem garante o inglês é o `pacman_qu`.
        for resto in ["extra", "[ignorado]", "ignored", "[IGNORED]", "[ignored]x"] {
            let linha = format!("bash 5.3.10-1 -> 5.3.20-1 {resto}\n");
            assert!(
                parse_pacman_updates(&linha).is_err(),
                "aceitou o 5º campo {resto:?}"
            );
        }
        // O braço do `[ignored]` também confere a seta.
        for linha in ["bash 1-1 => 2-1 [ignored]\n", "bash 1-1 x 2-1 [ignored]\n"] {
            assert!(parse_pacman_updates(linha).is_err(), "aceitou {linha:?}");
        }
        assert!(parse_pacman_updates("bash 5.3.10-1 -> 5.3.20-1 [ignored] extra\n").is_err());
    }

    #[test]
    fn pacman_ignored_com_caractere_de_controle_continua_erro() {
        assert!(parse_pacman_updates("ba\x1bsh 5.3.10-1 -> 5.3.20-1 [ignored]\n").is_err());
    }

    #[test]
    fn pacman_erro_aponta_a_linha_certa() {
        let erro = parse_pacman_updates("bash 5.2-1 -> 5.3-1\nlixo\n").unwrap_err();
        assert!(matches!(erro, ParseError::InvalidLine { number: 2, .. }));
    }

    // --- parse_flatpak_updates ---

    #[test]
    fn flatpak_amostra_real() {
        let lista = parse_flatpak_updates(FLATPAK_UPDATES).unwrap();
        assert_eq!(
            lista,
            vec![FlatpakUpdate {
                application: "org.gtk.Gtk3theme.Breeze".into(),
                version: Some("6.7.5".into()),
                branch: "3.22".into(),
            }]
        );
    }

    #[test]
    fn flatpak_versao_vazia_vira_none() {
        let lista = parse_flatpak_updates("org.exemplo.App\t\tstable\n").unwrap();
        assert_eq!(lista[0].version, None);
    }

    #[test]
    fn flatpak_saida_vazia_e_lista_vazia() {
        assert_eq!(parse_flatpak_updates("").unwrap(), vec![]);
    }

    #[test]
    fn flatpak_numero_de_colunas_errado_e_erro() {
        assert!(parse_flatpak_updates("org.exemplo.App\tstable\n").is_err());
        assert!(parse_flatpak_updates("org.exemplo.App\t1.0\tstable\tflathub\n").is_err());
    }

    #[test]
    fn flatpak_id_ou_ramo_vazio_e_erro() {
        assert!(parse_flatpak_updates("\t1.0\tstable\n").is_err());
        assert!(parse_flatpak_updates("org.exemplo.App\t1.0\t\n").is_err());
    }

    #[test]
    fn flatpak_caractere_de_controle_e_erro() {
        assert!(parse_flatpak_updates("org.ex\x07emplo.App\t1.0\tstable\n").is_err());
    }

    // --- collect_updates ---

    #[test]
    fn usa_checkupdates_sem_argumentos_e_nao_chama_pacman() {
        let runner = Falso::com_checkupdates(Ok(CHECKUPDATES.into()));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::Checkupdates);
        assert_eq!(updates.pacman.len(), 6);
        assert_eq!(runner.programas(), vec!["checkupdates", "flatpak"]);
        assert_eq!(runner.chamadas.borrow()[0].1, Vec::<String>::new());
    }

    #[test]
    fn checkupdates_codigo_2_significa_sem_atualizacoes() {
        let runner = Falso::com_checkupdates(Err(falhou("checkupdates", 2)));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::Checkupdates);
        assert!(updates.pacman.is_empty());
        assert!(!runner.chamou_o_pacman());
    }

    #[test]
    fn checkupdates_com_codigo_1_cai_para_pacman_qu_e_marca_a_fonte() {
        // Visto no #578: sem `fakeroot` o `checkupdates` sai com 1 (P-27).
        let runner = Falso::com_checkupdates(Err(falhou("checkupdates", 1)))
            .com_pacman(Ok(PACMAN_QU.into()));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::PacmanQu);
        assert_eq!(updates.pacman.len(), 6);
        assert_eq!(runner.programas(), vec!["checkupdates", "env", "flatpak"]);
        assert_eq!(runner.chamadas.borrow()[1].1, ARGS_PACMAN_QU);
    }

    /// O pacman traduz o marcador `[ignored]` (medido: pt_BR dá `[ignorado]`), e o runner herda o
    /// idioma da sessão: o `-Qu` roda com `LC_ALL=C` para o parser ver sempre o texto em inglês.
    const ARGS_PACMAN_QU: [&str; 3] = ["LC_ALL=C", "pacman", "-Qu"];

    #[test]
    fn pacman_qu_roda_em_ingles_e_o_erro_dele_continua_dizendo_pacman() {
        let runner =
            Falso::com_checkupdates(Err(ausente("checkupdates"))).com_pacman(Err(falhou("env", 2)));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(falhou("pacman", 2))
        );
    }

    #[test]
    fn checkupdates_com_falha_e_pacman_qu_com_ignored_lista_so_os_nao_ignorados() {
        let saida = format!("bluez 5.87-2 -> 5.88-1\n{LINHA_IGNORADA}\n");
        let runner = Falso::com_checkupdates(Err(falhou("checkupdates", 1))).com_pacman(Ok(saida));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::PacmanQu);
        let nomes: Vec<&str> = updates.pacman.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(nomes, ["bluez"]);
    }

    #[test]
    fn checkupdates_que_nao_inicia_cai_para_pacman_qu() {
        let runner = Falso::com_checkupdates(Err(RunnerError::Spawn {
            program: "checkupdates".into(),
            reason: "permissão negada".into(),
        }))
        .com_pacman(Ok(PACMAN_QU.into()));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::PacmanQu);
        assert_eq!(updates.pacman.len(), 6);
    }

    #[test]
    fn checkupdates_morto_por_sinal_e_erro_e_nao_cai_para_pacman() {
        // `code: None` é morte por sinal (Ctrl-C, kill): não é falha do programa, e uma lista
        // velha logo depois de o dono cancelar seria falsa segurança.
        let morto = RunnerError::Failed {
            program: "checkupdates".into(),
            code: None,
        };
        let runner = Falso::com_checkupdates(Err(morto.clone())).com_pacman(Ok(PACMAN_QU.into()));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(morto)
        );
        assert!(!runner.chamou_o_pacman());
    }

    #[test]
    fn checkupdates_com_falha_e_pacman_qu_com_falha_devolve_o_erro_do_pacman() {
        let runner = Falso::com_checkupdates(Err(falhou("checkupdates", 1)))
            .com_pacman(Err(falhou("pacman", 2)));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(falhou("pacman", 2))
        );
    }

    #[test]
    fn sem_checkupdates_cai_para_pacman_qu_e_marca_a_fonte() {
        let runner =
            Falso::com_checkupdates(Err(ausente("checkupdates"))).com_pacman(Ok(PACMAN_QU.into()));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::PacmanQu);
        assert_eq!(updates.pacman.len(), 6);
        assert_eq!(runner.chamadas.borrow()[1].0, "env");
        assert_eq!(runner.chamadas.borrow()[1].1, ARGS_PACMAN_QU);
    }

    #[test]
    fn pacman_qu_codigo_1_significa_sem_atualizacoes() {
        let runner = Falso::com_checkupdates(Err(ausente("checkupdates")))
            .com_pacman(Err(falhou("pacman", 1)));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.pacman_source, PacmanSource::PacmanQu);
        assert!(updates.pacman.is_empty());
    }

    #[test]
    fn pacman_qu_com_outro_codigo_e_erro() {
        let runner = Falso::com_checkupdates(Err(ausente("checkupdates")))
            .com_pacman(Err(falhou("pacman", 2)));
        assert!(collect_updates(&runner).is_err());
    }

    #[test]
    fn sem_checkupdates_e_sem_pacman_e_erro() {
        // O runner real: `env LC_ALL=C <programa que não existe>` sai com 127 (medido).
        let runner = Falso::com_checkupdates(Err(ausente("checkupdates")))
            .com_pacman(Err(falhou("env", 127)));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(ausente("pacman"))
        );
    }

    #[test]
    fn pacman_sem_permissao_de_execucao_diz_codigo_126_do_pacman() {
        // `env` sai com 126 quando acha o programa e não consegue executá-lo (medido).
        let runner = Falso::com_checkupdates(Err(ausente("checkupdates")))
            .com_pacman(Err(falhou("env", 126)));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(falhou("pacman", 126))
        );
    }

    #[test]
    fn saida_invalida_do_checkupdates_e_erro_de_parse() {
        let runner = Falso::com_checkupdates(Ok("lixo\n".into()));
        assert!(matches!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Parse(_)
        ));
    }

    #[test]
    fn flatpak_ausente_vira_none() {
        let runner = Falso::com_checkupdates(Ok(CHECKUPDATES.into()));
        assert_eq!(collect_updates(&runner).unwrap().flatpak, None);
    }

    #[test]
    fn flatpak_presente_e_chamado_com_colunas_fixas() {
        let runner = Falso::com_checkupdates(Ok(CHECKUPDATES.into()))
            .com_flatpak(Ok(FLATPAK_UPDATES.into()));
        let updates = collect_updates(&runner).unwrap();
        assert_eq!(updates.flatpak.as_ref().map(Vec::len), Some(1));
        let chamadas = runner.chamadas.borrow();
        let (programa, args) = chamadas.last().unwrap();
        assert_eq!(programa, "flatpak");
        assert_eq!(
            args,
            &vec![
                "remote-ls".to_string(),
                "--updates".to_string(),
                FLATPAK_COLUNAS.to_string()
            ]
        );
    }

    #[test]
    fn flatpak_sem_atualizacoes_e_some_vazio_e_nao_none() {
        let runner =
            Falso::com_checkupdates(Ok(CHECKUPDATES.into())).com_flatpak(Ok(String::new()));
        assert_eq!(collect_updates(&runner).unwrap().flatpak, Some(vec![]));
    }

    #[test]
    fn flatpak_com_falha_real_e_erro() {
        let runner =
            Falso::com_checkupdates(Ok(CHECKUPDATES.into())).com_flatpak(Err(falhou("flatpak", 1)));
        assert_eq!(
            collect_updates(&runner).unwrap_err(),
            InventoryError::Runner(falhou("flatpak", 1))
        );
    }

    #[test]
    fn fonte_do_pacman_serializa_em_kebab_case() {
        assert_eq!(
            serde_json::to_string(&PacmanSource::Checkupdates).unwrap(),
            "\"checkupdates\""
        );
        assert_eq!(
            serde_json::to_string(&PacmanSource::PacmanQu).unwrap(),
            "\"pacman-qu\""
        );
    }
}
