use anyhow::{Context, Result};
use clap::Parser;
use clap::error::{ContextKind, ContextValue};
use cli::{
    Cli, Command, DotfilesAction, DotfilesDirAction, HistoryAction, PresetAction, ReposAction,
    UpdatesAction, WorkspaceAction,
};
use nodus_core::history::Manager;
use nodus_core::runner::CommandRunner;

mod adopt;
mod apply;
mod cli;
mod config;
mod discovery;
mod dotfiles;
mod dotfiles_adopt;
mod dotfiles_link;
mod dotfiles_undo;
mod hardware;
mod history;
mod preset_file;
mod process;
mod render;
mod repos_sync;
mod snapshot;
#[cfg(test)]
mod testutil;
mod undo;
mod undo_flatpak;
mod updates_apply;
mod workspace;

/// Troca caractere de controle por `?` antes de pôr texto no terminal (P-29). Vale para caminhos
/// do ambiente/config e para nomes vindos do argv, que não podem injetar sequência de terminal.
pub(crate) fn sem_controle(texto: &str) -> String {
    texto
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Extensão para pôr um caminho em texto de terminal (`display()` substituído por `seguro()`):
/// caracteres de controle viram `?` (P-29). Caminhos vindos de `HOME`/`XDG_*`, do config e do
/// histórico no fluxo de dotfiles/config/histórico não podem injetar sequência de terminal.
pub(crate) trait CaminhoSeguro {
    fn seguro(&self) -> String;
}

impl CaminhoSeguro for std::path::Path {
    fn seguro(&self) -> String {
        dotfiles::sem_controle(self)
    }
}

/// Toda saída de comando passa por aqui, não por `print!`: o `print!` do std entra em pânico com o
/// stdout fechado (`| head`, `| jq` ausente), porque o Rust ignora o `SIGPIPE` e o `write` falha com
/// `EPIPE`. Pipe fechado encerra em silêncio com 141 (128 + SIGPIPE, como `cat` e `ls`); qualquer
/// outro erro de escrita sobe normalmente. `exit` não roda destrutores: nenhum estado a gravar
/// depende de um `emit` que ainda não rodou (o `apply` grava o histórico antes do "Depois:").
fn emit(text: &str) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(erro) if erro.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(141),
        Err(erro) => Err(erro).context("escrevendo no stdout"),
    }
}

/// `Cli::parse()` sem caractere de controle vindo do argv no erro do `clap` (P-29). O `clap`
/// ecoa o argumento inválido cru, e em terminal isso injeta sequência de terminal. O `argv[0]`
/// (que vira `bin_name` no `Usage` e no `--help`) é sanitizado antes do parse; nos contextos do
/// erro os valores viram `?` e a mensagem sai em texto plano (sem cor e sem a dica `Suggested`,
/// que copia o valor cru). Os outros erros, `--help`, `--version`, cor e código de saída seguem
/// pelo `Error::exit` do `clap`.
fn parse_cli() -> Cli {
    let mut argv = std::env::args_os();
    let argv0 = argv.next().map(|nome| argv0_sem_controle(&nome));
    match Cli::try_parse_from(argv0.into_iter().chain(argv)) {
        Ok(cli) => cli,
        Err(mut erro) => {
            if escapar_contexto_do_erro(&mut erro) {
                escrever_erro(&erro.to_string());
                std::process::exit(erro.exit_code());
            }
            erro.exit();
        }
    }
}

/// Troca caractere de controle no `argv[0]` por `?` (P-29): o `clap` usa o basename do
/// executável no `Usage`/`--help`, fora dos contextos do erro. Olha o texto lossy porque o
/// `clap` extrai o basename (pode ser UTF-8 válido com controle mesmo com byte inválido na
/// pasta). Nome normal fica igual.
fn argv0_sem_controle(nome: &std::ffi::OsStr) -> std::ffi::OsString {
    let lossy = nome.to_string_lossy();
    if lossy.chars().any(char::is_control) {
        sem_controle(lossy.as_ref()).into()
    } else {
        nome.to_os_string()
    }
}

/// Escapa os valores do argv guardados nos contextos do erro do `clap`; `true` se algum mudou.
/// Os contextos são os do `clap` 4.6.7 do lockfile; um `value_parser` novo que ecoe o valor cru no
/// próprio `source` de `ValueValidation` precisaria sanitizar o erro dele (o `u32` de hoje não
/// ecoa, e `Error::raw` do derive não recebe argv alcançável pelo `Cli`).
fn escapar_contexto_do_erro(erro: &mut clap::Error) -> bool {
    let mut mudou = false;
    for kind in [
        ContextKind::InvalidArg,
        ContextKind::InvalidValue,
        ContextKind::InvalidSubcommand,
        ContextKind::PriorArg,
        ContextKind::TrailingArg,
    ] {
        let Some(valor) = erro.get(kind).cloned() else {
            continue;
        };
        let novo = match &valor {
            ContextValue::String(texto) => ContextValue::String(sem_controle(texto)),
            ContextValue::Strings(lista) => {
                ContextValue::Strings(lista.iter().map(|s| sem_controle(s.as_str())).collect())
            }
            _ => continue,
        };
        if novo != valor {
            let _ = erro.insert(kind, novo);
            mudou = true;
        }
    }
    if mudou {
        let _ = erro.remove(ContextKind::Suggested);
    }
    mudou
}

/// Escreve a mensagem do erro de parse com controle no stderr, ignorando erro de escrita como o
/// `Error::print` do `clap` (pipe fechado). Só erro de parse (stream do `clap`: stderr) chega
/// aqui; `--help`/`--version` não têm contexto de argv sanitizado.
fn escrever_erro(texto: &str) {
    use std::io::Write;
    let mut saida = std::io::stderr().lock();
    let _ = saida
        .write_all(texto.as_bytes())
        .and_then(|()| saida.flush());
}

fn main() -> Result<()> {
    let cli = parse_cli();
    match cli.command {
        Command::Inventory { json } => inventory(json),
        Command::Updates { json, action } => match action {
            None => updates(json),
            Some(UpdatesAction::Apply { json: apply_json }) => {
                updates_apply_command(json || apply_json)
            }
        },
        Command::Health { json } => health(json),
        Command::Snapshot { name } => snapshot_command(name),
        Command::Compare { a, b, all, json } => match (a, b) {
            (Some(a), Some(b)) => compare_command(&a, &b, json),
            _ if all => compare_all_command(json),
            _ => unreachable!("o clap exige dois rótulos ou --all"),
        },
        Command::History { json, action } => match action {
            None => show_history(json),
            Some(HistoryAction::Undo { n }) => history_undo(n),
        },
        Command::Dotfiles { json, action } => match action {
            None => dotfiles_command(json),
            Some(DotfilesAction::Adopt { path }) => dotfiles_adopt(&path),
            Some(DotfilesAction::Link {
                path: Some(path), ..
            }) => dotfiles_link(&path),
            Some(DotfilesAction::Link { all: true, .. }) => dotfiles_link_all(),
            Some(DotfilesAction::Link { .. }) => unreachable!("o clap exige um caminho ou --all"),
            Some(DotfilesAction::Dir {
                action: DotfilesDirAction::Set { dir },
            }) => dotfiles_dir_set(&dir),
        },
        Command::Repos {
            dir,
            fetch,
            json,
            action,
        } => match action {
            None => repos(dir.as_deref(), fetch, json),
            Some(ReposAction::Sync { dir, only, json }) => {
                repos_sync_command(dir.as_deref(), &only, json)
            }
        },
        Command::Workspace { dir, json, action } => match action {
            None => workspace_command(dir.as_deref(), json),
            Some(WorkspaceAction::Set { dir }) => workspace_set(&dir),
            Some(WorkspaceAction::Unset) => workspace_unset(),
        },
        Command::Preset { action } => match action {
            PresetAction::Init => preset_init(),
            PresetAction::Plan {
                file,
                json,
                machine,
            } => preset_plan(&file, json, machine.as_deref()),
            PresetAction::Suggest {
                file,
                json,
                all,
                machine,
            } => preset_suggest(&file, json, all, machine.as_deref()),
            PresetAction::Status { file, labels, json } => preset_status(&file, &labels, json),
            PresetAction::Adopt { file, machine } => preset_adopt(&file, machine.as_deref()),
            PresetAction::Ignored => preset_ignored(),
            PresetAction::Unignore { names } => preset_unignore(&names),
            PresetAction::Apply {
                file,
                skip_flatpak,
                machine,
            } => preset_apply(&file, skip_flatpak, machine.as_deref()),
        },
    }
}

