// Ações que ESCREVEM, lançadas pela GUI (ADR 0027): nenhuma roda no processo da GUI. O botão abre um terminal já rodando
// `nodusctl <comando>`, e a CLI segue dona do plano, do `[s/N]` e do `sudo`. Lista fechada e separada da de leitura (`Allowed`).

use crate::nodusctl::{check_version, resolve_machine, resolve_preset, CmdError, DEFAULT_TIMEOUT};
use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// O script do `sh -c`: roda o comando (`"$@"`), mostra o código de saída e espera o Enter, para a janela não fechar e levar o
/// resultado junto. É uma **constante de uma linha**: os dados (o `nodusctl`, o preset) entram só como parâmetros posicionais,
/// nunca no texto do script. Um caminho como `x'; rm -rf ~; '` é, para o `sh`, um valor de `$1`, não código.
pub const WRAPPER: &str = r#""$@"; code=$?; printf '\nFim (código %s). Enter para fechar.' "$code"; read _"#;

/// As ações que escrevem, em lista fechada. Só o nome exato entra; cada uma tem os argumentos fixos. A tela pode mandar um número
/// (`u32`, o mesmo tipo da CLI: um inteiro não tem sintaxe para escapar de nada) ou um **caminho**, e este só vale se for idêntico a
/// um item da lista que a própria CLI produz na hora (ADR 0028). O arquivo do preset vem de `NODUS_PRESET`, lido no Rust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `nodusctl preset apply <NODUS_PRESET>`: roda `sudo pacman -S` e `flatpak install` dentro do terminal, com a confirmação da CLI.
    PresetApply,
    /// `nodusctl history undo <n>`, `n >= 1`: o `sudo pacman -Rs` (ou a reversão de dotfile) é da CLI, que simula, mostra o plano e
    /// confirma dentro do terminal. O histórico só acrescenta, então o número de uma entrada não muda.
    HistoryUndo(u32),
    /// `nodusctl preset adopt <NODUS_PRESET>`: a CLI pergunta item a item (`s/N/i/q`) dentro do terminal e só então acrescenta ao
    /// preset (e ao `config.toml`, no `i`). Escrita sem root.
    PresetAdopt,
    /// `nodusctl workspace unset`: apaga a escolha gravada no `config.toml` (escrita sem root, sem preset). A CLI **não pergunta**
    /// nada; o terminal só mostra o resultado. É reversível com `workspace set`.
    WorkspaceUnset,
    /// `nodusctl workspace set -- <pasta>`: grava a pasta no `config.toml` (escrita sem root, sem preset). A pasta vem da tela e só
    /// chega aqui depois de `run` conferir que ela é um dos `candidates` de `nodusctl workspace --json` (ADR 0028). A CLI **não
    /// pergunta** nada.
    WorkspaceSet(String),
    /// `nodusctl dotfiles adopt -- <caminho>`: copia o arquivo para a pasta-fonte e troca o original por um symlink (escrita sem root).
    /// O caminho vem da tela e só chega aqui depois de `run` conferir que é uma entrada `file` de `nodusctl dotfiles --json`
    /// (ADR 0028). A CLI mostra o plano e **pergunta** `[s/N]` no terminal.
    DotfilesAdopt(String),
    /// `nodusctl dotfiles link -- <caminho>`: liga no HOME um arquivo que já está na pasta-fonte (máquina nova). O caminho vem da tela
    /// e só chega aqui depois de `run` conferir que é uma entrada `missing` de `nodusctl dotfiles --json` (ADR 0028). A GUI não vê a
    /// pasta-fonte: se o arquivo não estiver lá, a CLI recusa no terminal. A CLI mostra o plano e **pergunta** `[s/N]`.
    DotfilesLink(String),
    /// `nodusctl dotfiles link --all`: o lote da lista curada (ADR 0030). Sem argumento vindo da tela: quem decide o que entra no
    /// lote é a CLI, que mostra um plano, pula o que não dá e **pergunta** `[s/N]` no terminal. Escrita sem root, sem preset.
    DotfilesLinkAll,
    /// `nodusctl snapshot`: grava o JSON da máquina na pasta-fonte (escrita sem root, sem preset, sem máquina). Sem argumento vindo da
    /// tela: o rótulo é o hostname, decidido pela CLI (`--name` seria um argumento livre numa escrita, ADR 0028). A CLI **não
    /// pergunta** nada; regravar dá o mesmo conteúdo. O commit é do dono.
    Snapshot,
    /// `nodusctl preset unignore -- <nome>`: tira um nome da lista de ignorados do `config.toml` (escrita sem root). O nome vem da
    /// tela e só chega aqui depois de `run` conferir que é um item de `ignored` de `nodusctl preset suggest --json`, relido agora
    /// (ADR 0028). Usa `NODUS_PRESET` só para essa leitura. A CLI **não pergunta** nada; é reversível (`preset adopt` com `i`).
    PresetUnignore(String),
    /// `nodusctl repos sync`: faz `fetch` e avança com `merge --ff-only` os repositórios do workspace que dá (ADR 0034). Sem argumento
    /// vindo da tela (nada de `--only`): quem decide o que entra é a CLI, que mostra o plano, pula o que não dá e **pergunta** `[s/N]`
    /// no terminal. Escrita sem root, sem preset, sem máquina.
    ReposSync,
    /// `nodusctl updates apply`: atualiza o sistema (`sudo pacman -Syu` e `flatpak update`, ADR 0037). Sem argumento vindo da tela
    /// (nada de `--json`): quem mostra o plano e **pergunta** `[s/N]` (e o `[Y/n]` do pacman) é a CLI, no terminal. Escrita com root,
    /// sem preset, sem máquina.
    UpdatesApply,
}

impl Action {
    /// Nome exato mais o caminho vindo da tela. Só `workspace_set` define argumento de caminho; nas outras ações um caminho é
    /// recusado, não ignorado. Esta função só confere a forma: quem confere o caminho contra a lista da CLI é `run`.
    pub fn parse_path(name: &str, path: String) -> Result<Self, CmdError> {
        match name {
            "workspace_set" => Ok(Self::WorkspaceSet(path)),
            "dotfiles_adopt" => Ok(Self::DotfilesAdopt(path)),
            "dotfiles_link" => Ok(Self::DotfilesLink(path)),
            "preset_unignore" => Ok(Self::PresetUnignore(path)),
            "preset_apply" | "preset_adopt" | "workspace_unset" | "history_undo" | "dotfiles_link_all" | "snapshot" | "repos_sync" | "updates_apply" => {
                Err(CmdError::new("invalid_argument", format!("a ação {name:?} não recebe caminho")))
            }
            _ => Err(CmdError::new("not_allowed", format!("ação não permitida: {name:?}"))),
        }
    }

    /// Nome exato mais o argumento numérico: `history_undo` exige `n >= 1`, e as demais recusam qualquer `n` (argumento que a ação
    /// não definiu é recusado, não ignorado).
    pub fn parse(name: &str, n: Option<u32>) -> Result<Self, CmdError> {
        match (name, n) {
            ("preset_apply", None) => Ok(Self::PresetApply),
            ("preset_adopt", None) => Ok(Self::PresetAdopt),
            ("workspace_unset", None) => Ok(Self::WorkspaceUnset),
            ("dotfiles_link_all", None) => Ok(Self::DotfilesLinkAll),
            ("snapshot", None) => Ok(Self::Snapshot),
            ("repos_sync", None) => Ok(Self::ReposSync),
            ("updates_apply", None) => Ok(Self::UpdatesApply),
            ("history_undo", Some(n)) if n >= 1 => Ok(Self::HistoryUndo(n)),
            // `workspace_set` sem caminho (ou com `n`): a ação não existe sem o caminho, que entra por `parse_path`.
            ("preset_apply" | "preset_adopt" | "workspace_unset" | "workspace_set" | "dotfiles_adopt" | "dotfiles_link" | "dotfiles_link_all" | "snapshot" | "repos_sync" | "updates_apply" | "preset_unignore" | "history_undo", _) => {
                Err(CmdError::new("invalid_argument", format!("argumento inválido para a ação {name:?}: {n:?}")))
            }
            _ => Err(CmdError::new("not_allowed", format!("ação não permitida: {name:?}"))),
        }
    }

    /// Os argumentos fixos. No `PresetApply`, o caminho do arquivo é acrescentado depois, por `run`.
    pub fn args(&self) -> Vec<String> {
        match self {
            Self::PresetApply => vec!["preset".into(), "apply".into()],
            Self::HistoryUndo(n) => vec!["history".into(), "undo".into(), n.to_string()],
            Self::PresetAdopt => vec!["preset".into(), "adopt".into()],
            Self::WorkspaceUnset => vec!["workspace".into(), "unset".into()],
            // O `--` encerra as opções: uma pasta chamada `-x` é a pasta, não uma flag.
            Self::WorkspaceSet(path) => vec!["workspace".into(), "set".into(), "--".into(), path.clone()],
            Self::DotfilesAdopt(path) => vec!["dotfiles".into(), "adopt".into(), "--".into(), path.clone()],
            Self::DotfilesLink(path) => vec!["dotfiles".into(), "link".into(), "--".into(), path.clone()],
            Self::DotfilesLinkAll => vec!["dotfiles".into(), "link".into(), "--all".into()],
            Self::Snapshot => vec!["snapshot".into()],
            Self::PresetUnignore(name) => vec!["preset".into(), "unignore".into(), "--".into(), name.clone()],
            Self::ReposSync => vec!["repos".into(), "sync".into()],
            Self::UpdatesApply => vec!["updates".into(), "apply".into()],
        }
    }
}

/// Os terminais que a GUI sabe abrir: só o que foi **medido** (ADR 0027). As flags de `-e` diferem entre emuladores, então cada
/// um novo entra aqui depois de medido; qualquer outro cai no fallback (mostrar o comando).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terminal {
    /// Medido em 2026-11-19 (konsole 26.08.3): `-e <cmd> <args...>` entrega os argumentos intactos, com tty e o ambiente herdado;
    /// o processo do `konsole` só termina quando a janela fecha.
    Konsole,
}

impl Terminal {
    const ALL: [Terminal; 1] = [Terminal::Konsole];

    fn name(self) -> &'static str {
        match self {
            Self::Konsole => "konsole",
        }
    }

    fn from_file_name(name: Option<&OsStr>) -> Option<Self> {
        let name = name?.to_str()?;
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// O que vem antes do comando a executar.
    fn before_command(self) -> &'static [&'static str] {
        match self {
            Self::Konsole => &["-e"],
        }
    }
}

