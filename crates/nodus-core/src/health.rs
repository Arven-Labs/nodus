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

/// Arquivo que o `pacman` deixou ao lado de uma configuração em `/etc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfigFileKind {
    /// Versão nova de um arquivo que o usuário alterou: o `pacman` não sobrescreveu.
    Pacnew,
    /// Configuração de um pacote removido (ou do arquivo substituído).
    Pacsave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigFile {
    pub path: String,
    pub kind: ConfigFileKind,
}

/// Resultado da varredura de `/etc`. `unreadable_dirs` diz quantas pastas não deu para olhar:
/// "nenhum achado" só vale junto com a cobertura.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConfigScan {
    pub files: Vec<ConfigFile>,
    pub unreadable_dirs: usize,
}

/// O que a CLI viu ao percorrer `/etc`: caminhos de arquivos regulares e a contagem de pastas que
/// não deu para ler (sem permissão, ou fundas demais). O núcleo decide o que é `.pacnew`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EtcScan {
    pub paths: Vec<String>,
    pub unreadable_dirs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Health {
    /// `None`: sem `systemctl` (sistema sem systemd).
    pub failed_units: Option<Vec<FailedUnit>>,
    pub kernel: KernelState,
    pub orphans: Vec<String>,
    pub config: ConfigScan,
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
        let (Some(name), Some(_load), Some(_active), Some(sub)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid());
        };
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

/// `.pacnew` ou `.pacsave`? Só vale caminho absoluto, sem `..`, e nome com algo antes do sufixo
/// (`/etc/.pacnew` não é nada que o `pacman` crie). O `pacman` os cria ao lado de qualquer arquivo
/// de `backup=`, não só em `/etc`.
pub fn classify_config_file(path: &str) -> Option<ConfigFileKind> {
    let relativo = path.strip_prefix('/')?;
    if relativo.split('/').any(|parte| parte == "..") {
        return None;
    }
    let name = relativo.rsplit('/').next()?;
    let (stem, kind) = if let Some(stem) = name.strip_suffix(".pacnew") {
        (stem, ConfigFileKind::Pacnew)
    } else {
        (name.strip_suffix(".pacsave")?, ConfigFileKind::Pacsave)
    };
    (!stem.is_empty()).then_some(kind)
}