fn read_and_parse_file(file: &std::path::Path) -> Result<nodus_core::preset::PresetFile> {
    let text = preset_file::read_preset(file)?;
    nodus_core::preset::parse_preset_file(&text)
        .with_context(|| format!("lendo {}", file.display()))
}

/// O que `[machines.<rótulo>]` fez no preset desta máquina, para o plano dizer.
struct MachineNotes {
    label: String,
    skipped: nodus_core::preset::Items,
    added: nodus_core::preset::Items,
}

fn read_for_machine(
    file: &std::path::Path,
    machine: Option<&str>,
) -> Result<(nodus_core::preset::Preset, Option<MachineNotes>)> {
    resolve_for_machine(&read_and_parse_file(file)?, machine)
}

/// O preset desta máquina: sem o que `[machines.<rótulo>]` pula e com o que acrescenta. O rótulo é
/// o de `--machine` (validado sempre) ou, só se o arquivo tem tabelas, o hostname; sem tabelas o
/// hostname nem é lido.
fn resolve_for_machine(
    parsed: &nodus_core::preset::PresetFile,
    machine: Option<&str>,
) -> Result<(nodus_core::preset::Preset, Option<MachineNotes>)> {
    let label = match machine {
        Some(label) => {
            nodus_core::snapshot::validate_name(label)?;
            Some(label.to_string())
        }
        None if parsed.has_machines() => Some(
            default_snapshot_name()
                .context("o preset tem `[machines]`; passe --machine <rótulo>")?,
        ),
        None => None,
    };
    Ok(match label {
        Some(label) => {
            let preset = parsed.for_machine(&label);
            let notes = MachineNotes {
                skipped: parsed.skipped(&label),
                added: parsed.added(&label),
                label,
            };
            (preset, Some(notes))
        }
        None => (parsed.preset.clone(), None),
    })
}

/// Avisa o que esta máquina pulou e acrescentou (nada se não mexeu em nada).
fn emit_machine_notes(notes: Option<&MachineNotes>) -> Result<()> {
    if let Some(notes) = notes {
        emit(&render::render_machine_changes(
            &notes.label,
            &notes.skipped,
            &notes.added,
        ))?;
    }
    Ok(())
}

/// Onde fica o histórico, a partir do ambiente. Resolvido antes de perguntar ou de executar: sem
/// lugar para registrar, o `apply` nem começa. No `updates apply`, só depois das saídas sem efeito
/// (`--json`, "nada a atualizar", sem terminal); ver `updates_apply::run` (P-26 S5).
fn history_file() -> Result<std::path::PathBuf> {
    history::history_path(
        std::env::var("XDG_STATE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

fn show_history(json: bool) -> Result<()> {
    let entries = history::read(&history_file()?)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&entries)?))?;
    } else {
        emit(&render::render_history(&entries))?;
    }
    Ok(())
}

/// Nomes dos pacotes de `pacman -Q` (todos) ou `-Qe` (instalados de propósito).
fn pacman_names(query: &str) -> Result<Vec<String>> {
    let output = process::RealRunner.run("pacman", &[query])?;
    Ok(nodus_core::inventory::parse_pacman_q(&output)?
        .into_iter()
        .map(|package| package.name)
        .collect())
}

fn dotfiles_history_undo(
    n: u32,
    entries: &[nodus_core::history::HistoryEntry],
    history_path: &std::path::Path,
) -> Result<()> {
    use std::io::IsTerminal;
    // A pasta-fonte vem do histórico (não assinado) e é revalidada contra o HOME real e contra o
    // texto cru do `$HOME`: um `dir` escrito à mão pode usar qualquer uma das formas (P-29 a1).
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let home = dotfiles::canonical_home(home_text.as_deref())?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = dotfiles_undo::Request {
        home: &home,
        raw_home: &raw_home,
        entries,
        n,
        interactive: stdin.is_terminal(),
        history_path,
        now_unix,
    };
    dotfiles_undo::undo_dotfile(&request, &mut stdin.lock(), &mut std::io::stdout())?;
    Ok(())
}

/// IDs dos apps Flatpak instalados no `--user` (o mesmo escopo do `preset apply`, ADR 0015). `--app`
/// deixa os runtimes de fora: nunca são alvo da reversão. ID fora da regra do Flatpak é descartado.
fn flatpak_user_apps() -> Result<Vec<String>> {
    let output = process::RealRunner
        .run(
            "flatpak",
            &["list", "--app", "--user", "--columns=application"],
        )
        .context("conferindo os apps Flatpak instalados")?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|id| nodus_core::preset::is_valid_flatpak_id(id))
        .map(String::from)
        .collect())
}

fn flatpak_history_undo(
    n: u32,
    entries: &[nodus_core::history::HistoryEntry],
    history_path: &std::path::Path,
) -> Result<()> {
    use std::io::IsTerminal;
    let installed = flatpak_user_apps()?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = undo_flatpak::Request {
        entries,
        n,
        installed: &installed,
        interactive: stdin.is_terminal(),
        now_unix,
    };
    undo_flatpak::undo(
        &request,
        &mut stdin.lock(),
        &mut std::io::stdout(),
        |command| {
            let (program, args) = command.split_first().context("comando vazio")?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok(process::run_interactive(program, &args)?)
        },
        flatpak_user_apps,
        history_path,
    )?;
    Ok(())
}

fn history_undo(n: u32) -> Result<()> {
    use std::io::IsTerminal;
    let history_path = history_file()?;
    let entries = history::read(&history_path)?;
    // O avanço de um repositório não tem desfazer (ADR 0034): recusa antes de qualquer outro caminho.
    if let Some(entry) = usize::try_from(n)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|index| entries.get(index))
        .filter(|entry| entry.manager == Manager::Repos)
    {
        anyhow::bail!("{}", repos_sync::undo_refusal(entry, n));
    }
    // Atualização do sistema (`updates apply`) não tem desfazer: recusa antes de consultar o pacman
    // ou o Flatpak (P-26 4f).
    nodus_core::undo::refuse_system_update(&entries, n)?;
    // Dotfile não passa pelo pacman: desvia antes de consultá-lo (ADR 0023).
    let is_adoption = usize::try_from(n)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|index| entries.get(index))
        .is_some_and(|entry| entry.manager == Manager::Dotfiles);
    if is_adoption {
        return dotfiles_history_undo(n, &entries, &history_path);
    }
    // Flatpak tem o seu caminho (sem simulação e sem pacman): desvia antes de consultar o pacman.
    let is_flatpak = usize::try_from(n)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|index| entries.get(index))
        .is_some_and(|entry| entry.manager == Manager::Flatpak);
    if is_flatpak {
        return flatpak_history_undo(n, &entries, &history_path);
    }
    let installed = pacman_names("-Q")?;
    let explicit = pacman_names("-Qe")?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = undo::Request {
        entries: &entries,
        n,
        installed: &installed,
        explicit: &explicit,
        interactive: stdin.is_terminal(),
        now_unix,
    };
    undo::undo(
        &request,
        &mut stdin.lock(),
        &mut std::io::stdout(),
        |command| {
            let (program, args) = command.split_first().context("comando vazio")?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok(process::run_capture(program, &args)?)
        },
        |command| {
            let (program, args) = command.split_first().context("comando vazio")?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok(process::run_interactive(program, &args)?)
        },
        || pacman_names("-Q"),
        &history_path,
    )?;
    Ok(())
}