/// Arquivo comum com bit de execução (segue symlink).
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `NODUS_TERMINAL` (caminho absoluto, de um arquivo executável cujo nome está na tabela) ou, sem ela, a busca no `PATH` só dos
/// nomes da tabela (entradas relativas do `PATH` são ignoradas: apontariam para o diretório atual). `Ok(None)` é o fallback.
fn find_terminal(env_value: Option<OsString>, path: Option<OsString>) -> Result<Option<(PathBuf, Terminal)>, CmdError> {
    if let Some(value) = env_value {
        let candidate = PathBuf::from(value);
        let known = Terminal::from_file_name(candidate.file_name());
        return match known {
            Some(terminal) if candidate.is_absolute() && is_executable_file(&candidate) => Ok(Some((candidate, terminal))),
            _ => Err(CmdError::new(
                "invalid_terminal",
                format!(
                    "NODUS_TERMINAL precisa ser o caminho absoluto de um terminal conhecido ({}) que exista e seja executável (recebi {:?})",
                    Terminal::ALL.map(Terminal::name).join(", "),
                    candidate.as_os_str()
                ),
            )),
        };
    }
    let Some(path) = path else { return Ok(None) };
    for dir in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
        for terminal in Terminal::ALL {
            let candidate = dir.join(terminal.name());
            if is_executable_file(&candidate) {
                return Ok(Some((candidate, terminal)));
            }
        }
    }
    Ok(None)
}

/// O que o backend lê do ambiente (só aqui, no Rust; o frontend nunca fornece nada disto).
#[derive(Debug)]
pub struct Env {
    pub binary: PathBuf,
    /// Valor cru de `NODUS_PRESET`.
    pub preset: Option<OsString>,
    /// Valor cru de `NODUS_MACHINE`: o rótulo da máquina (`--machine`) de `preset apply`, `preset adopt` e da releitura do `unignore`.
    pub machine: Option<OsString>,
    /// Valor cru de `NODUS_TERMINAL`.
    pub terminal: Option<OsString>,
    /// Valor cru de `PATH`.
    pub path: Option<OsString>,
}

/// O resultado de uma ação. `launched: false` não é erro: não há terminal conhecido, e `command` é o que o dono cola num terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub launched: bool,
    pub command: String,
}

/// Escreve o comando para **mostrar** ao dono, com aspas simples quando preciso. Nunca é executado: o que roda é o `argv`.
pub fn display_command(parts: &[OsString]) -> String {
    fn quote(part: &OsStr) -> String {
        let text = part.to_string_lossy();
        let plain = !text.is_empty()
            && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '=' | '@' | '%' | '+' | ',' | '-'));
        if plain { text.into_owned() } else { format!("'{}'", text.replace('\'', "'\\''")) }
    }
    parts.iter().map(|p| quote(p)).collect::<Vec<_>>().join(" ")
}

/// Lista que não tem a forma esperada é erro (`bad_list`), nunca "lista vazia".
fn bad_list(why: &str) -> CmdError {
    CmdError::new("bad_list", format!("a lista do nodusctl não tem a forma esperada: {why}"))
}

/// Relê, agora, a lista que a própria CLI produz (`nodusctl <command> --json`). A leitura já confere a versão da CLI.
fn read_list(binary: &Path, gui_version: (u64, u64, u64), command: &str) -> Result<serde_json::Value, CmdError> {
    let text = crate::nodusctl::read(binary, command, gui_version, None, None)?;
    serde_json::from_str(&text).map_err(|_| bad_list("não é JSON"))
}

fn not_in_list() -> CmdError {
    CmdError::new("not_in_list", "o caminho não está entre os itens que o nodusctl lista agora (use o botão de um item da tela, ou o terminal)")
}

/// Confere que `path` é idêntico (texto exato) a um `candidates[].path` de `nodusctl workspace --json`, relido agora.
fn require_workspace_candidate(binary: &Path, gui_version: (u64, u64, u64), path: &str) -> Result<(), CmdError> {
    let json = read_list(binary, gui_version, "workspace")?;
    let candidates = json.get("candidates").and_then(|c| c.as_array()).ok_or_else(|| bad_list("falta `candidates`"))?;
    let paths = candidates
        .iter()
        .map(|c| c.get("path").and_then(|p| p.as_str()).ok_or_else(|| bad_list("candidato sem `path` de texto")))
        .collect::<Result<Vec<&str>, CmdError>>()?;
    if paths.contains(&path) { Ok(()) } else { Err(not_in_list()) }
}

/// Confere que `path` é idêntico (texto exato) ao `path` de uma entrada de `nodusctl dotfiles --json` **do tipo `kind` pedido**,
/// relido agora: `file` para adotar (só arquivo comum tem o que adotar) e `missing` para ligar (o `link` recusa um destino que já
/// existe no HOME). Os outros tipos ficam de fora.
fn require_dotfile(binary: &Path, gui_version: (u64, u64, u64), path: &str, wanted_kind: &str) -> Result<(), CmdError> {
    let json = read_list(binary, gui_version, "dotfiles")?;
    let entries = json.as_array().ok_or_else(|| bad_list("a raiz não é uma lista"))?;
    let mut found = false;
    for entry in entries {
        let entry_path = entry.get("path").and_then(|p| p.as_str()).ok_or_else(|| bad_list("entrada sem `path` de texto"))?;
        let kind = entry.get("kind").and_then(|k| k.as_str()).ok_or_else(|| bad_list("entrada sem `kind` de texto"))?;
        found |= entry_path == path && kind == wanted_kind;
    }
    if found { Ok(()) } else { Err(not_in_list()) }
}

/// Confere que `name` é idêntico (texto exato) a um item de `ignored` em `nodusctl preset suggest --json <preset>`, relido agora.
/// A leitura já confere a versão da CLI. O `preset` e a `machine` são os valores crus de `NODUS_PRESET` e `NODUS_MACHINE`, resolvidos
/// (e recusados se ruins) pela leitura: com `[machines]` no preset e um hostname que não serve de rótulo, a releitura precisa da máquina.
fn require_ignored_item(binary: &Path, gui_version: (u64, u64, u64), preset: Option<OsString>, machine: Option<OsString>, name: &str) -> Result<(), CmdError> {
    let text = crate::nodusctl::read(binary, "preset_suggest", gui_version, preset, machine)?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| bad_list("não é JSON"))?;
    let ignored = json.get("ignored").and_then(|i| i.as_array()).ok_or_else(|| bad_list("falta `ignored`"))?;
    let names = ignored
        .iter()
        .map(|i| i.as_str().ok_or_else(|| bad_list("item de `ignored` que não é texto")))
        .collect::<Result<Vec<&str>, CmdError>>()?;
    if names.contains(&name) { Ok(()) } else { Err(not_in_list()) }
}

