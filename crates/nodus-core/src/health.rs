//! Saúde da máquina (somente leitura, sem rede, sem root): serviços systemd falhos, kernel em uso
//! sem a pasta de módulos (reinicialização pendente) e pacotes órfãos. Decisões em `project/adr/0035`.

use crate::inventory::{InventoryError, ParseError};
use crate::preset::is_valid_pacman_name;
use crate::runner::{CommandRunner, RunnerError};
use crate::updates::run_or_empty;
use serde::Serialize;

/// Uma unidade systemd em falha. Só o nome e o estado: a descrição é texto livre do arquivo da
/// unidade e não vai para a tela.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedUnit {
    pub name: String,
    pub sub: String,
}

/// O kernel em uso tem a pasta de módulos em `/usr/lib/modules`?
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum KernelState {
    /// A pasta do kernel em uso existe: nada a reiniciar.
    NotNeeded,
    /// A pasta do kernel em uso sumiu (o pacote foi atualizado): reiniciar.
    Needed {
        running: String,
        installed: Vec<String>,
    },
    /// Não deu para decidir (sem pastas legíveis ou nome do kernel estranho).
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Health {
    /// `None`: sem `systemctl` (sistema sem systemd).
    pub failed_units: Option<Vec<FailedUnit>>,
    pub kernel: KernelState,
    pub orphans: Vec<String>,
}

/// Comando medido em 2026-12-01 (systemd 262): sem unidade falha a saída é vazia e o código é 0.
const SYSTEMCTL_FAILED: [&str; 4] = ["--failed", "--plain", "--no-legend", "--no-pager"];

/// Nome de unidade systemd: ASCII, com o ponto do sufixo (`.service`), `@` das instâncias e `\` dos
/// nomes escapados (`dev-disk-by\x2dlabel.device`). Vai para a tela, então o alfabeto é fechado.
fn is_valid_unit_name(name: &str) -> bool {
    name.contains('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '\\' | '@' | '-'))
}

fn is_valid_unit_state(sub: &str) -> bool {
    !sub.is_empty() && sub.chars().all(|c| c.is_ascii_lowercase() || c == '-')
}

/// Nome de pasta de módulos ou de kernel em uso (`7.3.5-arch1-1`, `6.12.5-lts`).
fn is_kernel_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// Interpreta `systemctl --failed --plain --no-legend --no-pager`: `unit load active sub descrição`.
/// A descrição é texto livre e é ignorada; as 4 primeiras colunas não têm espaço.
pub fn parse_failed_units(output: &str) -> Result<Vec<FailedUnit>, ParseError> {
    let mut units = Vec::new();
    for (index, line) in output.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let invalid = || ParseError::InvalidLine {
            number: index + 1,
            content: line.trim().to_string(),
        };
        let mut fields = line.split_whitespace();
        let (Some(name), Some(_load), Some(_active), sub) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid());
        };
        let sub = sub.unwrap_or("failed");
        if !is_valid_unit_name(name) || !is_valid_unit_state(sub) {
            return Err(invalid());
        }
        units.push(FailedUnit {
            name: name.to_string(),
            sub: sub.to_string(),
        });
    }
    Ok(units)
}

/// Interpreta `pacman -Qdtq`: um nome de pacote por linha.
pub fn parse_orphans(output: &str) -> Result<Vec<String>, ParseError> {
    let mut orphans = Vec::new();
    for (index, line) in output.lines().enumerate() {
        let name = line.trim();
        if name.is_empty() {
            continue;
        }
        if !is_valid_pacman_name(name) {
            return Err(ParseError::InvalidLine {
                number: index + 1,
                content: name.to_string(),
            });
        }
        orphans.push(name.to_string());
    }
    Ok(orphans)
}