fn preset_apply(file: &std::path::Path, skip_flatpak: bool, machine: Option<&str>) -> Result<()> {
    use std::io::IsTerminal;
    let history_path = history_file()?;
    let (preset, notes) = read_for_machine(file, machine)?;
    let mut plan = nodus_core::preset::collect_plan(&process::RealRunner, &preset)?;
    emit_machine_notes(notes.as_ref())?;
    if skip_flatpak {
        let (without, skipped) = apply::without_flatpak(&plan);
        plan = without;
        emit(&render::render_skipped_flatpak(&skipped))?;
    }
    emit(&render::render_plan(&plan))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let applied = apply::apply_with_history(
        &plan,
        interactive,
        &mut stdin.lock(),
        &mut std::io::stdout(),
        || {
            Ok(nodus_core::preset::flathub_configured(
                &process::RealRunner,
            )?)
        },
        |command| {
            let (program, args) = command.split_first().context("comando vazio")?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok(process::run_interactive(program, &args)?)
        },
        // Confere pelo estado real, não pelo código de saída (no Flatpak, recusar o prompt e falhar
        // saem os dois com exit 1).
        || {
            Ok(nodus_core::preset::collect_plan(
                &process::RealRunner,
                &preset,
            )?)
        },
        &history_path,
        now,
    )?;
    if let (apply::Outcome::Executed, Some(after)) = (applied.outcome, applied.after) {
        emit("Depois:\n")?;
        emit(&render::render_plan(&after))?;
        // Só cobra o que foi executado: um passo recusado continua faltando por escolha do dono.
        if applied.executed.contains(&Manager::Pacman) && !after.pacman_missing.is_empty() {
            anyhow::bail!("ainda faltam pacotes do pacman depois da instalação");
        }
        if applied.executed.contains(&Manager::Flatpak) && !after.flatpak_missing.is_empty() {
            anyhow::bail!("ainda faltam apps Flatpak depois da instalação");
        }
    }
    Ok(())
}

fn preset_init() -> Result<()> {
    let machine = nodus_core::preset::preset_from_machine(&process::RealRunner)?;
    if let Some(aviso) = render::init_warning(machine.flatpak_installed) {
        eprintln!("{aviso}");
    }
    emit(&nodus_core::preset::to_toml(&machine.preset))?;
    Ok(())
}

fn preset_plan(file: &std::path::Path, json: bool, machine: Option<&str>) -> Result<()> {
    let (preset, notes) = read_for_machine(file, machine)?;
    let plan = nodus_core::preset::collect_plan(&process::RealRunner, &preset)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&plan)?))?;
    } else {
        emit_machine_notes(notes.as_ref())?;
        emit(&render::render_plan(&plan))?;
    }
    Ok(())
}

fn preset_status(file: &std::path::Path, labels: &[String], json: bool) -> Result<()> {
    let preset = read_and_parse_file(file)?;
    let dir = dotfiles_source_dir()?;
    let (snapshots, unreadable) = if labels.is_empty() {
        snapshot::read_all(&dir)?
    } else {
        (snapshot::read_labels(&dir, labels)?, Vec::new())
    };
    let statuses: Vec<_> = snapshots
        .iter()
        .map(|snapshot| nodus_core::status::status_for(&preset, snapshot))
        .collect();
    if json {
        let report = render::status_json(&preset, &statuses, &unreadable)?;
        emit(&format!("{}\n", serde_json::to_string_pretty(&report)?))?;
    } else {
        emit(&render::render_status(&preset, &statuses, &unreadable))?;
    }
    Ok(())
}

fn preset_suggest(
    file: &std::path::Path,
    json: bool,
    all: bool,
    machine: Option<&str>,
) -> Result<()> {
    let (preset, _) = read_for_machine(file, machine)?;
    let suggestions = nodus_core::preset::collect_suggestions(&process::RealRunner, &preset)?;
    let config = config::read(&config_file()?)?;
    let (visible, hidden) = nodus_core::preset::hide_ignored(
        &suggestions,
        &config.ignore_pacman,
        &config.ignore_flatpak,
    );
    // Com `--all` mostra tudo; sem ele, só o que não foi ignorado, e conta o resto.
    let shown = if all { &suggestions } else { &visible };
    if json {
        emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&render::suggestions_json(shown, &hidden)?)?
        ))?;
    } else {
        emit(&render::render_suggestions(shown))?;
        emit(&render::render_ignored_note(&hidden, all))?;
    }
    Ok(())
}

fn preset_ignored() -> Result<()> {
    let config = config::read(&config_file()?)?;
    emit(&render::render_ignored(
        &config.ignore_pacman,
        &config.ignore_flatpak,
    ))
}

/// Mensagem do sucesso do `preset unignore`. Os nomes vêm do argv: troca controle por `?` (P-29).
fn unignore_message(names: &[String]) -> String {
    let shown: Vec<String> = names
        .iter()
        .map(|name| sem_controle(name.as_str()))
        .collect();
    format!(
        "Voltam a aparecer no adopt e no suggest: {}\n",
        shown.join(", ")
    )
}

fn preset_unignore(names: &[String]) -> Result<()> {
    config::remove_ignored(&config_file()?, names)?;
    emit(&unignore_message(names))
}

#[cfg(test)]
mod unignore_tests {
    use super::unignore_message;

    #[test]
    fn mensagem_do_unignore_escapa_controle_nos_nomes() {
        let msg = unignore_message(&["a".to_string(), "b\u{1b}[31mc".to_string()]);
        assert!(
            msg.contains("Voltam a aparecer no adopt e no suggest: a, b?[31mc\n"),
            "{msg:?}"
        );
        assert!(!msg.chars().any(|c| c.is_control() && c != '\n'), "{msg:?}");
    }
}

fn preset_adopt(file: &std::path::Path, machine: Option<&str>) -> Result<()> {
    use std::io::IsTerminal;
    let old_text = preset_file::read_preset(file)?;
    let parsed = nodus_core::preset::parse_preset_file(&old_text)
        .with_context(|| format!("lendo {}", file.display()))?;
    let (effective, _) = resolve_for_machine(&parsed, machine)?;
    let mut suggestions =
        nodus_core::preset::collect_suggestions(&process::RealRunner, &effective)?;
    // O que adotar vai para as listas compartilhadas. Um item que já está lá (mas esta máquina
    // pula) ficaria de fora do efetivo e seria oferecido, e `add_to_preset` o ignoraria: o
    // relatório diria "adotado" sem ter gravado nada.
    let known = &parsed.preset;
    suggestions
        .pacman_extra
        .retain(|name| !known.pacman.contains(name));
    suggestions
        .foreign_extra
        .retain(|name| !known.pacman.contains(name));
    suggestions
        .flatpak_extra
        .retain(|name| !known.flatpak.contains(name));
    // O que foi ignorado antes não é perguntado de novo.
    let config_path = config_file()?;
    let config = config::read(&config_path)?;
    let (suggestions, hidden) = nodus_core::preset::hide_ignored(
        &suggestions,
        &config.ignore_pacman,
        &config.ignore_flatpak,
    );
    if suggestions.is_empty() {
        emit(&render::render_suggestions(&suggestions))?;
        return emit(&render::render_ignored_note(&hidden, false));
    }
    let stdin = std::io::stdin();
    let adoption = adopt::ask(
        &suggestions,
        stdin.is_terminal(),
        &mut stdin.lock(),
        &mut std::io::stdout(),
    )?;
    if adoption.is_empty() && !adoption.has_ignored() {
        return emit("Nada foi adotado; o preset não foi alterado.\n");
    }
    let mut report = String::new();
    if !adoption.is_empty() {
        let new_text =
            nodus_core::preset::add_to_preset(&old_text, &adoption.pacman, &adoption.flatpak)?;
        preset_file::write_preset(file, &old_text, &new_text)?;
        report.push_str(&format!(
            "Adotado em {}: pacman {} ({}), flatpak {} ({}).\n",
            file.display(),
            adoption.pacman.len(),
            adoption.pacman.join(", "),
            adoption.flatpak.len(),
            adoption.flatpak.join(", ")
        ));
    }
    if adoption.has_ignored() {
        // O preset vem primeiro: se gravar a lista de ignorados falhar, o que foi adotado já está.
        let preset_written = !adoption.is_empty();
        config::add_ignored(
            &config_path,
            &adoption.ignored_pacman,
            &adoption.ignored_flatpak,
        )
        .with_context(|| {
            if preset_written {
                "o preset já foi escrito, mas não consegui gravar os itens ignorados"
            } else {
                "não consegui gravar os itens ignorados"
            }
        })?;
        report.push_str(&format!(
            "Ignorados para sempre (config {}): pacman {} ({}), flatpak {} ({}).\n",
            config_path.display(),
            adoption.ignored_pacman.len(),
            adoption.ignored_pacman.join(", "),
            adoption.ignored_flatpak.len(),
            adoption.ignored_flatpak.join(", ")
        ));
    }
    emit(&report)
}