/// Executa uma ação da lista: abre o terminal com o comando da CLI e **não espera** (o processo do terminal vive enquanto a janela
/// existir). Ordem: lista, arquivo do preset, terminal, versão da CLI (e, para um caminho da tela, a lista da CLI), e só então o
/// processo. Falta de terminal devolve o comando.
pub fn run(name: &str, n: Option<u32>, path: Option<String>, env: Env, gui_version: (u64, u64, u64)) -> Result<Outcome, CmdError> {
    let action = match (n, path) {
        (Some(_), Some(_)) => return Err(CmdError::new("invalid_argument", "número e caminho juntos")),
        (n, None) => Action::parse(name, n)?,
        (None, Some(path)) => Action::parse_path(name, path)?,
    };
    let mut args: Vec<OsString> = action.args().into_iter().map(OsString::from).collect();
    match &action {
        Action::PresetApply | Action::PresetAdopt => {
            args.push(resolve_preset(env.preset.clone())?.into_os_string());
            // Depois do preset: um preset ruim vem primeiro. Argumentos separados, nunca `--machine=<valor>`.
            if let Some(label) = resolve_machine(env.machine.clone())? {
                args.push("--machine".into());
                args.push(label.into());
            }
        }
        // Não usa preset: `NODUS_PRESET` ausente ou ruim não pode atrapalhar.
        // `PresetUnignore` usa o preset só para reler `ignored`, em `require_ignored_item`; o preset não vai no argv.
        Action::HistoryUndo(_)
        | Action::WorkspaceUnset
        | Action::WorkspaceSet(_)
        | Action::DotfilesAdopt(_)
        | Action::DotfilesLink(_)
        | Action::DotfilesLinkAll
        | Action::ReposSync
        | Action::UpdatesApply
        | Action::Snapshot
        | Action::PresetUnignore(_) => {}
    }
    let terminal = find_terminal(env.terminal, env.path)?;
    match &action {
        // A leitura da lista já confere a versão da CLI (um `--version` só).
        Action::WorkspaceSet(path) => require_workspace_candidate(&env.binary, gui_version, path)?,
        Action::DotfilesAdopt(path) => require_dotfile(&env.binary, gui_version, path, "file")?,
        Action::DotfilesLink(path) => require_dotfile(&env.binary, gui_version, path, "missing")?,
        Action::PresetUnignore(name) => require_ignored_item(&env.binary, gui_version, env.preset, env.machine, name)?,
        _ => check_version(&env.binary, gui_version, DEFAULT_TIMEOUT)?,
    }

    let mut parts = vec![env.binary.clone().into_os_string()];
    parts.extend(args.iter().cloned());
    let command = display_command(&parts);
    let Some((terminal_path, terminal)) = terminal else {
        return Ok(Outcome { launched: false, command });
    };

    // Sem shell na nossa mão: lista de argumentos. O `sh -c` é do invólucro constante e recebe os dados como parâmetros.
    let mut child = Command::new(&terminal_path)
        .args(terminal.before_command())
        .args(["sh", "-c", WRAPPER, "sh"])
        .args(&parts)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| CmdError::new("launch_failed", format!("não consegui abrir o terminal {}: {e}", terminal_path.display())))?;
    // Recolhe o processo quando a janela fechar (sem zumbi), sem segurar a GUI.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Outcome { launched: true, command })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodusctl::tests::EXEC;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    const GUI: (u64, u64, u64) = (0, 1, 0);
    static CONTADOR: AtomicU32 = AtomicU32::new(0);

    fn pasta() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nodus-acao-teste-{}-{}",
            std::process::id(),
            CONTADOR.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Cria um executável. Serializado com o `EXEC` dos testes de leitura: sem isso o `fork` de outro teste herda o descritor de
    /// escrita ainda aberto e o `exec` recebe ETXTBSY ("text file busy").
    fn executavel(path: &Path, corpo: &str) {
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\n{corpo}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `nodusctl` de mentira: responde `--version`, grava toda chamada em `chamadas` e os demais argumentos (um por linha) em
    /// `nodusctl.args`.
    fn nodusctl_falso(dir: &Path, versao: &str) -> PathBuf {
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl {versao}\"; exit 0; fi\n\
                 for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{d}/nodusctl.args'\nexit 0",
                d = dir.display()
            ),
        );
        bin
    }

    /// Terminal de mentira que só grava os argumentos (um por linha, e `FIM` no fim) em `term.args`.
    fn terminal_que_grava(dir: &Path) -> PathBuf {
        let term = dir.join("term").join("konsole");
        executavel(
            &term,
            &format!("for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{d}/term.args'\necho FIM >> '{d}/term.args'", d = dir.display()),
        );
        term
    }

    /// Terminal de mentira que se comporta como um de verdade: executa o que vem depois do `-e` (o invólucro real roda num `sh`).
    fn terminal_que_executa(dir: &Path) -> PathBuf {
        let term = dir.join("term").join("konsole");
        executavel(&term, &format!("if [ \"$1\" = \"-e\" ]; then shift; \"$@\"; fi\necho FIM > '{d}/term.fim'", d = dir.display()));
        term
    }

    fn chamadas(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("chamadas")).map(|t| t.lines().map(String::from).collect()).unwrap_or_default()
    }

    /// Espera (até 5 s) o arquivo existir e satisfazer `pronto`; devolve o conteúdo.
    fn esperar(path: &Path, pronto: impl Fn(&str) -> bool) -> String {
        let limite = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(texto) = fs::read_to_string(path)
                && pronto(&texto)
            {
                return texto;
            }
            assert!(Instant::now() < limite, "{} não ficou pronto em 5 s", path.display());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn argumentos_do_terminal(dir: &Path) -> Vec<String> {
        let texto = esperar(&dir.join("term.args"), |t| t.ends_with("FIM\n"));
        let mut linhas: Vec<String> = texto.lines().map(String::from).collect();
        linhas.pop();
        linhas
    }

    fn nada_lancado(dir: &Path) {
        std::thread::sleep(Duration::from_millis(300));
        assert!(!dir.join("term.args").exists() && !dir.join("term.fim").exists(), "o terminal não podia ser lançado");
    }

    fn env(bin: &Path, preset: Option<&str>, terminal: Option<&Path>, path: Option<&Path>) -> Env {
        Env {
            binary: bin.to_path_buf(),
            preset: preset.map(OsString::from),
            machine: None,
            terminal: terminal.map(|t| t.as_os_str().to_owned()),
            path: path.map(|p| p.as_os_str().to_owned()),
        }
    }

    /// Como `env`, com o valor que `NODUS_MACHINE` teria (também lido só no Rust).
    fn env_maquina(bin: &Path, preset: Option<&str>, machine: Option<&str>, terminal: Option<&Path>, path: Option<&Path>) -> Env {
        Env { machine: machine.map(OsString::from), ..env(bin, preset, terminal, path) }
    }

    /// Ação sem argumento vindo da tela (`preset_apply`).
    fn chamar(name: &str, env: Env) -> Result<Outcome, crate::nodusctl::CmdError> {
        chamar_n(name, None, env)
    }

    /// Ação com o argumento numérico da tela (`history_undo`).
    fn chamar_n(name: &str, n: Option<u32>, env: Env) -> Result<Outcome, crate::nodusctl::CmdError> {
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        run(name, n, None, env, GUI)
    }

    /// Ação com o caminho vindo da tela (`workspace_set`).
    fn chamar_path(name: &str, path: &str, env: Env) -> Result<Outcome, crate::nodusctl::CmdError> {
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        run(name, None, Some(path.to_string()), env, GUI)
    }

    // --- a lista de ações ---

    #[test]
    fn so_o_nome_exato_da_lista_fechada() {
        assert_eq!(Action::parse("preset_apply", None), Ok(Action::PresetApply));
        assert_eq!(Action::PresetApply.args(), vec!["preset", "apply"]);
        for nome in [
            "preset apply", "preset_apply /tmp/p.toml", "preset_apply --yes", "preset_apply --noconfirm", "Preset_apply", "PRESET_APPLY",
            "preset_apply ", " preset_apply", "preset_apply\n", "preset_apply;ls", "preset-apply", "preset_applyx", "preset_applys",
            "history undo 1", "history_undo 1", "history_undo;ls", "History_undo", "history-undo", "history_undos", "history_undo ",
            "preset_plan", "history", "inventory", "", "dotfiles",
            "dotfiles link", "dotfiles_link .vimrc", "dotfiles_link --", "Dotfiles_link", "DOTFILES_LINK", "dotfiles_link ",
            " dotfiles_link", "dotfiles_link\n", "dotfiles_link;ls", "dotfiles-link", "dotfiles_linkx", "dotfiles_links",
            "dotfiles adopt", "dotfiles_adopt .bashrc", "dotfiles_adopt --", "Dotfiles_adopt", "DOTFILES_ADOPT", "dotfiles_adopt ",
            " dotfiles_adopt", "dotfiles_adopt\n", "dotfiles_adopt;ls", "dotfiles-adopt", "dotfiles_adoptx", "dotfiles_adopts",
            "workspace set", "workspace_set /ws", "workspace_set --", "Workspace_set", "WORKSPACE_SET", "workspace_set ", " workspace_set",
            "workspace_set\n", "workspace_set;ls", "workspace-set", "workspace_setx", "workspace_sets",
            "preset adopt", "preset_adopt /tmp/p.toml", "preset_adopt --yes", "Preset_adopt", "PRESET_ADOPT", "preset_adopt ", " preset_adopt",
            "preset_adopt\n", "preset_adopt;ls", "preset-adopt", "preset_adoptx", "preset_adopts", "preset_ignore",
            "preset unignore", "preset_unignore --", "Preset_unignore", "PRESET_UNIGNORE", "preset_unignore ", "preset_unignorex", "preset-unignore",
            "preset_suggest", "preset_status",
            "workspace unset", "workspace_unset /tmp/ws", "workspace_unset --yes", "Workspace_unset", "WORKSPACE_UNSET", "workspace_unset ",
            " workspace_unset", "workspace_unset\n", "workspace_unset;ls", "workspace-unset", "workspace_unsetx", "workspace_unsets",
            "workspace",
        ] {
            let erro = Action::parse(nome, None).unwrap_err();
            assert_eq!(erro.kind, "not_allowed", "{nome:?} não pode passar: a lista de ações é fechada");
        }
    }

    #[test]
    fn a_lista_de_leitura_e_a_de_acoes_nao_se_misturam() {
        assert_eq!(crate::nodusctl::Allowed::parse("preset_apply"), None, "ação não pode entrar pela porta da leitura");
        assert_eq!(crate::nodusctl::Allowed::parse("history_undo"), None, "ação não pode entrar pela porta da leitura");
        assert_eq!(crate::nodusctl::Allowed::parse("preset_adopt"), None, "ação não pode entrar pela porta da leitura");
        assert_eq!(Action::parse("preset_suggest", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
        assert_eq!(Action::parse("preset_status", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
        assert_eq!(Action::parse("compare_all", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
        assert_eq!(crate::nodusctl::Allowed::parse("workspace_unset"), None, "ação não pode entrar pela porta da leitura");
        assert_eq!(crate::nodusctl::Allowed::parse("workspace_set"), None, "ação não pode entrar pela porta da leitura");
        assert_eq!(Action::parse("workspace", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
        assert_eq!(Action::parse("preset_plan", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
        assert_eq!(Action::parse("history", None).unwrap_err().kind, "not_allowed", "leitura não pode entrar pela porta das ações");
    }

    // --- o argumento numérico vindo da tela (a única forma de argumento que a tela pode mandar) ---

    #[test]
    fn history_undo_so_com_n_inteiro_a_partir_de_1() {
        assert_eq!(Action::parse("history_undo", Some(1)), Ok(Action::HistoryUndo(1)));
        assert_eq!(Action::parse("history_undo", Some(u32::MAX)), Ok(Action::HistoryUndo(u32::MAX)));
        assert_eq!(Action::HistoryUndo(7).args(), vec!["history", "undo", "7"]);
        for n in [None, Some(0)] {
            let erro = Action::parse("history_undo", n).unwrap_err();
            assert_eq!(erro.kind, "invalid_argument", "{n:?}: o `undo` sem número válido nem chega à CLI");
        }
    }

    #[test]
    fn so_o_history_undo_aceita_argumento() {
        // Um `n` solto num `preset_apply` seria argumento que a ação não definiu: recusado, não ignorado.
        for n in [0, 1, 3] {
            let erro = Action::parse("preset_apply", Some(n)).unwrap_err();
            assert_eq!(erro.kind, "invalid_argument", "{n}");
            let erro = Action::parse("preset_adopt", Some(n)).unwrap_err();
            assert_eq!(erro.kind, "invalid_argument", "preset_adopt {n}");
            let erro = Action::parse("workspace_unset", Some(n)).unwrap_err();
            assert_eq!(erro.kind, "invalid_argument", "workspace_unset {n}");
        }
    }

    #[test]
    fn workspace_unset_e_uma_acao_da_lista_com_argumentos_fixos() {
        assert_eq!(Action::parse("workspace_unset", None), Ok(Action::WorkspaceUnset));
        assert_eq!(Action::WorkspaceUnset.args(), vec!["workspace", "unset"]);
    }

    #[test]
    fn preset_adopt_e_uma_acao_da_lista_com_argumentos_fixos() {
        assert_eq!(Action::parse("preset_adopt", None), Ok(Action::PresetAdopt));
        assert_eq!(Action::PresetAdopt.args(), vec!["preset", "adopt"]);
    }

    // --- o que vira processo ---

    #[test]
    fn lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("preset_apply", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert!(!WRAPPER.contains('\n'), "uma linha só, para o teste enxergar o argumento inteiro");
        assert_eq!(
            argumentos_do_terminal(&dir),
            ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "preset", "apply", "/tmp/p.toml"]
        );
        assert_eq!(saida.command, format!("{} preset apply /tmp/p.toml", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o `apply` roda dentro do terminal");
    }

    #[test]
    fn caminho_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("preset_apply", env(&bin, Some("/tmp/minha pasta/p.toml"), Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 9);
        assert_eq!(args[8], "/tmp/minha pasta/p.toml");
        assert!(saida.command.ends_with("preset apply '/tmp/minha pasta/p.toml'"), "{}", saida.command);
    }

    #[test]
    fn o_involucro_e_constante_e_nao_recebe_dado_no_texto() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        chamar("preset_apply", env(&bin, Some("/tmp/um.toml"), Some(&term), None)).unwrap();
        let primeiro = argumentos_do_terminal(&dir);
        fs::remove_file(dir.join("term.args")).unwrap();
        chamar("preset_apply", env(&bin, Some("/tmp/outro caminho/dois.toml"), Some(&term), None)).unwrap();
        let segundo = argumentos_do_terminal(&dir);
        assert_eq!(primeiro[3], WRAPPER);
        assert_eq!(segundo[3], WRAPPER, "o texto do script não pode mudar com o dado");
        assert!(WRAPPER.contains("\"$@\""), "os dados entram só por parâmetro posicional");
    }

    #[test]
    fn caminho_hostil_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        // O terminal falso executa o comando de verdade, então o `sh -c` constante roda. Um caminho com aspas e `;` precisa chegar
        // ao `nodusctl` falso, byte a byte, como um argumento, e o `touch` embutido nele não pode acontecer.
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_executa(&dir);
        let hostil = format!("{d}/a'; touch {d}/PWNED; echo '.toml", d = dir.display());
        chamar("preset_apply", env(&bin, Some(&hostil), Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["preset", "apply", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o texto do caminho virou comando");
    }

    #[test]
    fn a_gui_nao_espera_o_terminal_acabar() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = dir.join("term").join("konsole");
        executavel(&term, &format!("sleep 2\necho FIM > '{d}/term.fim'", d = dir.display()));
        let inicio = Instant::now();
        let saida = chamar("preset_apply", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert!(inicio.elapsed() < Duration::from_millis(1500), "o konsole fica vivo enquanto a janela existe: não dá para esperar");
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
    }

    // --- o que NÃO vira processo ---

    #[test]
    fn sem_preset_valido_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar("preset_apply", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "preset_not_set");
        assert!(erro.message.contains("NODUS_PRESET"), "{}", erro.message);
        for valor in ["", "p.toml", "./p.toml", "../p.toml", "~/p.toml", "-p.toml", "--yes"] {
            let erro = chamar("preset_apply", env(&bin, Some(valor), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "invalid_preset", "{valor:?}");
        }
        assert!(chamadas(&dir).is_empty(), "nem o `--version` pode rodar");
        nada_lancado(&dir);
    }

    #[test]
    fn nome_fora_da_lista_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        for nome in ["preset_apply --yes", "history_undo 3", "history undo", "inventory", "Preset_apply", ""] {
            let erro = chamar(nome, env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_allowed", "{nome:?}");
        }
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn terminal_fora_da_tabela_ou_relativo_e_recusado_e_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let intruso = dir.join("xterm");
        executavel(&intruso, &format!("echo RODOU > '{d}/term.fim'", d = dir.display()));
        for valor in ["", "konsole", "./konsole", "/bin/sh", intruso.to_str().unwrap(), "/tmp/konsole; ls", "/tmp/konsole2", "/nao/existe/konsole"] {
            let e = Env {
                binary: bin.clone(),
                preset: Some("/tmp/p.toml".into()),
                machine: None,
                terminal: Some(valor.into()),
                path: None,
            };
            let erro = chamar("preset_apply", e).unwrap_err();
            assert_eq!(erro.kind, "invalid_terminal", "{valor:?}");
        }
        assert!(chamadas(&dir).is_empty(), "nem o `--version` pode rodar com NODUS_TERMINAL ruim");
        nada_lancado(&dir);
    }

    #[test]
    fn versao_incompativel_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("preset_apply", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);
    }

    // --- achar o terminal, e o fallback ---

    #[test]
    fn sem_terminal_o_resultado_e_o_comando_para_colar_e_nada_e_lancado() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let vazio = pasta();
        for path in [Some(vazio.as_path()), None] {
            let saida = chamar("preset_apply", env(&bin, Some("/tmp/p.toml"), None, path)).unwrap();
            assert!(!saida.launched);
            assert_eq!(saida.command, format!("{} preset apply /tmp/p.toml", bin.display()));
        }
        assert_eq!(chamadas(&dir), ["--version", "--version"], "a versão é conferida mesmo no fallback");
        nada_lancado(&dir);
    }

    #[test]
    fn acha_o_konsole_no_path_e_ignora_o_que_nao_e_executavel() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let sem_permissao = pasta();
        fs::write(sem_permissao.join("konsole"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(sem_permissao.join("konsole"), fs::Permissions::from_mode(0o644)).unwrap();
        let term = terminal_que_grava(&dir);
        let path = std::env::join_paths([sem_permissao.as_path(), term.parent().unwrap()]).unwrap();
        let saida = chamar(
            "preset_apply",
            Env { binary: bin, preset: Some("/tmp/p.toml".into()), machine: None, terminal: None, path: Some(path) },
        )
        .unwrap();
        assert!(saida.launched);
        assert_eq!(argumentos_do_terminal(&dir)[0], "-e");
    }

    #[test]
    fn falha_ao_lancar_e_um_erro_com_nome() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = dir.join("term").join("konsole");
        {
            let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
            fs::create_dir_all(term.parent().unwrap()).unwrap();
            fs::write(&term, "#!/nao/existe/interprete\n").unwrap();
            fs::set_permissions(&term, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let erro = chamar("preset_apply", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "launch_failed");
    }

    // --- o comando mostrado ao dono (só texto: nunca é executado) ---

    #[test]
    fn comando_exibido_com_aspas_so_quando_precisa() {
        let partes = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(display_command(&partes(&["/usr/bin/nodusctl", "preset", "apply", "/tmp/p.toml"])), "/usr/bin/nodusctl preset apply /tmp/p.toml");
        assert_eq!(display_command(&partes(&["nodusctl", "/tmp/minha pasta/p.toml"])), "nodusctl '/tmp/minha pasta/p.toml'");
        assert_eq!(display_command(&partes(&["nodusctl", "a'b"])), "nodusctl 'a'\\''b'");
        assert_eq!(display_command(&partes(&["nodusctl", "x;y", "$HOME", "`ls`", "a&b", "", "*"])), "nodusctl 'x;y' '$HOME' '`ls`' 'a&b' '' '*'");
    }

    #[test]
    fn display_command_confere_a_fixture_compartilhada_com_a_gui() {
        let casos: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/display-command.json")).expect("fixture válida");
        let casos = casos.as_array().expect("array de casos");
        assert!(!casos.is_empty(), "a fixture não pode ser vazia");
        let errados: Vec<String> = casos
            .iter()
            .filter_map(|caso| {
                let partes: Vec<OsString> = caso["parts"]
                    .as_array()
                    .expect("parts é array")
                    .iter()
                    .map(|p| OsString::from(p.as_str().expect("parts é texto")))
                    .collect();
                let esperado = caso["display"].as_str().expect("display é texto");
                let obtido = display_command(&partes);
                (obtido != esperado).then(|| format!("{partes:?} => {obtido:?} (esperado {esperado:?})"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    // --- history undo: privilegiada (`sudo pacman -Rs`), argumento `n` vindo da tela ---

    #[test]
    fn history_undo_lanca_o_terminal_com_o_argv_exato() {
        for n in [1_u32, 3, u32::MAX] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar_n("history_undo", Some(n), env(&bin, None, Some(&term), None)).unwrap();
            assert!(saida.launched);
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "history", "undo", &n.to_string()]
            );
            assert_eq!(saida.command, format!("{} history undo {n}", bin.display()), "o número em decimal canônico");
            assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o `undo` roda dentro do terminal");
        }
    }

    #[test]
    fn history_undo_nao_precisa_nem_le_o_preset() {
        // `NODUS_PRESET` ausente ou ruim não pode atrapalhar uma ação que não usa preset.
        for preset in [None, Some("relativo.toml"), Some("")] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar_n("history_undo", Some(2), env(&bin, preset, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?}");
            assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "history", "undo", "2"]);
        }
    }

    #[test]
    fn history_undo_sem_n_valido_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        for n in [None, Some(0)] {
            let erro = chamar_n("history_undo", n, env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "invalid_argument", "{n:?}");
        }
        assert!(chamadas(&dir).is_empty(), "nem o `--version` pode rodar");
        nada_lancado(&dir);
    }

    #[test]
    fn preset_apply_com_n_solto_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar_n("preset_apply", Some(1), env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn history_undo_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        // Versão incompatível: nada é lançado.
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar_n("history_undo", Some(1), env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        // NODUS_TERMINAL fora da tabela: recusado antes de qualquer processo.
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar_n("history_undo", Some(1), env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        // Sem terminal: o comando para colar, e nada lançado.
        let vazio = pasta();
        let saida = chamar_n("history_undo", Some(4), env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} history undo 4", bin.display()));
        nada_lancado(&dir);
    }

    // --- workspace set: o primeiro caminho vindo da tela (ADR 0028). Só entra o que a CLI acabou de listar ---

    const LISTA: &str = r#"{"chosen":{"path":"/home/exemplo/ws","source":"detected","repo_count":3},"candidates":[{"path":"/home/exemplo/ws","repo_count":3},{"path":"/home/exemplo/Projects","repo_count":0}]}"#;

    /// `nodusctl` de mentira que, além de responder `--version`, devolve `lista` para `workspace --json` e grava os demais
    /// argumentos em `nodusctl.args` (como o `nodusctl_falso`). Toda chamada vai para `chamadas`.
    fn nodusctl_com_lista(dir: &Path, versao: &str, lista: &str) -> PathBuf {
        fs::write(dir.join("lista.json"), lista).unwrap();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl {versao}\"; exit 0; fi\n\
                 if [ \"$1\" = \"workspace\" ] && [ \"$2\" = \"--json\" ]; then cat '{d}/lista.json'; exit 0; fi\n\
                 for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{d}/nodusctl.args'\nexit 0",
                d = dir.display()
            ),
        );
        bin
    }

    #[test]
    fn workspace_set_so_com_caminho_e_so_ele() {
        assert_eq!(Action::parse_path("workspace_set", "/ws".into()), Ok(Action::WorkspaceSet("/ws".into())));
        assert_eq!(Action::WorkspaceSet("/ws".into()).args(), vec!["workspace", "set", "--", "/ws"]);
        // Sem caminho, a ação não existe: o `parse` sem caminho recusa, não ignora.
        assert_eq!(Action::parse("workspace_set", None).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse("workspace_set", Some(1)).unwrap_err().kind, "invalid_argument");
        // Um caminho solto numa ação que não definiu argumento de caminho é recusado, não ignorado.
        for nome in ["preset_apply", "preset_adopt", "workspace_unset", "history_undo"] {
            assert_eq!(Action::parse_path(nome, "/ws".into()).unwrap_err().kind, "invalid_argument", "{nome}");
        }
        for nome in ["", "workspace set", "Workspace_set", "workspace_set ", "inventory", "workspace"] {
            assert_eq!(Action::parse_path(nome, "/ws".into()).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
    }

    #[test]
    fn workspace_set_com_caminho_e_n_juntos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_com_lista(&dir, "0.1.4", LISTA);
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("workspace_set", Some(1), Some("/home/exemplo/ws".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn workspace_set_com_candidato_da_lista_lanca_o_terminal_com_o_argv_exato() {
        for caminho in ["/home/exemplo/ws", "/home/exemplo/Projects"] {
            let dir = pasta();
            let bin = nodusctl_com_lista(&dir, "0.1.4", LISTA);
            let term = terminal_que_grava(&dir);
            let saida = chamar_path("workspace_set", caminho, env(&bin, None, Some(&term), None)).unwrap();
            assert!(saida.launched, "{caminho}");
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "workspace", "set", "--", caminho]
            );
            assert_eq!(saida.command, format!("{} workspace set -- {caminho}", bin.display()));
            assert_eq!(chamadas(&dir), ["--version", "workspace --json"], "a GUI só confere a versão e relê a lista; o `set` roda no terminal");
        }
    }

    #[test]
    fn workspace_set_com_caminho_fora_da_lista_nada_e_lancado() {
        let dir = pasta();
        let bin = nodusctl_com_lista(&dir, "0.1.4", LISTA);
        let term = terminal_que_grava(&dir);
        let intrusos = [
            "", "/", "/etc", "/home/exemplo", "/home/exemplo/w", "/home/exemplo/ws/", "/home/exemplo/ws ", " /home/exemplo/ws",
            "/home/exemplo/WS", "/home/exemplo/ws/..", "/home/exemplo/ws/../Projects", "/home/exemplo/ws\n", "/home/exemplo//ws",
            "/home/exemplo/./ws", "..", "../ws", "ws", "~/ws", "-x", "--", "/home/exemplo/ws; touch PWNED", "/home/exemplo/ws\0",
        ];
        for caminho in intrusos {
            let erro = chamar_path("workspace_set", caminho, env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{caminho:?}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists(), "o `set` nunca pode rodar fora do terminal");
    }

    #[test]
    fn workspace_set_a_escolha_atual_nao_e_candidato() {
        // `candidates` só existe na detecção. Com uma escolha gravada, a lista vem vazia e nada passa: trocar é no terminal.
        let dir = pasta();
        let lista = r#"{"chosen":{"path":"/home/exemplo/ws","source":"stored","repo_count":3},"candidates":[]}"#;
        let bin = nodusctl_com_lista(&dir, "0.1.4", lista);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "not_in_list");
        nada_lancado(&dir);
    }

    #[test]
    fn workspace_set_caminho_hostil_da_lista_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        // Um nome de pasta com aspas e `;` (pasta de verdade pode ter) está na lista da CLI: passa, e chega byte a byte.
        let dir = pasta();
        let hostil = format!("{d}/a'; touch {d}/PWNED; echo '", d = dir.display());
        let lista = serde_json::json!({"chosen": null, "candidates": [{"path": hostil, "repo_count": 1}]}).to_string();
        let bin = nodusctl_com_lista(&dir, "0.1.4", &lista);
        let term = terminal_que_executa(&dir);
        chamar_path("workspace_set", &hostil, env(&bin, None, Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["workspace", "set", "--", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o texto da pasta virou comando");
    }

    #[test]
    fn workspace_set_caminho_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let lista = r#"{"chosen":null,"candidates":[{"path":"/home/exemplo/meus projetos","repo_count":2}]}"#;
        let bin = nodusctl_com_lista(&dir, "0.1.4", lista);
        let term = terminal_que_grava(&dir);
        let saida = chamar_path("workspace_set", "/home/exemplo/meus projetos", env(&bin, None, Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 10);
        assert_eq!(args[9], "/home/exemplo/meus projetos");
        assert!(saida.command.ends_with("workspace set -- '/home/exemplo/meus projetos'"), "{}", saida.command);
    }

    #[test]
    fn workspace_set_lista_ilegivel_nada_e_lancado() {
        let term_dir = pasta();
        let term = terminal_que_grava(&term_dir);
        // A leitura falha (exit 1 com mensagem).
        let dir = pasta();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl 0.1.4\"; exit 0; fi\necho quebrou >&2; exit 1",
                d = dir.display()
            ),
        );
        let erro = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "failed");
        // A leitura devolve algo que não é a lista esperada.
        for lixo in ["", "não é json", "[]", "{}", r#"{"candidates":"x"}"#, r#"{"candidates":[{"repo_count":1}]}"#, r#"{"candidates":[{"path":7}]}"#] {
            let dir = pasta();
            let bin = nodusctl_com_lista(&dir, "0.1.4", lixo);
            let erro = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "bad_list", "{lixo:?}");
        }
        nada_lancado(&term_dir);
    }

    #[test]
    fn workspace_set_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_com_lista(&dir, "0.2.0", LISTA);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_com_lista(&dir, "0.1.4", LISTA);
        let erro = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty(), "nem a leitura da lista pode rodar com NODUS_TERMINAL ruim");

        let vazio = pasta();
        let saida = chamar_path("workspace_set", "/home/exemplo/ws", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} workspace set -- /home/exemplo/ws", bin.display()));
        nada_lancado(&dir);
    }

    // --- dotfiles adopt: o segundo caminho vindo da tela (ADR 0028). Só entra uma entrada `file` da lista `dotfiles --json` ---

    const LISTA_DOTFILES: &str = r#"[
        {"path":".bashrc","kind":"file","size":1234},
        {"path":".config/git/config","kind":"file","size":80},
        {"path":".gitconfig","kind":"symlink","target":"/dotfiles/.gitconfig","outside_home":true},
        {"path":".vimrc","kind":"missing"},
        {"path":".config/git","kind":"dir"},
        {"path":".zshrc","kind":"other"}
    ]"#;

    /// Como `nodusctl_com_lista`, mas para `dotfiles --json`.
    fn nodusctl_com_dotfiles(dir: &Path, versao: &str, lista: &str) -> PathBuf {
        fs::write(dir.join("lista.json"), lista).unwrap();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl {versao}\"; exit 0; fi\n\
                 if [ \"$1\" = \"dotfiles\" ] && [ \"$2\" = \"--json\" ]; then cat '{d}/lista.json'; exit 0; fi\n\
                 for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{d}/nodusctl.args'\nexit 0",
                d = dir.display()
            ),
        );
        bin
    }

    #[test]
    fn dotfiles_adopt_so_com_caminho_e_so_ele() {
        assert_eq!(Action::parse_path("dotfiles_adopt", ".bashrc".into()), Ok(Action::DotfilesAdopt(".bashrc".into())));
        assert_eq!(Action::DotfilesAdopt(".bashrc".into()).args(), vec!["dotfiles", "adopt", "--", ".bashrc"]);
        assert_eq!(Action::parse("dotfiles_adopt", None).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse("dotfiles_adopt", Some(1)).unwrap_err().kind, "invalid_argument");
        for nome in ["dotfiles adopt", "Dotfiles_adopt", "dotfiles_adopt ", "dotfiles_unlink", "dotfiles", ""] {
            assert_eq!(Action::parse_path(nome, ".bashrc".into()).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
    }

    #[test]
    fn dotfiles_adopt_com_arquivo_da_lista_lanca_o_terminal_com_o_argv_exato() {
        for caminho in [".bashrc", ".config/git/config"] {
            let dir = pasta();
            let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
            let term = terminal_que_grava(&dir);
            let saida = chamar_path("dotfiles_adopt", caminho, env(&bin, None, Some(&term), None)).unwrap();
            assert!(saida.launched, "{caminho}");
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "dotfiles", "adopt", "--", caminho]
            );
            assert_eq!(saida.command, format!("{} dotfiles adopt -- {caminho}", bin.display()));
            assert_eq!(chamadas(&dir), ["--version", "dotfiles --json"], "a GUI só confere a versão e relê a lista; o `adopt` roda no terminal");
        }
    }

    #[test]
    fn dotfiles_adopt_so_aceita_entrada_do_tipo_file() {
        // O caminho está na lista, mas não é um arquivo comum: `adopt` não tem o que adotar (symlink, ausente, pasta, outro).
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        for caminho in [".gitconfig", ".vimrc", ".config/git", ".zshrc"] {
            let erro = chamar_path("dotfiles_adopt", caminho, env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{caminho}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists(), "o `adopt` nunca pode rodar fora do terminal");
    }

    #[test]
    fn dotfiles_adopt_com_caminho_fora_da_lista_nada_e_lancado() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let intrusos = [
            "", ".", "/", "/.bashrc", "/etc/passwd", ".bash", ".bashrc/", ".bashrc ", " .bashrc", ".BASHRC", ".bashrc\n", "./.bashrc",
            "../.bashrc", ".config/git/config/", ".config//git/config", ".config/git/../git/config", "~/.bashrc", "-x", "--",
            ".bashrc; touch PWNED", ".bashrc\0", ".ssh/id_ed25519",
        ];
        for caminho in intrusos {
            let erro = chamar_path("dotfiles_adopt", caminho, env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{caminho:?}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists());
    }

    #[test]
    fn dotfiles_adopt_nome_hostil_da_lista_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        let dir = pasta();
        let hostil = format!(".a'; touch {d}/PWNED; echo '", d = dir.display());
        let lista = serde_json::json!([{"path": hostil, "kind": "file", "size": 1}]).to_string();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", &lista);
        let term = terminal_que_executa(&dir);
        chamar_path("dotfiles_adopt", &hostil, env(&bin, None, Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["dotfiles", "adopt", "--", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o nome do arquivo virou comando");
    }

    #[test]
    fn dotfiles_adopt_nome_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let lista = r#"[{"path":".config/meu app/conf","kind":"file","size":5}]"#;
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", lista);
        let term = terminal_que_grava(&dir);
        let saida = chamar_path("dotfiles_adopt", ".config/meu app/conf", env(&bin, None, Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 10);
        assert_eq!(args[9], ".config/meu app/conf");
        assert!(saida.command.ends_with("dotfiles adopt -- '.config/meu app/conf'"), "{}", saida.command);
    }

    #[test]
    fn dotfiles_adopt_lista_ilegivel_nada_e_lancado() {
        let term_dir = pasta();
        let term = terminal_que_grava(&term_dir);
        let dir = pasta();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl 0.1.4\"; exit 0; fi\necho quebrou >&2; exit 1",
                d = dir.display()
            ),
        );
        let erro = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "failed");
        for lixo in [
            "", "não é json", "{}", r#"{"path":".bashrc","kind":"file"}"#, r#"["x"]"#, r#"[{"kind":"file"}]"#, r#"[{"path":".bashrc"}]"#,
            r#"[{"path":7,"kind":"file"}]"#, r#"[{"path":".bashrc","kind":7}]"#, r#"[{"path":".bashrc","kind":"file"},{"kind":"dir"}]"#,
        ] {
            let dir = pasta();
            let bin = nodusctl_com_dotfiles(&dir, "0.1.4", lixo);
            let erro = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "bad_list", "{lixo:?}");
        }
        nada_lancado(&term_dir);
    }

    #[test]
    fn dotfiles_adopt_com_caminho_e_n_juntos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("dotfiles_adopt", Some(1), Some(".bashrc".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_adopt_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.2.0", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let erro = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty(), "nem a leitura da lista pode rodar com NODUS_TERMINAL ruim");

        let vazio = pasta();
        let saida = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} dotfiles adopt -- .bashrc", bin.display()));
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_adopt_nao_usa_o_preset() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        for preset in [None, Some("relativo.toml"), Some("")] {
            let saida = chamar_path("dotfiles_adopt", ".bashrc", env(&bin, preset, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?}");
        }
    }

    // --- dotfiles link: o terceiro caminho vindo da tela (ADR 0028). Só entra uma entrada `missing` da lista `dotfiles --json` ---

    #[test]
    fn dotfiles_link_so_com_caminho_e_so_ele() {
        assert_eq!(Action::parse_path("dotfiles_link", ".vimrc".into()), Ok(Action::DotfilesLink(".vimrc".into())));
        assert_eq!(Action::DotfilesLink(".vimrc".into()).args(), vec!["dotfiles", "link", "--", ".vimrc"]);
        assert_eq!(Action::parse("dotfiles_link", None).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse("dotfiles_link", Some(1)).unwrap_err().kind, "invalid_argument");
        for nome in ["dotfiles link", "Dotfiles_link", "dotfiles_link ", "dotfiles_unlink", "dotfiles", ""] {
            assert_eq!(Action::parse_path(nome, ".vimrc".into()).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
        // Um caminho solto numa ação que não o define é recusado, não ignorado.
        for nome in ["preset_apply", "preset_adopt", "workspace_unset", "history_undo"] {
            assert_eq!(Action::parse_path(nome, ".vimrc".into()).unwrap_err().kind, "invalid_argument", "{nome}");
        }
    }

    #[test]
    fn dotfiles_link_com_entrada_ausente_da_lista_lanca_o_terminal_com_o_argv_exato() {
        let lista = r#"[{"path":".vimrc","kind":"missing"},{"path":".config/nvim/init.lua","kind":"missing"},{"path":".bashrc","kind":"file","size":3}]"#;
        for caminho in [".vimrc", ".config/nvim/init.lua"] {
            let dir = pasta();
            let bin = nodusctl_com_dotfiles(&dir, "0.1.4", lista);
            let term = terminal_que_grava(&dir);
            let saida = chamar_path("dotfiles_link", caminho, env(&bin, None, Some(&term), None)).unwrap();
            assert!(saida.launched, "{caminho}");
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "dotfiles", "link", "--", caminho]
            );
            assert_eq!(saida.command, format!("{} dotfiles link -- {caminho}", bin.display()));
            assert_eq!(chamadas(&dir), ["--version", "dotfiles --json"], "a GUI só confere a versão e relê a lista; o `link` roda no terminal");
        }
    }

    #[test]
    fn dotfiles_link_so_aceita_entrada_do_tipo_missing() {
        // O caminho está na lista, mas já existe no HOME (arquivo, symlink, pasta, outro): o `link` recusaria um destino existente.
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        for caminho in [".bashrc", ".config/git/config", ".gitconfig", ".config/git", ".zshrc"] {
            let erro = chamar_path("dotfiles_link", caminho, env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{caminho}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists(), "o `link` nunca pode rodar fora do terminal");
    }

    #[test]
    fn adopt_e_link_nao_trocam_de_tipo() {
        // Um `missing` não é adotável e um `file` não é ligável: cada ação tem o seu tipo.
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("dotfiles_adopt", ".vimrc", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "not_in_list");
        let erro = chamar_path("dotfiles_link", ".bashrc", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "not_in_list");
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_link_com_caminho_fora_da_lista_nada_e_lancado() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let intrusos = [
            "", ".", "/", "/.vimrc", "/etc/passwd", ".vim", ".vimrc/", ".vimrc ", " .vimrc", ".VIMRC", ".vimrc\n", "./.vimrc",
            "../.vimrc", ".config//git", "~/.vimrc", "-x", "--", ".vimrc; touch PWNED", ".vimrc\0", ".ssh/authorized_keys",
        ];
        for caminho in intrusos {
            let erro = chamar_path("dotfiles_link", caminho, env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{caminho:?}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists());
    }

    #[test]
    fn dotfiles_link_nome_hostil_da_lista_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        let dir = pasta();
        let hostil = format!(".a'; touch {d}/PWNED; echo '", d = dir.display());
        let lista = serde_json::json!([{"path": hostil, "kind": "missing"}]).to_string();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", &lista);
        let term = terminal_que_executa(&dir);
        chamar_path("dotfiles_link", &hostil, env(&bin, None, Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["dotfiles", "link", "--", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o nome do arquivo virou comando");
    }

    #[test]
    fn dotfiles_link_nome_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let lista = r#"[{"path":".config/meu app/conf","kind":"missing"}]"#;
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", lista);
        let term = terminal_que_grava(&dir);
        let saida = chamar_path("dotfiles_link", ".config/meu app/conf", env(&bin, None, Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 10);
        assert_eq!(args[9], ".config/meu app/conf");
        assert!(saida.command.ends_with("dotfiles link -- '.config/meu app/conf'"), "{}", saida.command);
    }

    #[test]
    fn dotfiles_link_lista_ilegivel_nada_e_lancado() {
        let term_dir = pasta();
        let term = terminal_que_grava(&term_dir);
        for lixo in [
            "", "não é json", "{}", r#"{"path":".vimrc","kind":"missing"}"#, r#"["x"]"#, r#"[{"kind":"missing"}]"#, r#"[{"path":".vimrc"}]"#,
            r#"[{"path":7,"kind":"missing"}]"#, r#"[{"path":".vimrc","kind":7}]"#, r#"[{"path":".vimrc","kind":"missing"},{"kind":"dir"}]"#,
        ] {
            let dir = pasta();
            let bin = nodusctl_com_dotfiles(&dir, "0.1.4", lixo);
            let erro = chamar_path("dotfiles_link", ".vimrc", env(&bin, None, Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "bad_list", "{lixo:?}");
        }
        nada_lancado(&term_dir);
    }

    #[test]
    fn dotfiles_link_com_caminho_e_n_juntos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("dotfiles_link", Some(1), Some(".vimrc".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_link_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.2.0", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("dotfiles_link", ".vimrc", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let erro = chamar_path("dotfiles_link", ".vimrc", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty(), "nem a leitura da lista pode rodar com NODUS_TERMINAL ruim");

        let vazio = pasta();
        let saida = chamar_path("dotfiles_link", ".vimrc", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} dotfiles link -- .vimrc", bin.display()));
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_link_nao_usa_o_preset() {
        let dir = pasta();
        let bin = nodusctl_com_dotfiles(&dir, "0.1.4", LISTA_DOTFILES);
        let term = terminal_que_grava(&dir);
        for preset in [None, Some("relativo.toml"), Some("")] {
            let saida = chamar_path("dotfiles_link", ".vimrc", env(&bin, preset, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?}");
        }
    }

    // --- dotfiles link --all: o lote da lista curada. Sem argumento vindo da tela (nada de caminho, nada de `n`), sem preset ---

    #[test]
    fn dotfiles_link_all_e_uma_acao_da_lista_sem_argumento_nenhum() {
        assert_eq!(Action::parse("dotfiles_link_all", None), Ok(Action::DotfilesLinkAll));
        assert_eq!(Action::DotfilesLinkAll.args(), vec!["dotfiles", "link", "--all"]);
        // Argumento que a ação não definiu é recusado, não ignorado: nem número, nem caminho.
        assert_eq!(Action::parse("dotfiles_link_all", Some(1)).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse_path("dotfiles_link_all", ".vimrc".into()).unwrap_err().kind, "invalid_argument");
        // Só o nome exato entra; e o nome do lote não abre a porta da leitura.
        for nome in ["dotfiles link --all", "Dotfiles_link_all", "dotfiles_link_all ", "dotfiles_linkall", "dotfiles_link_alls", "dotfiles_unlink_all"] {
            assert_eq!(Action::parse(nome, None).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
        assert_eq!(crate::nodusctl::Allowed::parse("dotfiles_link_all"), None, "ação não pode entrar pela porta da leitura");
    }

    #[test]
    fn dotfiles_link_all_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("dotfiles_link_all", env(&bin, None, Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(
            argumentos_do_terminal(&dir),
            ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "dotfiles", "link", "--all"]
        );
        assert_eq!(saida.command, format!("{} dotfiles link --all", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o plano e o `[s/N]` são da CLI, no terminal");
    }

    #[test]
    fn dotfiles_link_all_com_n_ou_caminho_soltos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("dotfiles_link_all", Some(1), None, env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        let erro = run("dotfiles_link_all", None, Some(".vimrc".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn dotfiles_link_all_nao_precisa_nem_le_o_preset() {
        for preset in [None, Some("relativo.toml"), Some(""), Some("/tmp/p.toml")] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar("dotfiles_link_all", env(&bin, preset, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?}");
            assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "dotfiles", "link", "--all"]);
        }
    }

    #[test]
    fn dotfiles_link_all_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("dotfiles_link_all", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("dotfiles_link_all", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("dotfiles_link_all", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} dotfiles link --all", bin.display()));
        nada_lancado(&dir);
    }

    // --- repos sync: `fetch` e `merge --ff-only` no workspace (ADR 0034). Sem argumento vindo da tela (nada de `--only`), sem preset ---

    #[test]
    fn repos_sync_e_uma_acao_da_lista_sem_argumento_nenhum() {
        assert_eq!(Action::parse("repos_sync", None), Ok(Action::ReposSync));
        assert_eq!(Action::ReposSync.args(), vec!["repos", "sync"]);
        // Argumento que a ação não definiu é recusado, não ignorado: nem número, nem caminho (`--only` seria um argumento livre).
        assert_eq!(Action::parse("repos_sync", Some(1)).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse_path("repos_sync", "alfa".into()).unwrap_err().kind, "invalid_argument");
        // Só o nome exato entra; e o nome da ação não abre a porta da leitura (`repos` é leitura, `repos_sync` não).
        for nome in ["repos sync", "Repos_sync", "repos_sync ", "repossync", "repos_syncs", "repos-sync", "repos_sync --only x", "sync"] {
            assert_eq!(Action::parse(nome, None).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
        assert_eq!(crate::nodusctl::Allowed::parse("repos_sync"), None, "ação não pode entrar pela porta da leitura");
    }

    #[test]
    fn repos_sync_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("repos_sync", env(&bin, None, Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(argumentos_do_terminal(&dir), ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "repos", "sync"]);
        assert_eq!(saida.command, format!("{} repos sync", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o plano e o `[s/N]` são da CLI, no terminal");
    }

    #[test]
    fn repos_sync_com_n_ou_caminho_soltos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("repos_sync", Some(1), None, env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        let erro = run("repos_sync", None, Some("alfa".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn repos_sync_nao_precisa_nem_le_preset_nem_maquina() {
        for (preset, machine) in [(None, None), (Some("relativo.toml"), None), (Some(""), Some("pc-a")), (Some("/tmp/p.toml"), Some("pc-a"))] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar("repos_sync",env_maquina(&bin, preset, machine, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?} {machine:?}");
            assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "repos", "sync"], "nenhum preset nem `--machine` no argv");
        }
    }

    #[test]
    fn repos_sync_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("repos_sync", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("repos_sync", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("repos_sync", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} repos sync", bin.display()));
        nada_lancado(&dir);
    }

    // --- updates apply: atualiza o sistema (ADR 0037). Sem argumento vindo da tela (nada de `--json`), sem preset ---

    #[test]
    fn updates_apply_e_uma_acao_da_lista_sem_argumento_nenhum() {
        assert_eq!(Action::parse("updates_apply", None), Ok(Action::UpdatesApply));
        assert_eq!(Action::UpdatesApply.args(), vec!["updates", "apply"]);
        // Argumento que a ação não definiu é recusado, não ignorado: nem número, nem caminho (`--json` seria um argumento livre).
        assert_eq!(Action::parse("updates_apply", Some(1)).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse_path("updates_apply", "alfa".into()).unwrap_err().kind, "invalid_argument");
        // Só o nome exato entra; e o nome da ação não abre a porta da leitura (`updates` é leitura, `updates_apply` não).
        for nome in ["updates apply", "Updates_apply", "updates_apply ", "updatesapply", "updates_applys", "updates-apply", "updates_apply --json", "updates", "apply"] {
            assert_eq!(Action::parse(nome, None).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
        assert_eq!(crate::nodusctl::Allowed::parse("updates_apply"), None, "ação não pode entrar pela porta da leitura");
    }

    #[test]
    fn updates_apply_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("updates_apply", env(&bin, None, Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(argumentos_do_terminal(&dir), ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "updates", "apply"]);
        assert_eq!(saida.command, format!("{} updates apply", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o plano e os `[s/N]` são da CLI, no terminal");
    }

    #[test]
    fn updates_apply_com_n_ou_caminho_soltos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("updates_apply", Some(1), None, env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        let erro = run("updates_apply", None, Some("alfa".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn updates_apply_nao_precisa_nem_le_preset_nem_maquina() {
        for (preset, machine) in [(None, None), (Some("relativo.toml"), None), (Some(""), Some("pc-a")), (Some("/tmp/p.toml"), Some("pc-a"))] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar("updates_apply", env_maquina(&bin, preset, machine, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?} {machine:?}");
            assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "updates", "apply"], "nenhum preset nem `--machine` no argv");
        }
    }

    #[test]
    fn updates_apply_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("updates_apply", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("updates_apply", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("updates_apply", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} updates apply", bin.display()));
        nada_lancado(&dir);
    }

    // --- snapshot: grava o JSON da máquina na pasta-fonte (escrita sem root). Sem argumento vindo da tela (nem `--name`), sem preset ---

    #[test]
    fn snapshot_e_uma_acao_da_lista_sem_argumento_nenhum() {
        assert_eq!(Action::parse("snapshot", None), Ok(Action::Snapshot));
        assert_eq!(Action::Snapshot.args(), vec!["snapshot"]);
        // Argumento que a ação não definiu é recusado, não ignorado: nem número, nem caminho (o rótulo é o hostname, decidido pela CLI).
        assert_eq!(Action::parse("snapshot", Some(1)).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse_path("snapshot", "pc-a".into()).unwrap_err().kind, "invalid_argument");
        // Só o nome exato entra; e a escrita não abre a porta da leitura.
        for nome in ["Snapshot", "snapshot ", "snapshot --name x", "snapshots", "snapshot_save", "compare"] {
            assert_eq!(Action::parse(nome, None).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
        assert_eq!(crate::nodusctl::Allowed::parse("snapshot"), None, "ação não pode entrar pela porta da leitura");
    }

    #[test]
    fn snapshot_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("snapshot", env(&bin, None, Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(argumentos_do_terminal(&dir), ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "snapshot"]);
        assert_eq!(saida.command, format!("{} snapshot", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; quem grava é a CLI, no terminal");
    }

    #[test]
    fn snapshot_com_n_ou_nome_soltos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("snapshot", Some(1), None, env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        let erro = run("snapshot", None, Some("pc-a".into()), env(&bin, None, Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn snapshot_nao_precisa_nem_le_preset_nem_maquina() {
        for preset in [None, Some("relativo.toml"), Some(""), Some("/tmp/p.toml")] {
            for machine in [None, Some("MAIÚSCULA ruim"), Some("")] {
                let dir = pasta();
                let bin = nodusctl_falso(&dir, "0.1.4");
                let term = terminal_que_grava(&dir);
                let saida = chamar("snapshot", env_maquina(&bin, preset, machine, Some(&term), None)).unwrap();
                assert!(saida.launched, "{preset:?} {machine:?}");
                assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "snapshot"], "nenhum `--machine` no argv");
            }
        }
    }

    #[test]
    fn snapshot_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("snapshot", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("snapshot", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("snapshot", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} snapshot", bin.display()));
        nada_lancado(&dir);
    }

    // --- preset adopt: escrita sem root (acrescenta ao preset e ao config), mesmo mecanismo, sem argumento vindo da tela ---

    #[test]
    fn preset_adopt_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("preset_adopt", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(
            argumentos_do_terminal(&dir),
            ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "preset", "adopt", "/tmp/p.toml"]
        );
        assert_eq!(saida.command, format!("{} preset adopt /tmp/p.toml", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o `adopt` pergunta dentro do terminal");
    }

    #[test]
    fn preset_adopt_caminho_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("preset_adopt", env(&bin, Some("/tmp/minha pasta/p.toml"), Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 9);
        assert_eq!(args[8], "/tmp/minha pasta/p.toml");
        assert!(saida.command.ends_with("preset adopt '/tmp/minha pasta/p.toml'"), "{}", saida.command);
    }

    #[test]
    fn preset_adopt_caminho_hostil_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_executa(&dir);
        let hostil = format!("{d}/a'; touch {d}/PWNED; echo '.toml", d = dir.display());
        chamar("preset_adopt", env(&bin, Some(&hostil), Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["preset", "adopt", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o texto do caminho virou comando");
    }

    #[test]
    fn preset_adopt_sem_preset_valido_nada_executa() {
        // Diferente do `history_undo`, o `adopt` usa o arquivo do preset: ausente ou ruim, nada roda (nem o `--version`).
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar("preset_adopt", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "preset_not_set");
        for valor in ["", "p.toml", "./p.toml", "../p.toml", "~/p.toml", "-p.toml", "--yes"] {
            let erro = chamar("preset_adopt", env(&bin, Some(valor), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "invalid_preset", "{valor:?}");
        }
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn preset_adopt_com_n_solto_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar_n("preset_adopt", Some(1), env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn preset_adopt_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("preset_adopt", env(&bin, Some("/tmp/p.toml"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("preset_adopt", env(&bin, Some("/tmp/p.toml"), Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("preset_adopt", env(&bin, Some("/tmp/p.toml"), None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} preset adopt /tmp/p.toml", bin.display()));
        nada_lancado(&dir);
    }

    // --- workspace unset: escrita sem root (apaga a escolha do `config.toml`), sem argumento e sem preset ---

    #[test]
    fn workspace_unset_lanca_o_terminal_com_o_argv_exato() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar("workspace_unset", env(&bin, None, Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(
            argumentos_do_terminal(&dir),
            ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "workspace", "unset"]
        );
        assert_eq!(saida.command, format!("{} workspace unset", bin.display()));
        assert_eq!(chamadas(&dir), ["--version"], "a GUI só confere a versão; o `unset` roda dentro do terminal");
    }

    #[test]
    fn workspace_unset_nao_precisa_nem_le_o_preset() {
        // `NODUS_PRESET` ausente ou ruim não pode atrapalhar uma ação que não usa preset, e nada dele vai para o argv.
        for preset in [None, Some("relativo.toml"), Some(""), Some("/tmp/p.toml")] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar("workspace_unset", env(&bin, preset, Some(&term), None)).unwrap();
            assert!(saida.launched, "{preset:?}");
            assert_eq!(argumentos_do_terminal(&dir)[5..], [bin.to_str().unwrap(), "workspace", "unset"]);
        }
    }

    #[test]
    fn workspace_unset_com_n_solto_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar_n("workspace_unset", Some(1), env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn workspace_unset_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.2.0");
        let term = terminal_que_grava(&dir);
        let erro = chamar("workspace_unset", env(&bin, None, Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let erro = chamar("workspace_unset", env(&bin, None, Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty());

        let vazio = pasta();
        let saida = chamar("workspace_unset", env(&bin, None, None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} workspace unset", bin.display()));
        nada_lancado(&dir);
    }

    // --- preset unignore: o quarto texto vindo da tela (ADR 0028). Só entra um nome do campo `ignored` de `preset suggest --json` ---

    const PRESET: &str = "/home/exemplo/preset.toml";
    const SUGESTOES: &str = r#"{"pacman_extra":["htop"],"foreign_extra":[],"flatpak_extra":[],"flatpak_installed":true,"ignored":["neofetch","org.x.App"]}"#;

    /// `nodusctl` de mentira que devolve `sugestoes` para `preset suggest --json <preset>` e grava os demais argumentos em
    /// `nodusctl.args`. Toda chamada vai para `chamadas`.
    fn nodusctl_com_sugestoes(dir: &Path, versao: &str, sugestoes: &str) -> PathBuf {
        fs::write(dir.join("sugestoes.json"), sugestoes).unwrap();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl {versao}\"; exit 0; fi\n\
                 if [ \"$1\" = \"preset\" ] && [ \"$2\" = \"suggest\" ] && [ \"$3\" = \"--json\" ] && [ -n \"$4\" ] && [ -z \"$5\" ]; then cat '{d}/sugestoes.json'; exit 0; fi\n\
                 for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{d}/nodusctl.args'\nexit 0",
                d = dir.display()
            ),
        );
        bin
    }

    #[test]
    fn preset_unignore_so_com_nome_e_so_ele() {
        assert_eq!(Action::parse_path("preset_unignore", "htop".into()), Ok(Action::PresetUnignore("htop".into())));
        assert_eq!(Action::PresetUnignore("htop".into()).args(), vec!["preset", "unignore", "--", "htop"]);
        // Sem nome, a ação não existe: o `parse` sem texto recusa, não ignora.
        assert_eq!(Action::parse("preset_unignore", None).unwrap_err().kind, "invalid_argument");
        assert_eq!(Action::parse("preset_unignore", Some(1)).unwrap_err().kind, "invalid_argument");
        for nome in ["", "preset unignore", "Preset_unignore", "preset_unignore ", "preset_ignored", "preset_ignore", "unignore"] {
            assert_eq!(Action::parse_path(nome, "htop".into()).unwrap_err().kind, "not_allowed", "{nome:?}");
        }
    }

    #[test]
    fn preset_unignore_com_nome_e_n_juntos_nada_executa() {
        let dir = pasta();
        let bin = nodusctl_com_sugestoes(&dir, "0.1.4", SUGESTOES);
        let term = terminal_que_grava(&dir);
        let _guard = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let erro = run("preset_unignore", Some(1), Some("neofetch".into()), env(&bin, Some(PRESET), Some(&term), None), GUI).unwrap_err();
        assert_eq!(erro.kind, "invalid_argument");
        drop(_guard);
        assert!(chamadas(&dir).is_empty());
        nada_lancado(&dir);
    }

    #[test]
    fn preset_unignore_com_nome_da_lista_lanca_o_terminal_com_o_argv_exato() {
        for nome in ["neofetch", "org.x.App"] {
            let dir = pasta();
            let bin = nodusctl_com_sugestoes(&dir, "0.1.4", SUGESTOES);
            let term = terminal_que_grava(&dir);
            let saida = chamar_path("preset_unignore", nome, env(&bin, Some(PRESET), Some(&term), None)).unwrap();
            assert!(saida.launched, "{nome}");
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "preset", "unignore", "--", nome]
            );
            assert_eq!(saida.command, format!("{} preset unignore -- {nome}", bin.display()));
            assert_eq!(
                chamadas(&dir),
                ["--version", &format!("preset suggest --json {PRESET}")],
                "a GUI só confere a versão e relê a lista; o `unignore` roda no terminal"
            );
        }
    }

    #[test]
    fn preset_unignore_com_nome_fora_da_lista_nada_e_lancado() {
        let dir = pasta();
        let bin = nodusctl_com_sugestoes(&dir, "0.1.4", SUGESTOES);
        let term = terminal_que_grava(&dir);
        // `htop` está nas sugestões, mas não foi ignorado: não é item de `ignored`.
        let intrusos = [
            "", "htop", "neo", "neofetch2", "neofetch ", " neofetch", "NEOFETCH", "Neofetch", "neofetch\n", "org.x.app", "org.x",
            "-x", "--", "neofetch; touch PWNED", "$(touch PWNED)", "neofetch\0",
        ];
        for nome in intrusos {
            let erro = chamar_path("preset_unignore", nome, env(&bin, Some(PRESET), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "not_in_list", "{nome:?}");
        }
        nada_lancado(&dir);
        assert!(!dir.join("nodusctl.args").exists(), "o `unignore` nunca pode rodar fora do terminal");
    }

    #[test]
    fn preset_unignore_nome_hostil_da_lista_chega_ao_nodusctl_como_dado_pelo_involucro_real() {
        // Um nome com aspas e `;` (a CLI não o impede no config) está na lista: passa, e chega byte a byte.
        let dir = pasta();
        let hostil = format!("a'; touch {d}/PWNED; echo '", d = dir.display());
        let sugestoes = serde_json::json!({"pacman_extra": [], "foreign_extra": [], "flatpak_extra": [], "flatpak_installed": true, "ignored": [hostil]}).to_string();
        let bin = nodusctl_com_sugestoes(&dir, "0.1.4", &sugestoes);
        let term = terminal_que_executa(&dir);
        chamar_path("preset_unignore", &hostil, env(&bin, Some(PRESET), Some(&term), None)).unwrap();
        esperar(&dir.join("term.fim"), |t| t.contains("FIM"));
        let recebido = esperar(&dir.join("nodusctl.args"), |t| t.ends_with('\n'));
        assert_eq!(recebido.lines().collect::<Vec<_>>(), ["preset", "unignore", "--", hostil.as_str()]);
        assert!(!dir.join("PWNED").exists(), "o texto do nome virou comando");
    }

    #[test]
    fn preset_unignore_nome_com_espaco_vai_como_um_argumento_so() {
        let dir = pasta();
        let sugestoes = r#"{"pacman_extra":[],"foreign_extra":[],"flatpak_extra":[],"flatpak_installed":true,"ignored":["meu pacote"]}"#;
        let bin = nodusctl_com_sugestoes(&dir, "0.1.4", sugestoes);
        let term = terminal_que_grava(&dir);
        let saida = chamar_path("preset_unignore", "meu pacote", env(&bin, Some(PRESET), Some(&term), None)).unwrap();
        let args = argumentos_do_terminal(&dir);
        assert_eq!(args.len(), 10);
        assert_eq!(args[9], "meu pacote");
        assert!(saida.command.ends_with("preset unignore -- 'meu pacote'"), "{}", saida.command);
    }

    #[test]
    fn preset_unignore_lista_ilegivel_nada_e_lancado() {
        let term_dir = pasta();
        let term = terminal_que_grava(&term_dir);
        // A leitura falha (exit 1 com mensagem).
        let dir = pasta();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl 0.1.4\"; exit 0; fi\necho quebrou >&2; exit 1",
                d = dir.display()
            ),
        );
        let erro = chamar_path("preset_unignore", "neofetch", env(&bin, Some(PRESET), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "failed");
        // A leitura devolve algo que não é a forma esperada: erro, nunca "lista vazia".
        for lixo in ["", "não é json", "[]", "{}", r#"{"ignored":"x"}"#, r#"{"ignored":[7]}"#, r#"{"ignored":[null]}"#, r#"{"ignored":{"a":1}}"#] {
            let dir = pasta();
            let bin = nodusctl_com_sugestoes(&dir, "0.1.4", lixo);
            let erro = chamar_path("preset_unignore", "neofetch", env(&bin, Some(PRESET), Some(&term), None)).unwrap_err();
            assert_eq!(erro.kind, "bad_list", "{lixo:?}");
        }
        nada_lancado(&term_dir);
    }

    #[test]
    fn preset_unignore_sem_preset_valido_nada_executa() {
        for preset in [None, Some("preset.toml"), Some("")] {
            let dir = pasta();
            let bin = nodusctl_com_sugestoes(&dir, "0.1.4", SUGESTOES);
            let term = terminal_que_grava(&dir);
            let erro = chamar_path("preset_unignore", "neofetch", env(&bin, preset, Some(&term), None)).unwrap_err();
            assert!(["preset_not_set", "invalid_preset"].contains(&erro.kind), "{preset:?}: {}", erro.kind);
            assert!(chamadas(&dir).is_empty(), "{preset:?}");
            nada_lancado(&dir);
        }
    }

    #[test]
    fn preset_unignore_segue_as_mesmas_regras_de_terminal_versao_e_fallback() {
        let dir = pasta();
        let bin = nodusctl_com_sugestoes(&dir, "0.2.0", SUGESTOES);
        let term = terminal_que_grava(&dir);
        let erro = chamar_path("preset_unignore", "neofetch", env(&bin, Some(PRESET), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "version_mismatch");
        nada_lancado(&dir);

        let dir = pasta();
        let bin = nodusctl_com_sugestoes(&dir, "0.1.4", SUGESTOES);
        let erro = chamar_path("preset_unignore", "neofetch", env(&bin, Some(PRESET), Some(Path::new("/bin/sh")), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_terminal");
        assert!(chamadas(&dir).is_empty(), "nem a leitura da lista pode rodar com NODUS_TERMINAL ruim");

        let vazio = pasta();
        let saida = chamar_path("preset_unignore", "neofetch", env(&bin, Some(PRESET), None, Some(&vazio))).unwrap();
        assert!(!saida.launched);
        assert_eq!(saida.command, format!("{} preset unignore -- neofetch", bin.display()));
        nada_lancado(&dir);
    }

    // --- NODUS_MACHINE: `--machine <rótulo>` em `preset apply` e `preset adopt`, e na releitura do `unignore` ---

    /// Como `nodusctl_com_sugestoes`, mas exige `preset suggest --json <arquivo> --machine <rótulo>` (a releitura leva a máquina).
    fn nodusctl_com_sugestoes_e_maquina(dir: &Path, versao: &str, sugestoes: &str) -> PathBuf {
        fs::write(dir.join("sugestoes.json"), sugestoes).unwrap();
        let bin = dir.join("nodusctl");
        executavel(
            &bin,
            &format!(
                "echo \"$*\" >> '{d}/chamadas'\nif [ \"$1\" = \"--version\" ]; then echo \"nodusctl {versao}\"; exit 0; fi\n\
                 if [ \"$1\" = \"preset\" ] && [ \"$2\" = \"suggest\" ] && [ \"$3\" = \"--json\" ] && [ -n \"$4\" ] && [ \"$5\" = \"--machine\" ] && [ -n \"$6\" ] && [ -z \"$7\" ]; then cat '{d}/sugestoes.json'; exit 0; fi\n\
                 exit 0",
                d = dir.display()
            ),
        );
        bin
    }

    #[test]
    fn apply_e_adopt_levam_a_maquina_como_dois_argumentos_no_fim() {
        for (nome, comando) in [("preset_apply", "apply"), ("preset_adopt", "adopt")] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let term = terminal_que_grava(&dir);
            let saida = chamar(nome, env_maquina(&bin, Some("/tmp/p.toml"), Some("notebook"), Some(&term), None)).unwrap();
            assert!(saida.launched, "{nome}");
            assert_eq!(
                argumentos_do_terminal(&dir),
                ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "preset", comando, "/tmp/p.toml", "--machine", "notebook"],
                "{nome}"
            );
            assert_eq!(saida.command, format!("{} preset {comando} /tmp/p.toml --machine notebook", bin.display()), "{nome}");
            assert_eq!(chamadas(&dir), ["--version"], "{nome}: a GUI só confere a versão");
        }
    }

    #[test]
    fn sem_a_maquina_apply_e_adopt_ficam_como_eram() {
        for (nome, comando) in [("preset_apply", "apply"), ("preset_adopt", "adopt")] {
            let dir = pasta();
            let bin = nodusctl_falso(&dir, "0.1.4");
            let saida = chamar(nome, env_maquina(&bin, Some("/tmp/p.toml"), None, None, Some(&pasta()))).unwrap();
            assert_eq!(saida.command, format!("{} preset {comando} /tmp/p.toml", bin.display()), "{nome}");
        }
    }

    #[test]
    fn maquina_ruim_em_apply_adopt_e_unignore_nada_executa() {
        for valor in ["", "Notebook", "-x", "--yes", "a b", "a/b", "a;ls"] {
            for nome in ["preset_apply", "preset_adopt"] {
                let dir = pasta();
                let bin = nodusctl_falso(&dir, "0.1.4");
                let term = terminal_que_grava(&dir);
                let erro = chamar(nome, env_maquina(&bin, Some("/tmp/p.toml"), Some(valor), Some(&term), None)).unwrap_err();
                assert_eq!(erro.kind, "invalid_machine", "{nome} {valor:?}");
                assert!(chamadas(&dir).is_empty(), "{nome} {valor:?}: nem o `--version` pode rodar");
                nada_lancado(&dir);
            }
            let dir = pasta();
            let bin = nodusctl_com_sugestoes_e_maquina(&dir, "0.1.4", SUGESTOES);
            let term = terminal_que_grava(&dir);
            let e = env_maquina(&bin, Some(PRESET), Some(valor), Some(&term), None);
            let erro = chamar_path("preset_unignore", "neofetch", e).unwrap_err();
            assert_eq!(erro.kind, "invalid_machine", "unignore {valor:?}");
            assert!(chamadas(&dir).is_empty(), "unignore {valor:?}");
            nada_lancado(&dir);
        }
    }

    #[test]
    fn o_preset_ruim_vem_antes_da_maquina_ruim_nas_acoes() {
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let erro = chamar("preset_apply", env_maquina(&bin, None, Some("Maiuscula"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "preset_not_set");
        let erro = chamar("preset_adopt", env_maquina(&bin, Some("p.toml"), Some("Maiuscula"), Some(&term), None)).unwrap_err();
        assert_eq!(erro.kind, "invalid_preset");
        assert!(chamadas(&dir).is_empty());
    }

    #[test]
    fn acoes_sem_preset_ignoram_uma_maquina_ruim() {
        // `history_undo`, `workspace_unset` e os de dotfiles não usam o rótulo: NODUS_MACHINE ruim não pode atrapalhá-los.
        let dir = pasta();
        let bin = nodusctl_falso(&dir, "0.1.4");
        let term = terminal_que_grava(&dir);
        let saida = chamar_n("history_undo", Some(3), env_maquina(&bin, None, Some("Maiuscula"), Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(saida.command, format!("{} history undo 3", bin.display()));
        let saida = chamar("workspace_unset", env_maquina(&bin, None, Some("Maiuscula"), Some(&term), None)).unwrap();
        assert!(saida.launched);
    }

    #[test]
    fn unignore_rele_a_lista_com_a_maquina_mas_nao_a_leva_para_o_terminal() {
        let dir = pasta();
        let bin = nodusctl_com_sugestoes_e_maquina(&dir, "0.1.4", SUGESTOES);
        let term = terminal_que_grava(&dir);
        let saida = chamar_path("preset_unignore", "neofetch", env_maquina(&bin, Some(PRESET), Some("notebook"), Some(&term), None)).unwrap();
        assert!(saida.launched);
        assert_eq!(chamadas(&dir), ["--version", &format!("preset suggest --json {PRESET} --machine notebook")]);
        assert_eq!(
            argumentos_do_terminal(&dir),
            ["-e", "sh", "-c", WRAPPER, "sh", bin.to_str().unwrap(), "preset", "unignore", "--", "neofetch"],
            "`preset unignore` não tem `--machine`: a CLI recusaria"
        );
        assert_eq!(saida.command, format!("{} preset unignore -- neofetch", bin.display()));
    }
}