/// Filtra o que a CLI achou em `/etc`: só `.pacnew`/`.pacsave`, ordenados por caminho. O caminho
/// vai inteiro (é o que o usuário precisa); quem imprime passa por `plain`.
pub fn config_scan(scan: &EtcScan) -> ConfigScan {
    let mut files: Vec<ConfigFile> = scan
        .paths
        .iter()
        .filter_map(|path| {
            classify_config_file(path).map(|kind| ConfigFile {
                path: path.clone(),
                kind,
            })
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    ConfigScan {
        files,
        unreadable_dirs: scan.unreadable_dirs,
    }
}

/// Caminhos de backup de um pacote (seção `%BACKUP%` do arquivo `files` do banco local do
/// `pacman`, linhas `caminho<TAB>md5`) que ficam fora de `/etc`, como caminhos absolutos. Só a
/// seção `%BACKUP%` conta (termina na próxima linha `%...%`). Linha ruim (vazia, absoluta, com
/// componente `.`, vazio ou `..`, com caractere de controle) é ignorada sem perder as vizinhas.
pub fn parse_backup_outside_etc(files: &str) -> Vec<String> {
    let mut na_secao = false;
    let mut caminhos = Vec::new();
    for linha in files.lines() {
        if linha.starts_with('%') {
            na_secao = linha == "%BACKUP%";
            continue;
        }
        if !na_secao {
            continue;
        }
        let relativo = linha.split('\t').next().unwrap_or("");
        // Componente vazio, `.` ou `..` cobre: linha vazia, caminho absoluto (começa com `/`),
        // `//`, barra no fim, `./x` e `x/../y`. O libalpm grava caminhos canônicos, então qualquer
        // um deles é anomalia e a linha é ignorada (achado B-3).
        let invalido = relativo == "etc"
            || relativo.starts_with("etc/")
            || relativo.chars().any(char::is_control)
            || relativo
                .split('/')
                .any(|parte| parte.is_empty() || parte.starts_with('.'));
        if !invalido {
            caminhos.push(format!("/{relativo}"));
        }
    }
    caminhos
}

/// Levanta a saúde. `running_kernel`, `modules_dirs` e `etc` vêm do chamador (ele lê `/proc`,
/// `/usr/lib/modules` e `/etc`), para o core não tocar no sistema de arquivos.
pub fn collect_health(
    runner: &dyn CommandRunner,
    running_kernel: &str,
    modules_dirs: &[String],
    etc: &EtcScan,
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
        config: config_scan(etc),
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
        let saude = collect_health(
            &runner,
            "7.3.5-arch1-1",
            &v(&["7.3.5-arch1-1"]),
            &EtcScan::default(),
        )
        .unwrap();
        assert_eq!(
            saude,
            Health {
                failed_units: Some(vec![]),
                kernel: KernelState::NotNeeded,
                orphans: vec![],
                config: ConfigScan::default(),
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
        let etc = EtcScan {
            paths: v(&["/etc/pacman.conf.pacnew", "/etc/hostname"]),
            unreadable_dirs: 2,
        };
        let saude = collect_health(&runner, "7.3.5-arch1-1", &v(&["7.3.6-arch1-2"]), &etc).unwrap();
        assert_eq!(
            saude,
            Health {
                failed_units: Some(vec![unidade("nodus-medida.service", "failed")]),
                kernel: KernelState::Needed {
                    running: "7.3.5-arch1-1".into(),
                    installed: v(&["7.3.6-arch1-2"]),
                },
                orphans: v(&["foo", "bar"]),
                config: ConfigScan {
                    files: vec![arquivo("/etc/pacman.conf.pacnew", ConfigFileKind::Pacnew)],
                    unreadable_dirs: 2,
                },
            }
        );
    }

    #[test]
    fn sem_systemctl_e_none_e_o_resto_segue() {
        let runner = Falso::saudavel().com_systemctl(Err(ausente("systemctl")));
        let saude = collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default()).unwrap();
        assert_eq!(saude.failed_units, None);
        assert_eq!(saude.kernel, KernelState::NotNeeded);
    }

    #[test]
    fn systemctl_que_falha_e_erro_nao_e_nenhuma_unidade() {
        let runner = Falso::saudavel().com_systemctl(Err(falhou("systemctl", 1)));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default()).is_err());
    }

    #[test]
    fn pacman_com_codigo_1_e_nenhum_orfao_mas_outro_codigo_e_erro() {
        let runner = Falso::saudavel().com_pacman(Err(falhou("pacman", 1)));
        assert_eq!(
            collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default())
                .unwrap()
                .orphans,
            Vec::<String>::new()
        );
        let runner = Falso::saudavel().com_pacman(Err(falhou("pacman", 2)));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default()).is_err());
    }

    #[test]
    fn sem_pacman_e_erro() {
        let runner = Falso::saudavel().com_pacman(Err(ausente("pacman")));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default()).is_err());
    }

    #[test]
    fn saida_de_unidade_invalida_vira_erro_de_leitura() {
        let runner = Falso::saudavel().com_systemctl(Ok("lixo\n".to_string()));
        assert!(collect_health(&runner, "1.0", &v(&["1.0"]), &EtcScan::default()).is_err());
    }

    // ---- .pacnew / .pacsave ----

    fn arquivo(path: &str, kind: ConfigFileKind) -> ConfigFile {
        ConfigFile {
            path: path.into(),
            kind,
        }
    }

    fn etc(paths: &[&str], unreadable_dirs: usize) -> EtcScan {
        EtcScan {
            paths: v(paths),
            unreadable_dirs,
        }
    }

    #[test]
    fn pacnew_e_pacsave_sao_reconhecidos_pelo_sufixo() {
        assert_eq!(
            classify_config_file("/etc/pacman.conf.pacnew"),
            Some(ConfigFileKind::Pacnew)
        );
        assert_eq!(
            classify_config_file("/etc/pacman.d/mirrorlist.pacsave"),
            Some(ConfigFileKind::Pacsave)
        );
    }

    #[test]
    fn o_que_o_pacman_nao_cria_e_ignorado() {
        let mut erros = vec![];
        for caminho in [
            "/etc/x.pacnewx",
            "/etc/x.pacnew.bak",
            "/etc/xpacnew",
            "/etc/x.pacorig",
            "/etc/.pacnew",
            "/etc/.pacsave",
            "/etc/a/.pacnew",
            "/etc/a.pacnew/.pacsave",
            "/etc/pacnew",
            "/etc/dir.pacnew/",
            "/etc/hostname",
            "",
        ] {
            if let Some(tipo) = classify_config_file(caminho) {
                erros.push(format!("{caminho:?} virou {tipo:?}"));
            }
        }
        assert!(erros.is_empty(), "{erros:?}");
    }

    #[test]
    fn so_vale_caminho_absoluto_e_sem_ponto_ponto() {
        let mut erros = vec![];
        for caminho in [
            "etc/x.pacnew",
            "x.pacnew",
            "./x.pacnew",
            "/etc",
            "/usr/../etc/x.pacnew",
            "/usr/x/../y.pacnew",
            "/../x.pacnew",
        ] {
            if let Some(tipo) = classify_config_file(caminho) {
                erros.push(format!("{caminho:?} virou {tipo:?}"));
            }
        }
        assert!(erros.is_empty(), "{erros:?}");
    }

    #[test]
    fn fora_de_etc_vale_se_for_absoluto() {
        let mut erros = vec![];
        for (caminho, esperado) in [
            (
                "/usr/share/icons/default/index.theme.pacnew",
                ConfigFileKind::Pacnew,
            ),
            ("/var/lib/krb5kdc/kdc.conf.pacsave", ConfigFileKind::Pacsave),
            (
                "/usr/lib/avahi/service-types.db.pacnew",
                ConfigFileKind::Pacnew,
            ),
            ("/etcx/x.pacnew", ConfigFileKind::Pacnew),
            ("/usr/etc/x.pacsave", ConfigFileKind::Pacsave),
            // `..` só recusa quando é uma parte inteira do caminho, não dentro de um nome.
            ("/usr/lib/a..b.conf.pacnew", ConfigFileKind::Pacnew),
        ] {
            let tipo = classify_config_file(caminho);
            if tipo != Some(esperado) {
                erros.push(format!("{caminho:?} deu {tipo:?}, esperado {esperado:?}"));
            }
        }
        assert!(erros.is_empty(), "{erros:?}");
    }

    // ---- lista de backup do banco do pacman ----

    /// Cópia do `files` real de `avahi` (Arch, 2026-12-02), enxuta: o início de `%FILES%` e o fim
    /// de `%BACKUP%`, com a linha de fora de `/etc` no meio dos de dentro (valores copiados de
    /// `/var/lib/pacman/local/avahi-1:0.9rc5-2/files`).
    const FILES_AVAHI: &str = "%FILES%\n\
        etc/\n\
        etc/avahi/\n\
        usr/lib/avahi/\n\
        usr/lib/avahi/service-types.db\n\
        \n\
        %BACKUP%\n\
        etc/avahi/hosts\t186990ae1edac95a88dbef6a36a07716\n\
        etc/avahi/avahi-dnsconfd.action\tc5f1d00d1c40604d91dabd4d1aa7e7ab\n\
        usr/lib/avahi/service-types.db\ta227bb9772db69a92f7998db6a58e597\n\
        \n";

    #[test]
    fn backup_fora_de_etc_vem_como_caminho_absoluto() {
        assert_eq!(
            parse_backup_outside_etc(FILES_AVAHI),
            v(&["/usr/lib/avahi/service-types.db"])
        );
    }

    #[test]
    fn varios_fora_de_etc_saem_na_ordem_do_arquivo() {
        let files = "%BACKUP%\n\
            usr/share/icons/default/index.theme\t1a9667ab2fb40b97c346b46ca5abc49c\n\
            etc/x\t00\n\
            var/lib/krb5kdc/kdc.conf\t31d9294b735f6ac0c94efd549ff0516e\n";
        assert_eq!(
            parse_backup_outside_etc(files),
            v(&[
                "/usr/share/icons/default/index.theme",
                "/var/lib/krb5kdc/kdc.conf"
            ])
        );
    }

    #[test]
    fn so_com_backup_dentro_de_etc_nao_sobra_nada() {
        let files = "%FILES%\nusr/lib/x\n\n%BACKUP%\netc/avahi/hosts\t00\n";
        assert!(parse_backup_outside_etc(files).is_empty());
        // O controle: o mesmo arquivo com uma linha de fora de `/etc` devolve essa linha.
        let com_fora = format!("{files}usr/lib/x\t00\n");
        assert_eq!(parse_backup_outside_etc(&com_fora), v(&["/usr/lib/x"]));
    }

    #[test]
    fn so_a_secao_backup_conta() {
        // `%FILES%` lista `usr/lib/avahi/service-types.db` e não é backup; outra seção depois do
        // `%BACKUP%` também não é.
        let files = "%FILES%\nusr/lib/a\n\n%BACKUP%\nusr/lib/b\t00\n\n%OUTRA%\nusr/lib/c\t00\n";
        assert_eq!(parse_backup_outside_etc(files), v(&["/usr/lib/b"]));
        assert!(parse_backup_outside_etc("%FILES%\nusr/lib/a\n").is_empty());
        assert!(parse_backup_outside_etc("").is_empty());
    }

    #[test]
    fn linha_de_backup_invalida_e_ignorada_e_as_validas_ficam() {
        let mut erros = vec![];
        for ruim in [
            "../etc/passwd\t00",
            "usr/../etc/x\t00",
            "usr/lib/..\t00",
            // Caminho não canônico (achado B-3): o libalpm os normaliza, então são anomalia, e
            // `./etc/foo` não pode passar por "fora de /etc" nem duplicar o achado de `/etc`.
            "./etc/foo\t00",
            "./usr/lib/x\t00",
            "usr/./lib/x\t00",
            "usr//lib/x\t00",
            "usr/lib/x/\t00",
            ".\t00",
            "/usr/lib/absoluto\t00",
            "usr/lib/a\u{1b}b\t00",
            "usr/lib/a\rb\t00",
            "\t00",
            "etc\t00",
            "",
        ] {
            let files = format!("%BACKUP%\nusr/lib/ok1\t00\n{ruim}\nusr/lib/ok2\t00\n");
            let achado = parse_backup_outside_etc(&files);
            if achado != v(&["/usr/lib/ok1", "/usr/lib/ok2"]) {
                erros.push(format!("{ruim:?} deu {achado:?}"));
            }
        }
        assert!(erros.is_empty(), "{erros:?}");
    }

    #[test]
    fn linha_sem_tab_vale_pelo_caminho_inteiro_e_etcx_nao_e_etc() {
        // `.keep` e `a.b` têm ponto no nome, mas não são o componente `.`: valem (B-3 só recusa
        // `.` e vazio como componente inteiro).
        let files = "%BACKUP%\nusr/lib/sem-md5\netcx/y\t00\nusr/lib/a..b.conf\t00\nusr/lib/.keep\t00\nusr/lib/a.b\t00\n";
        assert_eq!(
            parse_backup_outside_etc(files),
            v(&[
                "/usr/lib/sem-md5",
                "/etcx/y",
                "/usr/lib/a..b.conf",
                "/usr/lib/.keep",
                "/usr/lib/a.b"
            ])
        );
    }

    #[test]
    fn nome_com_pontos_e_subpasta_funda_valem() {
        assert_eq!(
            classify_config_file("/etc/a/b/c/ssh_config.d.pacnew"),
            Some(ConfigFileKind::Pacnew)
        );
        // O nome do arquivo (depois da última barra) é que não pode ficar só com o sufixo.
        assert_eq!(
            classify_config_file("/etc/a.pacnew/b.pacsave"),
            Some(ConfigFileKind::Pacsave)
        );
    }

    #[test]
    fn varredura_filtra_e_ordena_por_caminho() {
        let achado = config_scan(&etc(
            &[
                "/etc/pacman.d/mirrorlist.pacsave",
                "/etc/hostname",
                "/etc/a.pacnew",
                "fora.pacnew",
                "/usr/../etc/b.pacnew",
                "/usr/lib/avahi/service-types.db.pacnew",
                "/etc/pacman.conf.pacnew",
            ],
            0,
        ));
        assert_eq!(
            achado.files,
            vec![
                arquivo("/etc/a.pacnew", ConfigFileKind::Pacnew),
                arquivo("/etc/pacman.conf.pacnew", ConfigFileKind::Pacnew),
                arquivo("/etc/pacman.d/mirrorlist.pacsave", ConfigFileKind::Pacsave),
                arquivo(
                    "/usr/lib/avahi/service-types.db.pacnew",
                    ConfigFileKind::Pacnew
                ),
            ]
        );
    }

    #[test]
    fn sem_achado_e_sem_pulada_e_varredura_vazia() {
        assert_eq!(config_scan(&EtcScan::default()), ConfigScan::default());
        assert_eq!(
            config_scan(&etc(&["/etc/hostname", "/etc/fstab"], 0)),
            ConfigScan::default()
        );
    }

    #[test]
    fn pastas_puladas_aparecem_mesmo_sem_achado() {
        let achado = config_scan(&etc(&["/etc/hostname"], 3));
        assert_eq!(achado.unreadable_dirs, 3);
        assert!(achado.files.is_empty());
    }

    #[test]
    fn controle_no_caminho_o_nucleo_mantem_e_o_render_neutraliza() {
        let achado = config_scan(&etc(&["/etc/a\u{1b}[2Jb.pacnew"], 0));
        assert_eq!(
            achado.files,
            vec![arquivo("/etc/a\u{1b}[2Jb.pacnew", ConfigFileKind::Pacnew)]
        );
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
            config: ConfigScan {
                files: vec![
                    arquivo("/etc/a.pacnew", ConfigFileKind::Pacnew),
                    arquivo("/etc/b.pacsave", ConfigFileKind::Pacsave),
                ],
                unreadable_dirs: 4,
            },
        };
        assert_eq!(
            serde_json::to_value(&saude).unwrap(),
            serde_json::json!({
                "failed_units": [{"name": "a.service", "sub": "failed"}],
                "kernel": {"status": "needed", "running": "1.0", "installed": ["2.0"]},
                "orphans": ["foo"],
                "config": {
                    "files": [
                        {"path": "/etc/a.pacnew", "kind": "pacnew"},
                        {"path": "/etc/b.pacsave", "kind": "pacsave"},
                    ],
                    "unreadable_dirs": 4,
                },
            })
        );
        let sem_systemd = Health {
            failed_units: None,
            kernel: KernelState::NotNeeded,
            orphans: vec![],
            config: ConfigScan::default(),
        };
        assert_eq!(
            serde_json::to_value(&sem_systemd).unwrap(),
            serde_json::json!({
                "failed_units": null,
                "kernel": {"status": "not-needed"},
                "orphans": [],
                "config": {"files": [], "unreadable_dirs": 0},
            })
        );
    }
}