/// Onde fica o config, a partir do ambiente.
fn config_file() -> Result<std::path::PathBuf> {
    config::config_path(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// A pasta gravada com `workspace set`, se houver. Só é chamada quando nem o argumento nem a variável
/// decidem (ver `workspace::resolve`).
fn stored_workspace() -> Result<Option<std::path::PathBuf>> {
    config::read_workspace(&config_file()?)
}

fn workspace_set(dir: &std::path::Path) -> Result<()> {
    // A mesma conferência da pasta informada: existe e é pasta. Grava o caminho real, não o digitado.
    let chosen = workspace::validate(dir)?;
    let file = config_file()?;
    config::write_workspace(&file, &chosen.path)?;
    if chosen.repo_count == 0 {
        eprintln!("aviso: a pasta não tem repositórios Git entre os filhos diretos");
    }
    emit(&format!(
        "Workspace gravado: {} (repositórios: {}); config: {}\n",
        chosen.path.display(),
        chosen.repo_count,
        file.display()
    ))
}

/// Grava a pasta-fonte dos dotfiles no config. Confere o que o `adopt` conferiria (existe, é pasta,
/// não é o HOME nem pasta de segredo) e grava o caminho real, não o digitado; o HOME é o da
/// variável (pelo caminho real), como no `adopt`.
fn dotfiles_dir_set(dir: &std::path::Path) -> Result<()> {
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let home = dotfiles::canonical_home(home_text.as_deref())?;
    let real = std::fs::canonicalize(dir)
        .with_context(|| format!("abrindo {}", dotfiles::sem_controle(dir)))?;
    if !real.is_dir() {
        anyhow::bail!("{} não é uma pasta", dotfiles::sem_controle(dir));
    }
    nodus_core::dotfiles::validate_dir(&home, &real).map_err(|e| match e {
        e @ nodus_core::dotfiles::DirError::DeniedSecret { .. } => {
            dotfiles::erro_validate_dir(&home, e)
        }
        e => anyhow::anyhow!("pasta-fonte {}: {e}", dotfiles::sem_controle(dir)),
    })?;
    let _ = raw_home.as_path();
    dotfiles::check_source_dir(&home, &home, &real)?;
    let file = config_file()?;
    let previous = config::read(&file)?.dotfiles_dir;
    config::write_dotfiles_dir(&file, &real)?;
    let mut text = format!(
        "Pasta-fonte dos dotfiles gravada: {}; config: {}\n",
        real.seguro(),
        file.seguro()
    );
    if let Some(old) = previous.filter(|old| *old != real) {
        text.push_str(&format!("Antes era: {}\n", old.seguro()));
    }
    emit(&text)
}

fn workspace_unset() -> Result<()> {
    let removed = config::clear_workspace(&config_file()?)?;
    emit(if removed {
        "Workspace gravado removido.\n"
    } else {
        "Não havia workspace gravado.\n"
    })
}

fn workspace_command(dir: Option<&std::path::Path>, json: bool) -> Result<()> {
    let report = workspace::resolve(
        dir,
        std::env::var("NODUS_WORKSPACE").ok().as_deref(),
        stored_workspace,
        std::env::var("HOME").ok().as_deref(),
    )?;
    if json {
        emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&workspace::report_json(&report))?
        ))?;
    } else {
        emit(&render::render_workspace(&report))?;
    }
    Ok(())
}

fn dotfiles_command(json: bool) -> Result<()> {
    // Os alvos dos links são comparados com o HOME cru e com o real: o `adopt` e o `link` gravam a
    // pasta-fonte canônica, e um `ln -s ~/x ~/y` feito à mão guarda o texto cru; com o HOME por
    // symlink, só um dos dois marcaria "fora do HOME" um link que está dentro (P-29 a3). Se o HOME
    // não resolve, o relatório (só leitura, uma nota na tela) segue com o cru, como antes.
    let home_text = std::env::var("HOME").ok();
    let raw = dotfiles::home_dir(home_text.as_deref())?;
    let real = dotfiles::canonical_home(home_text.as_deref()).unwrap_or_else(|_| raw.clone());
    let config = config::read(&config_file()?)?;
    let list = nodus_core::dotfiles::effective_list(&config.dotfiles_extra, &config.dotfiles_skip);
    let entries = dotfiles::report(&real, &[&real, &raw], &list)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&entries)?))?;
    } else {
        emit(&render::render_dotfiles(&entries))?;
    }
    Ok(())
}

/// A pasta-fonte (`dotfiles_dir` do config), já por `canonicalize`: o symlink aponta para dentro
/// dela, então ela precisa existir.
fn dotfiles_source_dir() -> Result<std::path::PathBuf> {
    let config_path = config_file()?;
    let source_dir = config::read(&config_path)?.dotfiles_dir.with_context(|| {
        format!(
            "falta a pasta-fonte: acrescente `dotfiles_dir = \"/caminho/absoluto\"` em {}",
            config_path.seguro()
        )
    })?;
    std::fs::canonicalize(&source_dir)
        .with_context(|| format!("a pasta-fonte {} não existe", source_dir.seguro()))
}

/// A pasta-fonte de `adopt` e `link`: a do config, canônica, e fora do destino de uma pasta de
/// segredo que seja symlink (P-29 a4). `status` e `compare` só leem snapshots e usam
/// `dotfiles_source_dir` direto; o `snapshot`, que **grava** `.nodus/snapshots/` na pasta-fonte,
/// confere a denylist por conta própria (a4c).
fn dotfiles_checked_source_dir(
    home: &std::path::Path,
    raw_home: &std::path::Path,
) -> Result<std::path::PathBuf> {
    let dir = dotfiles_source_dir()?;
    dotfiles::check_source_dir(home, raw_home, &dir)?;
    Ok(dir)
}

fn dotfiles_link(path: &str) -> Result<()> {
    use std::io::IsTerminal;
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let home = dotfiles::canonical_home(home_text.as_deref())?;
    let dir = dotfiles_checked_source_dir(&home, &raw_home)?;
    let history_path = history_file()?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = dotfiles_link::Request {
        home: &home,
        dir: &dir,
        path,
        interactive: stdin.is_terminal(),
        history_path: &history_path,
        now_unix,
    };
    dotfiles_link::link(&request, &mut stdin.lock(), &mut std::io::stdout())?;
    Ok(())
}

fn dotfiles_link_all() -> Result<()> {
    use std::io::IsTerminal;
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let home = dotfiles::canonical_home(home_text.as_deref())?;
    let dir = dotfiles_checked_source_dir(&home, &raw_home)?;
    let config = config::read(&config_file()?)?;
    let paths = nodus_core::dotfiles::effective_list(&config.dotfiles_extra, &config.dotfiles_skip);
    let history_path = history_file()?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = dotfiles_link::BatchRequest {
        home: &home,
        dir: &dir,
        paths: &paths,
        interactive: stdin.is_terminal(),
        history_path: &history_path,
        now_unix,
    };
    dotfiles_link::link_all(&request, &mut stdin.lock(), &mut std::io::stdout())?;
    Ok(())
}

fn dotfiles_adopt(path: &str) -> Result<()> {
    use std::io::IsTerminal;
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let home = dotfiles::canonical_home(home_text.as_deref())?;
    let dir = dotfiles_checked_source_dir(&home, &raw_home)?;
    let history_path = history_file()?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = dotfiles_adopt::Request {
        home: &home,
        dir: &dir,
        path,
        interactive: stdin.is_terminal(),
        history_path: &history_path,
        now_unix,
    };
    dotfiles_adopt::adopt(&request, &mut stdin.lock(), &mut std::io::stdout())?;
    Ok(())
}

/// Os repositórios filhos diretos da pasta pedida, ou da de workspace (`repos` e `repos sync`).
fn workspace_repos(dir: Option<&std::path::Path>) -> Result<Vec<discovery::RepoDir>> {
    let (dir, source) = workspace::pick_dir(
        dir,
        std::env::var("NODUS_WORKSPACE").ok().as_deref(),
        stored_workspace,
        std::env::var("HOME").ok().as_deref(),
    )?;
    if let Some(source) = source {
        // stderr: o stdout fica só com o resultado (`--json` continua JSON puro).
        eprintln!("Workspace: {} ({})", dir.display(), source.label());
    }
    discovery::find_repos(&dir).with_context(|| format!("lendo {}", dir.display()))
}