/// Decide se há reinicialização pendente: `running` vem de `/proc/sys/kernel/osrelease` e
/// `modules_dirs` são os nomes em `/usr/lib/modules`. O pacote `linux` apaga a pasta da versão
/// antiga ao atualizar; se a do kernel em uso sumiu, ele foi atualizado e ainda não reiniciou.
/// Nomes fora do alfabeto de versão são descartados (vão para a tela).
pub fn kernel_state(running: &str, modules_dirs: &[String]) -> KernelState {
    let running = running.trim();
    if !is_kernel_name(running) {
        return KernelState::Unknown;
    }
    let mut installed: Vec<String> = modules_dirs
        .iter()
        .filter(|dir| is_kernel_name(dir))
        .cloned()
        .collect();
    if installed.is_empty() {
        return KernelState::Unknown;
    }
    if installed.iter().any(|dir| dir == running) {
        return KernelState::NotNeeded;
    }
    installed.sort();
    KernelState::Needed {
        running: running.to_string(),
        installed,
    }
}

/// Levanta a saúde. `running_kernel` e `modules_dirs` vêm do chamador (ele lê `/proc` e
/// `/usr/lib/modules`), para o core não tocar no sistema de arquivos.
pub fn collect_health(
    runner: &dyn CommandRunner,
    running_kernel: &str,
    modules_dirs: &[String],
) -> Result<Health, InventoryError> {
    // Sem `systemctl` (sem systemd) é estado normal: `None`. Qualquer outra falha é erro, não
    // "nenhuma unidade".
    let failed_units = match runner.run("systemctl", &SYSTEMCTL_FAILED) {
        Ok(output) => Some(parse_failed_units(&output)?),
        Err(RunnerError::NotFound { .. }) => None,
        Err(erro) => return Err(erro.into()),
    };
    // `pacman -Qdtq` sai com 1 e saída vazia quando não há órfão (medido).
    let orphans = parse_orphans(&run_or_empty(runner, "pacman", &["-Qdtq"], 1)?)?;
    Ok(Health {
        failed_units,
        kernel: kernel_state(running_kernel, modules_dirs),
        orphans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SYSTEMCTL_FAILED: &str = include_str!("../tests/fixtures/systemctl_failed.txt");

    fn v(itens: &[&str]) -> Vec<String> {
        itens.iter().map(|s| s.to_string()).collect()
    }

    fn unidade(name: &str, sub: &str) -> FailedUnit {
        FailedUnit {
            name: name.into(),
            sub: sub.into(),
        }
    }

    fn falhou(programa: &str, code: i32) -> RunnerError {
        RunnerError::Failed {
            program: programa.into(),
            code: Some(code),
        }
    }

    fn ausente(programa: &str) -> RunnerError {
        RunnerError::NotFound {
            program: programa.into(),
        }
    }

    /// Runner falso: responde por programa e guarda as chamadas.
    struct Falso {
        systemctl: Result<String, RunnerError>,
        pacman: Result<String, RunnerError>,
        chamadas: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl Falso {
        fn saudavel() -> Self {
            Self {
                systemctl: Ok(String::new()),
                pacman: Err(falhou("pacman", 1)),
                chamadas: RefCell::new(vec![]),
            }
        }
        fn com_systemctl(mut self, resposta: Result<String, RunnerError>) -> Self {
            self.systemctl = resposta;
            self
        }
        fn com_pacman(mut self, resposta: Result<String, RunnerError>) -> Self {
            self.pacman = resposta;
            self
        }
    }

    impl CommandRunner for Falso {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, RunnerError> {
            self.chamadas.borrow_mut().push((
                program.to_string(),
                args.iter().map(|a| a.to_string()).collect(),
            ));
            match program {
                "systemctl" => self.systemctl.clone(),
                "pacman" => self.pacman.clone(),
                outro => panic!("programa inesperado: {outro}"),
            }
        }
    }

    // ---- systemctl --failed ----

    #[test]
    fn unidade_falha_real_vira_nome_e_estado() {
        assert_eq!(
            parse_failed_units(SYSTEMCTL_FAILED).unwrap(),
            vec![unidade("nodus-medida.service", "failed")]
        );
    }

    #[test]
    fn saida_vazia_e_nenhuma_unidade() {
        assert_eq!(parse_failed_units("").unwrap(), vec![]);
    }

    #[test]
    fn varias_unidades_e_descricao_com_espaco_e_ignorada() {
        let saida = "a.service loaded failed failed Servico A [x] (y)\n\
                     b.timer loaded failed failed Timer com varias palavras\n";
        assert_eq!(
            parse_failed_units(saida).unwrap(),
            vec![unidade("a.service", "failed"), unidade("b.timer", "failed")]
        );
    }

    #[test]
    fn descricao_com_controle_nao_derruba_e_nao_aparece() {
        let saida = "a.service loaded failed failed Desc \u{1b}[2J oculta\n";
        let unidades = parse_failed_units(saida).unwrap();
        assert_eq!(unidades, vec![unidade("a.service", "failed")]);
        let json = serde_json::to_string(&unidades).unwrap();
        assert!(!json.contains("oculta") && !json.contains("2J"), "{json}");
    }

    #[test]
    fn nome_de_unidade_com_controle_e_recusado() {
        let mut falhas = Vec::new();
        for c in ['\u{1b}', '\u{7}', '\u{7f}', '\u{9b}'] {
            let saida = format!("a{c}b.service loaded failed failed d\n");
            if parse_failed_units(&saida).is_ok() {
                falhas.push(format!("{c:?} no nome foi aceito"));
            }
        }
        assert!(falhas.is_empty(), "{falhas:?}");
    }

    #[test]
    fn nome_de_unidade_fora_do_alfabeto_e_recusado() {
        let mut falhas = Vec::new();
        for ruim in [
            "a;b.service",
            "a$b.service",
            "a/b.service",
            "semponto",
            "a|b.timer",
        ] {
            let saida = format!("{ruim} loaded failed failed d\n");
            if parse_failed_units(&saida).is_ok() {
                falhas.push(format!("{ruim:?} foi aceito"));
            }
        }
        assert!(falhas.is_empty(), "{falhas:?}");
    }

    #[test]
    fn nome_de_unidade_com_arroba_e_barra_invertida_passa() {
        // Instâncias (`getty@tty1.service`) e nomes escapados (`dev-disk-by\x2dlabel.device`).
        let saida = "getty@tty1.service loaded failed failed Getty\n\
                     dev-disk-by\\x2dlabel-X.device loaded failed failed Disco\n";
        let unidades = parse_failed_units(saida).unwrap();
        assert_eq!(
            unidades,
            vec![
                unidade("getty@tty1.service", "failed"),
                unidade("dev-disk-by\\x2dlabel-X.device", "failed"),
            ]
        );
    }

    #[test]
    fn linha_com_menos_de_quatro_campos_e_recusada() {
        assert!(parse_failed_units("a.service loaded failed\n").is_err());
    }

    #[test]
    fn estado_da_unidade_fora_do_alfabeto_e_recusado() {
        let mut falhas = Vec::new();
        for ruim in ["Failed", "fail\u{1b}ed", "fail3", "fail;", "\u{9b}x"] {
            let saida = format!("a.service loaded failed {ruim} d\n");
            if parse_failed_units(&saida).is_ok() {
                falhas.push(format!("{ruim:?} foi aceito"));
            }
        }
        assert!(falhas.is_empty(), "{falhas:?}");
    }

    #[test]
    fn estado_com_hifen_passa() {
        let unidades = parse_failed_units("a.service loaded failed start-limit d\n").unwrap();
        assert_eq!(unidades, vec![unidade("a.service", "start-limit")]);
    }

    #[test]
    fn saida_sem_plain_com_bolinha_e_recusada_e_nao_lida_errado() {
        let saida = "● a.service loaded failed failed Desc\n";
        assert!(parse_failed_units(saida).is_err());
    }

    // ---- pacman -Qdtq ----

    #[test]
    fn orfaos_um_nome_por_linha() {
        assert_eq!(
            parse_orphans("foo\nbar-baz\nlib32-x\n").unwrap(),
            v(&["foo", "bar-baz", "lib32-x"])
        );
    }

    #[test]
    fn orfaos_vazio_e_linha_em_branco_sao_nenhum() {
        assert_eq!(parse_orphans("").unwrap(), Vec::<String>::new());
        assert_eq!(parse_orphans("\n\nfoo\n\n").unwrap(), v(&["foo"]));
    }

    #[test]
    fn nome_de_orfao_invalido_e_recusado() {
        let mut falhas = Vec::new();
        for ruim in ["\u{1b}[31mx", "-Rns", "Zsh", "a b", "a;b"] {
            if parse_orphans(&format!("ok\n{ruim}\n")).is_ok() {
                falhas.push(format!("{ruim:?} foi aceito"));
            }
        }
        assert!(falhas.is_empty(), "{falhas:?}");
    }

    // ---- kernel ----

    #[test]
    fn pasta_do_kernel_em_uso_presente_nao_pede_reinicio() {
        assert_eq!(
            kernel_state("7.3.5-arch1-1", &v(&["7.3.5-arch1-1"])),
            KernelState::NotNeeded
        );
    }

    #[test]
    fn pasta_do_kernel_em_uso_ausente_pede_reinicio() {
        assert_eq!(
            kernel_state("7.3.5-arch1-1", &v(&["7.3.6-arch1-2"])),
            KernelState::Needed {
                running: "7.3.5-arch1-1".into(),
                installed: v(&["7.3.6-arch1-2"]),
            }
        );
    }

    #[test]
    fn dois_kernels_instalados_e_o_em_uso_entre_eles_nao_pede_reinicio() {
        let dirs = v(&["6.12.5-lts", "7.3.5-arch1-1"]);
        assert_eq!(kernel_state("6.12.5-lts", &dirs), KernelState::NotNeeded);
    }

    #[test]
    fn instalados_saem_ordenados() {
        assert_eq!(
            kernel_state("1.0", &v(&["7.3.6-arch1-2", "6.12.5-lts"])),
            KernelState::Needed {
                running: "1.0".into(),
                installed: v(&["6.12.5-lts", "7.3.6-arch1-2"]),
            }
        );
    }

    #[test]
    fn nome_do_kernel_com_quebra_de_linha_do_proc_e_aparado() {
        assert_eq!(
            kernel_state("7.3.5-arch1-1\n", &v(&["7.3.5-arch1-1"])),
            KernelState::NotNeeded
        );
    }

    #[test]
    fn so_o_nome_exato_vale_prefixo_nao() {
        assert_eq!(
            kernel_state("7.3.5", &v(&["7.3.5-arch1-1"])),
            KernelState::Needed {
                running: "7.3.5".into(),
                installed: v(&["7.3.5-arch1-1"]),
            }
        );
    }

    #[test]
    fn sem_pastas_nao_da_para_decidir() {
        assert_eq!(kernel_state("7.3.5-arch1-1", &[]), KernelState::Unknown);
    }

    #[test]
    fn nome_do_kernel_em_uso_estranho_ou_vazio_nao_da_para_decidir() {
        let mut falhas = Vec::new();
        for ruim in ["", "  \n", "7.3\u{1b}[2J", "a b", "a/b"] {
            if kernel_state(ruim, &v(&["7.3.6-arch1-2"])) != KernelState::Unknown {
                falhas.push(format!("{ruim:?} foi decidido"));
            }
        }
        assert!(falhas.is_empty(), "{falhas:?}");
    }

    #[test]
    fn pasta_com_nome_estranho_e_descartada_e_se_sobra_nada_e_desconhecido() {
        assert_eq!(
            kernel_state("1.0", &v(&["7.3.6-arch1-2", "\u{1b}[2Jx"])),
            KernelState::Needed {
                running: "1.0".into(),
                installed: v(&["7.3.6-arch1-2"]),
            }
        );
        assert_eq!(
            kernel_state("1.0", &v(&["\u{1b}[2Jx", "a b"])),
            KernelState::Unknown
        );
    }

    // ---- collect_health ----

    #[test]
    fn maquina_saudavel_e_os_comandos_exatos() {
        let runner = Falso::saudavel();
        let saude = collect_health(&runner, "7.3.5-arch1-1", &v(&["7.3.5-arch1-1"])).unwrap();
        assert_eq!(
            saude,
            Health {
                failed_units: Some(vec![]),
                kernel: KernelState::NotNeeded,
                orphans: vec![],
            }
        );
        assert_eq!(
            *runner.chamadas.borrow(),
            vec![
                (
                    "systemctl".to_string(),
                    v(&["--failed", "--plain", "--no-legend", "--no-pager"])
                ),
                ("pacman".to_string(), v(&["-Qdtq"])),
            ]
        );
    }

    #[test]
    fn unidades_orfaos_e_kernel_juntos() {
        let runner = Falso::saudavel()
            .com_systemctl(Ok(SYSTEMCTL_FAILED.to_string()))
            .com_pacman(Ok("foo\nbar\n".to_string()));
        let saude = collect_health(&runner, "7.3.5-arch1-1", &v(&["7.3.6-arch1-2"])).unwrap();
        assert_eq!(
            saude,
            Health {
                failed_units: Some(vec![unidade("nodus-medida.service", "failed")]),
                kernel: KernelState::Needed {
                    running: "7.3.5-arch1-1".into(),
                    installed: v(&["7.3.6-arch1-2"]),
                },
                orphans: v(&["foo", "bar"]),
            }
        );
    }

    #[test]
    fn sem_systemctl_e_none_e_o_resto_segue() {
        let runner = Falso::saudavel().com_systemctl(Err(ausente("systemctl")));
        let saude = collect_health(&runner, "1.0", &v(&["1.0"])).unwrap();
        assert_eq!(saude.failed_units, None);
        assert_eq!(saude.kernel, KernelState::NotNeeded);
    }

    #[test]
    fn systemctl_que_falha_e_erro_nao_e_nenhuma_unidade() {
        let runner = Falso::saudavel().com_systemctl(Err(falhou("systemctl", 1)));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"])).is_err());
    }

    #[test]
    fn pacman_com_codigo_1_e_nenhum_orfao_mas_outro_codigo_e_erro() {
        let runner = Falso::saudavel().com_pacman(Err(falhou("pacman", 1)));
        assert_eq!(
            collect_health(&runner, "1.0", &v(&["1.0"]))
                .unwrap()
                .orphans,
            Vec::<String>::new()
        );
        let runner = Falso::saudavel().com_pacman(Err(falhou("pacman", 2)));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"])).is_err());
    }

    #[test]
    fn sem_pacman_e_erro() {
        let runner = Falso::saudavel().com_pacman(Err(ausente("pacman")));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"])).is_err());
    }

    #[test]
    fn saida_de_unidade_invalida_vira_erro_de_leitura() {
        let runner = Falso::saudavel().com_systemctl(Ok("lixo\n".to_string()));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"])).is_err());
    }

    // ---- JSON ----

    #[test]
    fn o_json_tem_os_nomes_do_contrato() {
        let saude = Health {
            failed_units: Some(vec![unidade("a.service", "failed")]),
            kernel: KernelState::Needed {
                running: "1.0".into(),
                installed: v(&["2.0"]),
            },
            orphans: v(&["foo"]),
        };
        assert_eq!(
            serde_json::to_value(&saude).unwrap(),
            serde_json::json!({
                "failed_units": [{"name": "a.service", "sub": "failed"}],
                "kernel": {"status": "needed", "running": "1.0", "installed": ["2.0"]},
                "orphans": ["foo"],
            })
        );
        let sem_systemd = Health {
            failed_units: None,
            kernel: KernelState::NotNeeded,
            orphans: vec![],
        };
        assert_eq!(
            serde_json::to_value(&sem_systemd).unwrap(),
            serde_json::json!({
                "failed_units": null,
                "kernel": {"status": "not-needed"},
                "orphans": [],
            })
        );
    }
}