fn repos_sync_command(dir: Option<&std::path::Path>, only: &[String], json: bool) -> Result<()> {
    use std::io::IsTerminal;
    let repos = repos_sync::select_repos(workspace_repos(dir)?, only)?;
    let history_path = history_file()?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = repos_sync::Request {
        repos: &repos,
        interactive: stdin.is_terminal(),
        json,
        history_path: &history_path,
        now_unix,
    };
    repos_sync::run(
        &request,
        &process::RealRunner,
        &mut stdin.lock(),
        &mut std::io::stdout(),
    )?;
    Ok(())
}

fn repos(dir: Option<&std::path::Path>, fetch: bool, json: bool) -> Result<()> {
    let found = workspace_repos(dir)?;
    let mut statuses = Vec::with_capacity(found.len());
    for repo in &found {
        let path = repo
            .path
            .to_str()
            .with_context(|| format!("caminho fora de UTF-8: {}", repo.path.display()))?;
        statuses.push(nodus_core::repos::inspect_repo(
            &process::RealRunner,
            &repo.name,
            path,
            fetch,
        ));
    }
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&statuses)?))?;
    } else {
        emit(&render::render_repos(&statuses))?;
    }
    Ok(())
}

fn updates(json: bool) -> Result<()> {
    let updates = nodus_core::updates::collect_updates(&process::RealRunner)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&updates)?))?;
    } else {
        emit(&render::render_updates(&updates))?;
    }
    Ok(())
}

/// `updates apply` (ADR 0037): coleta a lista como o `updates` e entrega ao módulo, que mostra o
/// plano, pergunta e roda cada passo com o terminal herdado.
fn updates_apply_command(json: bool) -> Result<()> {
    use std::io::IsTerminal;
    let updates = nodus_core::updates::collect_updates(&process::RealRunner)?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("o relógio do sistema está antes de 1970")?
        .as_secs();
    let stdin = std::io::stdin();
    let request = updates_apply::Request {
        interactive: stdin.is_terminal(),
        json,
        now_unix,
    };
    updates_apply::run(
        &updates,
        &request,
        &mut stdin.lock(),
        &mut std::io::stdout(),
        history_file,
        |command| {
            let Some((program, args)) = command.split_first() else {
                return Err(nodus_core::runner::RunnerError::Spawn {
                    program: String::new(),
                    reason: "comando vazio".to_string(),
                });
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            process::run_interactive(program, &args)
        },
    )?;
    Ok(())
}

/// Nomes das pastas em `dir` (`/usr/lib/modules`). Pasta ausente ou ilegível dá lista vazia (o
/// núcleo decide "não deu para decidir"); arquivo, symlink e nome fora de UTF-8 ficam de fora.
fn module_dir_names(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Profundidade máxima da varredura de `/etc` (medido: a árvore real tem 3 níveis).
const ETC_MAX_DEPTH: usize = 12;

/// Percorre `root` (em produção, `/etc`) atrás de `.pacnew`/`.pacsave`. Não segue symlink, só conta
/// arquivo regular, e os caminhos saem como se a raiz fosse `/etc`. Pasta que não abre (sem
/// permissão) ou funda demais entra na contagem em vez de sumir: "nenhum achado" só vale com a
/// cobertura à vista.
fn scan_etc(root: &std::path::Path) -> nodus_core::health::EtcScan {
    let mut scan = nodus_core::health::EtcScan::default();
    let mut pilha = vec![(root.to_path_buf(), String::from("/etc"), 0usize)];
    while let Some((dir, mostrado, fundura)) = pilha.pop() {
        if fundura > ETC_MAX_DEPTH {
            scan.unreadable_dirs += 1;
            continue;
        }
        let Ok(entradas) = std::fs::read_dir(&dir) else {
            scan.unreadable_dirs += 1;
            continue;
        };
        for entrada in entradas.filter_map(Result::ok) {
            let Ok(tipo) = entrada.file_type() else {
                continue;
            };
            let Some(nome) = entrada.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let caminho = format!("{mostrado}/{nome}");
            if tipo.is_dir() {
                pilha.push((entrada.path(), caminho, fundura + 1));
            } else if tipo.is_file() && nodus_core::health::classify_config_file(&caminho).is_some()
            {
                scan.paths.push(caminho);
            }
        }
    }
    scan
}

/// Teto do `files` de um pacote no banco do `pacman` (achado B-4). Medido em 2026-12-02: o maior
/// dos 350 pacotes tem 606 KB; 16 MiB é ~26x isso. Acima dele o pacote conta como não varrido; se
/// um dia um `files` real passar do teto, o aviso vira permanente e a saída é subir esta constante.
const FILES_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Backups do `pacman` fora de `/etc`, pelo banco local (`db`, em produção
/// `/var/lib/pacman/local`): para cada caminho de `%BACKUP%`, vê se existe `.pacnew`/`.pacsave` ao
/// lado, sob `root` (em produção `/`). Só arquivo regular conta (symlink e pasta com nome de
/// `.pacnew` não). Entram em `unreadable_dirs` (a cobertura fica à vista: "nenhum achado" só vale
/// com ela): banco que não abre, entrada do banco que é symlink (não é seguida), `files` que não
/// abre, que não é arquivo regular ou que passa de `FILES_MAX_BYTES` (olha o tipo antes de abrir:
/// um FIFO travaria o `open`), e pasta do backup sem permissão de atravessar. Pacote sem `files` e
/// arquivo solto no banco são normais e não contam.
fn scan_backup_outside_etc(
    db: &std::path::Path,
    root: &std::path::Path,
) -> nodus_core::health::EtcScan {
    let mut scan = nodus_core::health::EtcScan::default();
    let Ok(pacotes) = std::fs::read_dir(db) else {
        scan.unreadable_dirs += 1;
        return scan;
    };
    let mut candidatos = std::collections::BTreeSet::new();
    for pacote in pacotes.filter_map(Result::ok) {
        match pacote.file_type() {
            Ok(tipo) if tipo.is_dir() => {}
            Ok(tipo) if tipo.is_symlink() => {
                scan.unreadable_dirs += 1;
                continue;
            }
            _ => continue,
        }
        let arquivo = pacote.path().join("files");
        match std::fs::symlink_metadata(&arquivo) {
            Err(erro) if erro.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                scan.unreadable_dirs += 1;
                continue;
            }
            Ok(meta) if !meta.is_file() || meta.len() > FILES_MAX_BYTES => {
                scan.unreadable_dirs += 1;
                continue;
            }
            Ok(_) => {}
        }
        match std::fs::read_to_string(&arquivo) {
            Ok(texto) => candidatos.extend(nodus_core::health::parse_backup_outside_etc(&texto)),
            Err(_) => scan.unreadable_dirs += 1,
        }
    }
    for caminho in candidatos {
        let mut sem_permissao = false;
        for sufixo in [".pacnew", ".pacsave"] {
            let no_disco = root.join(format!("{}{sufixo}", caminho.trim_start_matches('/')));
            match std::fs::symlink_metadata(no_disco) {
                Ok(meta) if meta.is_file() => scan.paths.push(format!("{caminho}{sufixo}")),
                // Sem atravessar a pasta do backup não dá para dizer que não há `.pacnew`: conta
                // uma vez por backup (são dois sufixos). Outros erros (ausente etc.) são "não há".
                Err(erro) if erro.kind() == std::io::ErrorKind::PermissionDenied => {
                    sem_permissao = true;
                }
                _ => {}
            }
        }
        if sem_permissao {
            scan.unreadable_dirs += 1;
        }
    }
    scan
}

/// `/etc` (varredura) mais os backups de fora dele (banco do `pacman`), numa contagem só.
fn scan_config(
    etc: &std::path::Path,
    db: &std::path::Path,
    root: &std::path::Path,
) -> nodus_core::health::EtcScan {
    let mut scan = scan_etc(etc);
    let fora = scan_backup_outside_etc(db, root);
    scan.paths.extend(fora.paths);
    scan.unreadable_dirs += fora.unreadable_dirs;
    scan
}

fn health(json: bool) -> Result<()> {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .context("lendo /proc/sys/kernel/osrelease")?;
    let modules = module_dir_names(std::path::Path::new("/usr/lib/modules"));
    let etc = scan_config(
        std::path::Path::new("/etc"),
        std::path::Path::new("/var/lib/pacman/local"),
        std::path::Path::new("/"),
    );
    let health = nodus_core::health::collect_health(&process::RealRunner, &kernel, &modules, &etc)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&health)?))?;
    } else {
        emit(&render::render_health(&health))?;
    }
    Ok(())
}

/// Rótulo padrão: o hostname. Fora da regra do rótulo (maiúsculas, por exemplo), recusa e pede
/// `--name`, em vez de trocar o nome em silêncio.
fn default_snapshot_name() -> Result<String> {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .context("lendo /proc/sys/kernel/hostname")?;
    label_from_hostname(&host)
}

/// Separada de `default_snapshot_name` para poder ser testada: o hostname do runner não é
/// controlável.
fn label_from_hostname(host: &str) -> Result<String> {
    let host = host.trim().to_string();
    nodus_core::snapshot::validate_name(&host)
        .with_context(|| format!("o hostname {host:?} não serve de rótulo; use --name"))?;
    Ok(host)
}

fn snapshot_command(name: Option<String>) -> Result<()> {
    // O HOME e a pasta-fonte vêm antes de qualquer programa externo: sem HOME o snapshot erra, em
    // vez de gravar `dotfiles: false` em silêncio.
    // O snapshot GRAVA `.nodus/snapshots/` na pasta-fonte: não grava dentro de uma pasta de segredo
    // (P-29 a4c). Só o lado "dentro": ele não copia segredo, então a pasta-fonte que CONTÉM uma
    // pasta de segredo (layout stow) segue valendo, como no `undo`. A checagem passa o HOME real e
    // o cru (para reconhecer ancestral do cru, P-29); as entradas do relatório seguem lendo o HOME
    // cru. Um HOME que não existe não tem pasta de segredo nem pasta-fonte dentro dele (ela
    // existe), então continua valendo o texto cru.
    let home_text = std::env::var("HOME").ok();
    let raw_home = dotfiles::home_dir(home_text.as_deref())?;
    let real_home = match std::fs::canonicalize(&raw_home) {
        Ok(real) => real,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => raw_home.clone(),
        Err(e) => {
            return Err(e).with_context(|| {
                format!("resolvendo o HOME {}", dotfiles::sem_controle(&raw_home))
            });
        }
    };
    let dir = dotfiles_source_dir()?;
    nodus_core::dotfiles::validate_dir(&real_home, &dir).map_err(|e| match e {
        e @ nodus_core::dotfiles::DirError::DeniedSecret { .. } => {
            dotfiles::erro_validate_dir(&real_home, e)
        }
        e => anyhow::anyhow!("pasta-fonte {}: {e}", dotfiles::sem_controle(&dir)),
    })?;
    dotfiles::check_source_dir_inside(&real_home, &raw_home, &dir)?;
    let name = match name {
        Some(name) => name,
        None => default_snapshot_name()?,
    };
    // Falha antes de rodar qualquer programa externo.
    nodus_core::snapshot::validate_name(&name)?;
    let config = config::read(&config_file()?)?;
    let list = nodus_core::dotfiles::effective_list(&config.dotfiles_extra, &config.dotfiles_skip);
    let entries = dotfiles::dotfile_entries(&raw_home, &dir, &list)?;
    let os_release = std::fs::read_to_string("/etc/os-release").context("lendo /etc/os-release")?;
    let os = nodus_core::inventory::parse_os_release(&os_release)?;
    let machine = nodus_core::preset::preset_from_machine(&process::RealRunner)?;
    let snapshot = nodus_core::snapshot::build(&name, &os, &machine)?.with_dotfiles(entries)?;
    let path = snapshot::write(&dir, &snapshot)?;
    emit(&format!(
        "Snapshot gravado em {}\nO commit e o push são seus: o nodus não roda git.\n",
        path.display()
    ))
}

fn compare_command(a: &str, b: &str, json: bool) -> Result<()> {
    let dir = dotfiles_source_dir()?;
    let first = snapshot::read(&dir, a)?;
    let second = snapshot::read(&dir, b)?;
    let comparison = nodus_core::compare::compare(&first, &second);
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&comparison)?))?;
    } else {
        emit(&render::render_comparison(&comparison))?;
    }
    Ok(())
}

/// Todos os pares de snapshots legíveis, em ordem de rótulo (`read_all` já ordena). Ilegível vira
/// aviso; com menos de dois legíveis a lista de pares é vazia e não é erro.
fn compare_all_command(json: bool) -> Result<()> {
    let dir = dotfiles_source_dir()?;
    let (snapshots, unreadable) = snapshot::read_all(&dir)?;
    let mut comparisons = Vec::new();
    for (i, first) in snapshots.iter().enumerate() {
        for second in &snapshots[i + 1..] {
            comparisons.push(nodus_core::compare::compare(first, second));
        }
    }
    if json {
        let unreadable: Vec<_> = unreadable
            .iter()
            .map(|u| serde_json::json!({"label": u.label, "reason": u.reason}))
            .collect();
        let report = serde_json::json!({"comparisons": comparisons, "unreadable": unreadable});
        emit(&format!("{}\n", serde_json::to_string_pretty(&report)?))?;
    } else {
        emit(&render::render_all_comparisons(
            snapshots.len(),
            &comparisons,
            &unreadable,
        ))?;
    }
    Ok(())
}

fn inventory(json: bool) -> Result<()> {
    let os_release = std::fs::read_to_string("/etc/os-release").context("lendo /etc/os-release")?;
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .context("lendo /proc/sys/kernel/osrelease")?;
    let hardware = hardware::read_hardware()?;
    let inventory =
        nodus_core::inventory::collect(&process::RealRunner, &os_release, &kernel, hardware)?;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&inventory)?))?;
    } else {
        emit(&render::render_text(&inventory))?;
    }
    Ok(())
}

#[cfg(test)]
mod hostname_tests {
    use super::label_from_hostname;

    #[test]
    fn hostname_valido_vira_rotulo_sem_o_fim_de_linha() {
        // O kernel entrega "arch-pc\n"; o rótulo é o nome sem o `\n`.
        assert_eq!(label_from_hostname("arch-pc\n").unwrap(), "arch-pc");
    }

    #[test]
    fn hostname_no_limite_de_63_caracteres_serve() {
        let host = "a".repeat(63);
        assert_eq!(label_from_hostname(&host).unwrap(), host);
    }

    #[test]
    fn hostname_fora_da_regra_do_rotulo_recusa_e_manda_usar_name() {
        let longo = "a".repeat(64);
        for ruim in ["Meu-PC", "", "a b", "é", longo.as_str()] {
            let erro = label_from_hostname(ruim).unwrap_err();
            let texto = format!("{erro:#}");
            assert!(texto.contains("--name"), "{ruim:?}: {texto}");
            assert!(
                texto.contains(&format!("{:?}", ruim.trim())),
                "{ruim:?}: a mensagem deve citar o hostname recusado: {texto}"
            );
        }
    }
}

#[cfg(test)]
mod modules_tests {
    use super::{module_dir_names, scan_etc};
    use crate::testutil::TmpDir;
    use std::fs;

    fn achados(tmp: &TmpDir) -> (Vec<String>, usize) {
        let mut scan = scan_etc(tmp.path());
        scan.paths.sort();
        (scan.paths, scan.unreadable_dirs)
    }

    #[test]
    fn etc_acha_pacnew_e_pacsave_em_qualquer_subpasta_com_o_caminho_de_etc() {
        let tmp = TmpDir::novo();
        fs::create_dir_all(tmp.path().join("a/b")).unwrap();
        fs::write(tmp.path().join("a/b/c.pacnew"), "x").unwrap();
        fs::write(tmp.path().join("a/b/ok.conf"), "x").unwrap();
        fs::write(tmp.path().join("x.pacsave"), "x").unwrap();
        assert_eq!(
            achados(&tmp),
            (vec!["/etc/a/b/c.pacnew".into(), "/etc/x.pacsave".into()], 0)
        );
    }

    #[test]
    fn etc_nao_entra_em_symlink_para_pasta() {
        let tmp = TmpDir::novo();
        fs::create_dir_all(tmp.path().join("fora")).unwrap();
        fs::write(tmp.path().join("fora/alvo.pacnew"), "x").unwrap();
        fs::create_dir(tmp.path().join("etc")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("fora"), tmp.path().join("etc/link")).unwrap();
        let scan = scan_etc(&tmp.path().join("etc"));
        assert!(scan.paths.is_empty(), "{:?}", scan.paths);
        assert_eq!(scan.unreadable_dirs, 0);
    }

    #[test]
    fn etc_symlink_com_nome_de_pacnew_nao_conta() {
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join("etc")).unwrap();
        fs::write(tmp.path().join("alvo"), "x").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("alvo"), tmp.path().join("etc/x.pacnew"))
            .unwrap();
        assert!(scan_etc(&tmp.path().join("etc")).paths.is_empty());
    }

    #[test]
    fn etc_pasta_com_nome_de_pacnew_nao_conta_mas_e_percorrida() {
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join("foo.pacnew")).unwrap();
        fs::write(tmp.path().join("foo.pacnew/dentro.conf"), "x").unwrap();
        fs::write(tmp.path().join("foo.pacnew/y.pacsave"), "x").unwrap();
        assert_eq!(achados(&tmp), (vec!["/etc/foo.pacnew/y.pacsave".into()], 0));
    }

    #[test]
    fn etc_pasta_sem_permissao_conta_e_o_resto_segue() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join("fechada")).unwrap();
        fs::write(tmp.path().join("fechada/escondido.pacnew"), "x").unwrap();
        fs::write(tmp.path().join("ok.pacnew"), "x").unwrap();
        fs::set_permissions(
            tmp.path().join("fechada"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let resultado = achados(&tmp);
        fs::set_permissions(
            tmp.path().join("fechada"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(resultado, (vec!["/etc/ok.pacnew".into()], 1));
    }

    #[test]
    fn etc_raiz_inexistente_conta_uma_pasta_e_nao_acha_nada() {
        let tmp = TmpDir::novo();
        let scan = scan_etc(&tmp.path().join("nao-existe"));
        assert!(scan.paths.is_empty());
        assert_eq!(scan.unreadable_dirs, 1);
    }

    #[test]
    fn etc_o_teto_de_profundidade_e_exato() {
        // Raiz = nível 0. Com 12 pastas aninhadas o arquivo está no nível 12 (varrido); com 13, a
        // pasta do nível 13 passa do teto e conta como não varrida.
        let funda = |niveis: usize| {
            let tmp = TmpDir::novo();
            let mut dir = tmp.path().to_path_buf();
            for _ in 0..niveis {
                dir.push("d");
            }
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("x.pacnew"), "x").unwrap();
            let scan = scan_etc(tmp.path());
            (scan.paths.len(), scan.unreadable_dirs)
        };
        assert_eq!(funda(12), (1, 0));
        assert_eq!(funda(13), (0, 1));
    }

    #[test]
    fn etc_nome_fora_de_utf8_fica_de_fora() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = TmpDir::novo();
        fs::write(
            tmp.path()
                .join(std::ffi::OsStr::from_bytes(b"x\xff.pacnew")),
            "x",
        )
        .unwrap();
        fs::write(tmp.path().join("ok.pacnew"), "x").unwrap();
        assert_eq!(achados(&tmp), (vec!["/etc/ok.pacnew".into()], 0));
    }

    #[test]
    fn lista_so_as_pastas_e_nao_os_arquivos() {
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join("7.3.6-arch1-2")).unwrap();
        fs::create_dir(tmp.path().join("6.12.5-lts")).unwrap();
        fs::write(tmp.path().join("6.6.6-arquivo"), "x").unwrap();
        let mut nomes = module_dir_names(tmp.path());
        nomes.sort();
        assert_eq!(nomes, vec!["6.12.5-lts", "7.3.6-arch1-2"]);
    }

    #[test]
    fn pasta_vazia_ou_ausente_da_lista_vazia() {
        let tmp = TmpDir::novo();
        assert!(module_dir_names(tmp.path()).is_empty());
        assert!(module_dir_names(&tmp.path().join("nao-existe")).is_empty());
    }

    #[test]
    fn symlink_para_pasta_nao_conta() {
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join("alvo")).unwrap();
        fs::create_dir(tmp.path().join("modulos")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("alvo"), tmp.path().join("modulos/7.9.9"))
            .unwrap();
        assert!(module_dir_names(&tmp.path().join("modulos")).is_empty());
    }

    #[test]
    fn nome_fora_de_utf8_fica_de_fora() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = TmpDir::novo();
        fs::create_dir(tmp.path().join(std::ffi::OsStr::from_bytes(b"7.\xff.0"))).unwrap();
        fs::create_dir(tmp.path().join("7.3.6-arch1-2")).unwrap();
        assert_eq!(module_dir_names(tmp.path()), vec!["7.3.6-arch1-2"]);
    }
}

#[cfg(test)]
mod backup_tests {
    use super::{FILES_MAX_BYTES, scan_backup_outside_etc, scan_config};
    use crate::testutil::TmpDir;
    use std::fs;
    use std::path::Path;

    /// `files` de `avahi` (cópia enxuta do banco real, 2026-12-02): um backup em `/etc` e um fora.
    const AVAHI: &str = "%FILES%\nusr/lib/avahi/service-types.db\n\n%BACKUP%\n\
        etc/avahi/hosts\t186990ae1edac95a88dbef6a36a07716\n\
        usr/lib/avahi/service-types.db\ta227bb9772db69a92f7998db6a58e597\n\n";
    /// O de `krb5`: `var/lib/krb5kdc/kdc.conf`.
    const KRB5: &str = "%FILES%\nvar/lib/krb5kdc/kdc.conf\n\n%BACKUP%\nvar/lib/krb5kdc/kdc.conf\t31d9294b735f6ac0c94efd549ff0516e\n\n";

    /// Banco em `tmp/db` e raiz do sistema em `tmp/root`.
    fn cenario(pacotes: &[(&str, &str)]) -> TmpDir {
        let tmp = TmpDir::novo();
        fs::create_dir_all(tmp.path().join("root")).unwrap();
        for (nome, files) in pacotes {
            let dir = tmp.path().join("db").join(nome);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("files"), files).unwrap();
        }
        fs::create_dir_all(tmp.path().join("db")).unwrap();
        tmp
    }

    fn escreve(tmp: &TmpDir, relativo: &str) {
        let caminho = tmp.path().join("root").join(relativo);
        fs::create_dir_all(caminho.parent().unwrap()).unwrap();
        fs::write(caminho, "x").unwrap();
    }

    fn acha(tmp: &TmpDir) -> (Vec<String>, usize) {
        let mut scan = scan_backup_outside_etc(&tmp.path().join("db"), &tmp.path().join("root"));
        scan.paths.sort();
        (scan.paths, scan.unreadable_dirs)
    }

    #[test]
    fn acha_o_pacnew_ao_lado_de_um_backup_fora_de_etc() {
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 0)
        );
    }

    #[test]
    fn acha_pacnew_e_pacsave_de_pacotes_diferentes() {
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        assert_eq!(
            acha(&tmp),
            (
                vec![
                    "/usr/lib/avahi/service-types.db.pacnew".into(),
                    "/var/lib/krb5kdc/kdc.conf.pacsave".into()
                ],
                0
            )
        );
    }

    #[test]
    fn sem_pacnew_ao_lado_nao_acha_nada() {
        // O avahi tem só o arquivo e um `.pacnew` de outro nome (nada a achar); o krb5 tem o seu
        // `.pacsave`, para o efeito existir e o teste não passar sobre um achador vazio.
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db");
        escreve(&tmp, "usr/lib/avahi/outro.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        assert_eq!(
            acha(&tmp),
            (vec!["/var/lib/krb5kdc/kdc.conf.pacsave".into()], 0)
        );
    }

    #[test]
    fn backup_dentro_de_etc_fica_para_a_varredura_de_etc() {
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI)]);
        escreve(&tmp, "etc/avahi/hosts.pacnew");
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 0)
        );
    }

    #[test]
    fn symlink_ou_pasta_com_nome_de_pacnew_nao_conta() {
        // O terceiro pacote tem um `.pacnew` de verdade: só ele deve aparecer.
        let tmp = cenario(&[
            ("avahi-1:0.9rc5-2", AVAHI),
            ("krb5-1.22.2-2", KRB5),
            ("ok", "%BACKUP%\nusr/lib/ok.conf\t00\n"),
        ]);
        escreve(&tmp, "usr/lib/ok.conf.pacnew");
        escreve(&tmp, "alvo");
        fs::create_dir_all(tmp.path().join("root/usr/lib/avahi")).unwrap();
        std::os::unix::fs::symlink(
            tmp.path().join("root/alvo"),
            tmp.path()
                .join("root/usr/lib/avahi/service-types.db.pacnew"),
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("root/var/lib/krb5kdc/kdc.conf.pacsave")).unwrap();
        assert_eq!(acha(&tmp), (vec!["/usr/lib/ok.conf.pacnew".into()], 0));
    }

    #[test]
    fn pasta_do_caminho_sem_permissao_conta_uma_nao_varrida_e_o_resto_segue() {
        // Achado I-1 do auditor: sem atravessar `usr/lib/avahi`, o `stat` do `.pacnew` dá
        // "permissão negada", e isso não pode virar "nenhum". É UMA pasta (o backup tem dois
        // sufixos a olhar), e o `.pacsave` do krb5, que é legível, continua saindo.
        use std::os::unix::fs::PermissionsExt;
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        let fechada = tmp.path().join("root/usr/lib/avahi");
        fs::set_permissions(&fechada, fs::Permissions::from_mode(0o000)).unwrap();
        let resultado = acha(&tmp);
        fs::set_permissions(&fechada, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resultado,
            (vec!["/var/lib/krb5kdc/kdc.conf.pacsave".into()], 1)
        );
    }

    #[test]
    fn o_mesmo_backup_em_dois_pacotes_conta_uma_vez() {
        let tmp = cenario(&[("avahi-a", AVAHI), ("avahi-b", AVAHI)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 0)
        );
    }

    #[test]
    fn caminho_com_ponto_ponto_no_banco_nao_sai_da_raiz() {
        // O banco lista um backup válido e um que tenta sair da raiz; só o válido vale, e o
        // `.pacnew` fora da raiz (em `tmp/fora/x.pacnew`) não é visto.
        let malicioso = "%BACKUP%\nusr/lib/ok.conf\t00\n../fora/x\t00\n";
        let tmp = cenario(&[("p", malicioso)]);
        escreve(&tmp, "usr/lib/ok.conf.pacnew");
        fs::create_dir_all(tmp.path().join("fora")).unwrap();
        fs::write(tmp.path().join("fora/x.pacnew"), "x").unwrap();
        assert_eq!(acha(&tmp), (vec!["/usr/lib/ok.conf.pacnew".into()], 0));
    }

    #[test]
    fn banco_inexistente_conta_uma_e_nao_acha_nada() {
        let tmp = TmpDir::novo();
        let scan = scan_backup_outside_etc(&tmp.path().join("nao-existe"), tmp.path());
        assert!(scan.paths.is_empty());
        assert_eq!(scan.unreadable_dirs, 1);
    }

    #[test]
    fn pacote_sem_files_e_arquivo_solto_no_banco_nao_contam() {
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI)]);
        fs::create_dir_all(tmp.path().join("db/sem-files")).unwrap();
        fs::write(tmp.path().join("db/ALPM_DB_VERSION"), "9\n").unwrap();
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 0)
        );
    }

    #[test]
    fn files_ilegivel_conta_uma_e_os_outros_pacotes_seguem() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        let fechado = tmp.path().join("db/krb5-1.22.2-2/files");
        fs::set_permissions(&fechado, fs::Permissions::from_mode(0o000)).unwrap();
        let resultado = acha(&tmp);
        fs::set_permissions(&fechado, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resultado,
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 1)
        );
    }

    #[test]
    fn pasta_do_pacote_sem_permissao_conta_uma_e_os_outros_seguem() {
        // O `stat` do `files` falha por permissão (a pasta do pacote não se atravessa): não é
        // "pacote sem `files`" (esse é normal e não conta), é cobertura perdida.
        use std::os::unix::fs::PermissionsExt;
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        let fechada = tmp.path().join("db/krb5-1.22.2-2");
        fs::set_permissions(&fechada, fs::Permissions::from_mode(0o000)).unwrap();
        let resultado = acha(&tmp);
        fs::set_permissions(&fechada, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resultado,
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 1)
        );
    }

    /// `files` com exatamente `bytes` bytes: um backup real (`usr/lib/grande.conf`) e o resto em
    /// linhas em branco, que o parser ignora.
    fn files_com_tamanho(bytes: u64) -> String {
        let base = "%BACKUP%\nusr/lib/grande.conf\t00\n";
        let falta = usize::try_from(bytes).unwrap() - base.len();
        format!("{base}{}", "\n".repeat(falta))
    }

    #[test]
    fn files_no_teto_exato_e_lido() {
        // Achado B-4: o teto é `FILES_MAX_BYTES` inclusive. Este lado prova que ele LÊ.
        let grande = files_com_tamanho(FILES_MAX_BYTES);
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("grande", &grande)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "usr/lib/grande.conf.pacnew");
        assert_eq!(
            acha(&tmp),
            (
                vec![
                    "/usr/lib/avahi/service-types.db.pacnew".into(),
                    "/usr/lib/grande.conf.pacnew".into()
                ],
                0
            )
        );
    }

    #[test]
    fn files_um_byte_acima_do_teto_conta_uma_e_nao_e_lido() {
        // O mesmo conteúdo com 1 byte a mais: não é lido (o `.pacnew` do backup dele não sai) e
        // conta uma não varrida; o pacote vizinho segue.
        let grande = files_com_tamanho(FILES_MAX_BYTES + 1);
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("grande", &grande)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "usr/lib/grande.conf.pacnew");
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 1)
        );
    }

    #[test]
    fn files_que_e_symlink_conta_uma_e_nao_e_seguido() {
        // O `files` do krb5 é um symlink para um arquivo legível com o conteúdo certo: seguir daria o
        // `.pacsave`; não seguir conta uma não varrida. O avahi, normal, segue.
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI), ("krb5-1.22.2-2", KRB5)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        let files = tmp.path().join("db/krb5-1.22.2-2/files");
        fs::remove_file(&files).unwrap();
        fs::write(tmp.path().join("alvo-files"), KRB5).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("alvo-files"), &files).unwrap();
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 1)
        );
    }

    #[test]
    fn pacote_que_e_symlink_no_banco_conta_uma_e_nao_e_seguido() {
        // Achado B-2 (b): uma entrada do banco que é symlink para uma pasta de pacote legível. Não
        // é seguida, e deixa de ser pulada em silêncio: conta uma não varrida.
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        escreve(&tmp, "var/lib/krb5kdc/kdc.conf.pacsave");
        fs::create_dir_all(tmp.path().join("fora/krb5")).unwrap();
        fs::write(tmp.path().join("fora/krb5/files"), KRB5).unwrap();
        std::os::unix::fs::symlink(
            tmp.path().join("fora/krb5"),
            tmp.path().join("db/krb5-link"),
        )
        .unwrap();
        assert_eq!(
            acha(&tmp),
            (vec!["/usr/lib/avahi/service-types.db.pacnew".into()], 1)
        );
    }

    #[test]
    fn scan_config_junta_etc_e_banco_e_soma_as_nao_varridas() {
        let tmp = cenario(&[("avahi-1:0.9rc5-2", AVAHI)]);
        escreve(&tmp, "usr/lib/avahi/service-types.db.pacnew");
        fs::create_dir_all(tmp.path().join("etc/a")).unwrap();
        fs::write(tmp.path().join("etc/a/b.pacsave"), "x").unwrap();
        let mut scan = scan_config(
            &tmp.path().join("etc"),
            &tmp.path().join("db"),
            &tmp.path().join("root"),
        );
        scan.paths.sort();
        assert_eq!(
            (scan.paths, scan.unreadable_dirs),
            (
                vec![
                    "/etc/a/b.pacsave".into(),
                    "/usr/lib/avahi/service-types.db.pacnew".into()
                ],
                0
            )
        );
        // Raiz de `/etc` e banco ausentes: cada um conta uma pasta não varrida.
        let sem_nada = scan_config(
            &tmp.path().join("sem-etc"),
            &tmp.path().join("sem-db"),
            Path::new("/nao-existe"),
        );
        assert!(sem_nada.paths.is_empty());
        assert_eq!(sem_nada.unreadable_dirs, 2);
    }
}
