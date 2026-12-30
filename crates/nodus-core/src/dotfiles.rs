//! Relatório de dotfiles (ADR 0021): lista curada de caminhos relativos ao `$HOME`, validada contra
//! uma denylist de segredos, e a classificação do que o I/O observou. Núcleo puro: quem toca o
//! disco (só `symlink_metadata` e `read_link`, nunca o conteúdo) é o CLI.

use serde::Serialize;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

/// Lista padrão. `.gtkrc-2.0` e os `rc` do KDE ficam fora de propósito: o desktop os reescreve.
pub const DEFAULT_PATHS: &[&str] = &[
    ".bashrc",
    ".bash_profile",
    ".bash_logout",
    ".profile",
    ".gitconfig",
    ".config/git/config",
    ".zshrc",
    ".vimrc",
    ".tmux.conf",
];

/// Primeiro componente que nunca entra na lista (segredos e credenciais). Fixa, não configurável.
const DENIED_FIRST: &[&str] = &[
    ".ssh", ".gnupg", ".aws", ".docker", ".pki", ".mozilla", ".npmrc",
];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DotfileError {
    #[error("caminho vazio")]
    Empty,
    #[error("o caminho precisa ser relativo ao HOME, não absoluto")]
    Absolute,
    #[error("componente inválido (vazio, `.`, `..` ou caractere de controle)")]
    BadComponent,
    #[error("caminho de segredo ou credencial, que o nodus não lista")]
    Denied,
}

/// Troca caractere de controle por `?` antes de mostrar um alvo de symlink lido do disco (P-29
/// a4): o texto vai para o stderr e não pode injetar sequência de terminal. A comparação com o
/// alvo esperado usa o texto original; só a mensagem de erro é escapada.
fn sem_controle(texto: &str) -> String {
    texto
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Aceita só caminho relativo ao `$HOME`, sem `.`, `..` nem componente vazio, e fora da denylist.
pub fn validate_path(path: &str) -> Result<(), DotfileError> {
    if path.is_empty() {
        return Err(DotfileError::Empty);
    }
    if path.starts_with('/') {
        return Err(DotfileError::Absolute);
    }
    let parts: Vec<&str> = path.split('/').collect();
    // O caminho vai para a tela (relatório, plano): nada de escape de terminal.
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.chars().any(char::is_control))
    {
        return Err(DotfileError::BadComponent);
    }
    if is_denied(&parts) {
        return Err(DotfileError::Denied);
    }
    Ok(())
}

fn is_claude_variant(name: &str) -> bool {
    name.starts_with(".claude")
}

/// Nome que a denylist recusa como `*_history` em qualquer profundidade sob o HOME.
pub fn is_history_file(name: &str) -> bool {
    name.ends_with("_history")
}

/// Caminho relativo ao HOME do segredo conhecido que casa por componente, na ordem: primeiro
/// componente fixo ou `.claude*`, `.config/gh`, ou o componente final `*_history`. Puro: não
/// resolve symlink.
fn denied_relative(parts: &[&str]) -> Option<PathBuf> {
    let first = *parts.first()?;
    let last = parts[parts.len() - 1];
    if DENIED_FIRST.contains(&first) || is_claude_variant(first) {
        let mut rel = PathBuf::new();
        for part in parts {
            rel.push(part);
        }
        return Some(rel);
    }
    if first == ".config" && parts.get(1) == Some(&"gh") {
        return Some(PathBuf::from(".config").join("gh"));
    }
    if is_history_file(last) {
        let mut rel = PathBuf::new();
        for part in parts {
            rel.push(part);
        }
        return Some(rel);
    }
    None
}

/// Compara por componente, não por prefixo de texto: `.sshrc` não é `.ssh`.
fn is_denied(parts: &[&str]) -> bool {
    denied_relative(parts).is_some()
}

/// Nome de uma entrada do primeiro nível do HOME que é variante sem nome fixo da denylist:
/// `.claude*` diferente de `.claude` (que é nome fixo em `denied_dirs`) ou `*_history`. O CLI usa
/// para resolver o destino de symlinks dessas variantes no primeiro nível (P-29 a4); nos níveis
/// seguintes usa `is_history_file` (P-29, `*_history` aninhada).
pub fn is_denied_home_variant(name: &str) -> bool {
    name != ".claude" && (is_claude_variant(name) || is_history_file(name))
}

/// A lista padrão mais os extras (sem repetir, no fim), menos os pulados. Não valida: quem lê o
/// config valida cada item com `validate_path`.
pub fn effective_list(extra: &[String], skip: &[String]) -> Vec<String> {
    let mut list: Vec<String> = DEFAULT_PATHS.iter().map(|p| (*p).to_string()).collect();
    for path in extra {
        if !list.contains(path) {
            list.push(path.clone());
        }
    }
    list.retain(|path| !skip.contains(path));
    list
}

/// O que o I/O viu num caminho, sem seguir symlink e sem abrir o arquivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Missing,
    File { size: u64 },
    Dir,
    Symlink { target: String },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Missing,
    File { size: u64 },
    Dir,
    Symlink { target: String, outside_home: bool },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub path: String,
    #[serde(flatten)]
    pub kind: Kind,
}

/// Transforma a observação em entrada. Para symlink, marca se o alvo sai do `$HOME`, só por texto
/// (nada é lido). `real` é o caminho real do HOME e `homes` são as formas conhecidas dele (o texto
/// cru da variável e o real, quando o HOME é um symlink): o alvo é comparado com `real`, e cada
/// forma conhecida vira `real` durante a normalização, porque o kernel segue o symlink do HOME
/// antes de cada `..` (P-29 a3). `link_dir` é a pasta FÍSICA do link (o CLI resolve symlinks do
/// caminho, como `~/.config` do stow): um alvo relativo parte dela, como no kernel.
///
/// Limite: a comparação é léxica depois de `real` e das formas conhecidas do HOME (`homes`); uma
/// terceira forma numa cadeia de symlinks (além do texto cru e do real) e symlinks arbitrários no
/// caminho, inclusive num alvo absoluto, não são seguidos. `.` e `..` no texto cru do HOME são
/// normalizados lexicalmente; um `..` que atravesse symlink intermediário nesse texto cai no mesmo
/// limite. O efeito é só a nota "(fora do HOME)" errada. `homes` precisa ter ao menos uma forma;
/// `link_dir` precisa vir já física do CLI.
pub fn classify(
    real: &Path,
    homes: &[&Path],
    link_dir: &Path,
    path: &str,
    observed: Observed,
) -> Entry {
    debug_assert!(!homes.is_empty(), "classify sem nenhuma forma do HOME");
    let kind = match observed {
        Observed::Missing => Kind::Missing,
        Observed::File { size } => Kind::File { size },
        Observed::Dir => Kind::Dir,
        Observed::Other => Kind::Other,
        Observed::Symlink { target } => {
            let outside_home = leaves_home(real, homes, link_dir, &target);
            Kind::Symlink {
                target,
                outside_home,
            }
        }
    };
    Entry {
        path: path.to_string(),
        kind,
    }
}

/// Tamanho máximo de um arquivo adotado: dotfile é pequeno; barra bancos, históricos e blobs.
pub const MAX_ADOPT_BYTES: u64 = 1 << 20;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DirError {
    #[error("a pasta-fonte precisa ser um caminho absoluto")]
    Relative,
    #[error(
        "a pasta-fonte tem componente inválido (vazio, `.`, `..`, fora de UTF-8 ou caractere de controle)"
    )]
    BadComponent,
    #[error("a pasta-fonte não pode ser o próprio HOME")]
    IsHome,
    #[error("a pasta-fonte está dentro de um caminho de segredo ou credencial")]
    Denied,
    /// `dir` é a pasta recusada; `segredo` é relativo ao HOME (`.ssh`, `.config/gh`), não absoluto
    /// nem resolvido; o CLI resolve symlink só para exibir o destino.
    #[error(
        "a pasta-fonte {} está dentro do destino de ~/{}, um caminho de segredo ou credencial",
        .dir.display(),
        .segredo.display()
    )]
    DeniedSecret { dir: PathBuf, segredo: PathBuf },
}

/// A parte da validação que não precisa do HOME: absoluta e sem componente estranho. É o que o
/// config confere ao ler `dotfiles_dir`; o resto (HOME, denylist) é do `validate_dir`, no `adopt`.
pub fn check_dir_shape(dir: &Path) -> Result<(), DirError> {
    if !dir.is_absolute() {
        return Err(DirError::Relative);
    }
    let text = dir.to_str().ok_or(DirError::BadComponent)?;
    let trimmed = if text.len() > 1 {
        text.strip_suffix('/').unwrap_or(text)
    } else {
        text
    };
    // `dir` é absoluto, então `trimmed` começa por `/`.
    if trimmed[1..]
        .split('/')
        .any(|p| p.is_empty() || p == "." || p == ".." || p.chars().any(char::is_control))
    {
        return Err(DirError::BadComponent);
    }
    Ok(())
}

/// A pasta-fonte (ADR 0022): absoluta, sem componente estranho, diferente do HOME e, se estiver
/// dentro dele, fora da denylist de segredos. Pura: não toca o disco (o CLI resolve o caminho real).
pub fn validate_dir(home: &Path, dir: &Path) -> Result<(), DirError> {
    check_dir_shape(dir)?;
    if dir == home {
        return Err(DirError::IsHome);
    }
    if let Ok(relative) = dir.strip_prefix(home) {
        let parts: Vec<&str> = relative.iter().filter_map(|c| c.to_str()).collect();
        if let Some(segredo) = denied_relative(&parts) {
            return Err(DirError::DeniedSecret {
                dir: dir.to_path_buf(),
                segredo,
            });
        }
    }
    Ok(())
}

/// Os caminhos de segredo de nome fixo no HOME: os de `DENIED_FIRST` (`.npmrc` é um arquivo), `.claude`
/// e `.config/gh`. O CLI os resolve seguindo symlinks, mesmo com a cauda ainda inexistente
/// (`resolve_secret_dir`), para achar o destino de um que seja symlink (P-29 a4) e recusa a
/// pasta-fonte que os contém, com ou sem symlink (a4b). As variantes sem nome fixo são listadas
/// pelo CLI: no primeiro nível (`.claude*` e `*_history`, exceto `.claude`) com
/// `is_denied_home_variant`, e nos níveis seguintes só `*_history` com `is_history_file` (P-29).
pub fn denied_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = DENIED_FIRST.iter().map(|name| home.join(name)).collect();
    dirs.push(home.join(".claude"));
    dirs.push(home.join(".config").join("gh"));
    dirs
}

/// Recusa uma pasta-fonte **canônica** que cai dentro do destino de uma pasta de segredo que é
/// symlink (`~/.ssh -> /mnt/cofre/ssh`), caso que o `validate_dir` não vê porque compara texto.
/// `resolved` são os destinos já resolvidos pelo CLI. Por componente, não por prefixo de texto:
/// `/mnt/cofre/ssh2` não está dentro de `/mnt/cofre/ssh`. Pura: não toca o disco.
pub fn check_dir_resolved(dir: &Path, resolved: &[PathBuf]) -> Result<(), DirError> {
    if resolved.iter().any(|denied| dir.starts_with(denied)) {
        return Err(DirError::Denied);
    }
    Ok(())
}

/// O lado oposto de `check_dir_resolved`: recusa uma pasta-fonte **canônica** que CONTÉM o destino
/// de uma pasta de segredo que é symlink (`dotfiles_dir = ~/dotfiles` com
/// `~/.ssh -> ~/dotfiles/ssh`), porque o segredo iria para o repositório versionado (P-29 a4b).
/// Por componente, como a outra. Pura: não toca o disco.
pub fn check_dir_contains(dir: &Path, resolved: &[PathBuf]) -> Result<(), DirError> {
    if resolved.iter().any(|denied| denied.starts_with(dir)) {
        return Err(DirError::Denied);
    }
    Ok(())
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AdoptError {
    #[error("caminho inválido: {0}")]
    Path(#[from] DotfileError),
    #[error(transparent)]
    Dir(#[from] DirError),
    #[error("o arquivo não existe")]
    Missing,
    #[error("o caminho já é um symlink; o nodus só adota arquivo comum")]
    Symlink,
    #[error("o caminho não é um arquivo comum (pasta, dispositivo etc.)")]
    NotAFile,
    #[error("o arquivo tem {0} bytes; o limite é 1 MiB")]
    TooBig(u64),
}

/// O que o `adopt` vai fazer, calculado a partir do que o I/O observou. Dado, sem efeito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptPlan {
    pub path: String,
    /// `<home>/<caminho>`: o arquivo real que será trocado por um symlink.
    pub source: PathBuf,
    /// `<pasta-fonte>/<caminho>`: onde a cópia será criada (nunca sobrescreve).
    pub dest: PathBuf,
    pub size: u64,
    /// Só os 9 bits de permissão; setuid, setgid e sticky ficam de fora.
    pub mode: u32,
}

/// Valida tudo o que dá para validar sem tocar o disco. `mode` é o `st_mode` observado.
pub fn plan_adopt(
    home: &Path,
    dir: &Path,
    path: &str,
    observed: &Observed,
    mode: u32,
) -> Result<AdoptPlan, AdoptError> {
    validate_path(path)?;
    validate_dir(home, dir)?;
    let size = match observed {
        Observed::File { size } if *size > MAX_ADOPT_BYTES => {
            return Err(AdoptError::TooBig(*size));
        }
        Observed::File { size } => *size,
        Observed::Missing => return Err(AdoptError::Missing),
        Observed::Symlink { .. } => return Err(AdoptError::Symlink),
        Observed::Dir | Observed::Other => return Err(AdoptError::NotAFile),
    };
    Ok(AdoptPlan {
        path: path.to_string(),
        source: home.join(path),
        dest: dir.join(path),
        size,
        mode: mode & 0o777,
    })
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LinkError {
    #[error("caminho inválido: {0}")]
    Path(#[from] DotfileError),
    #[error(transparent)]
    Dir(#[from] DirError),
    #[error("o arquivo na pasta-fonte não existe")]
    SourceMissing,
    #[error("na pasta-fonte, o caminho não é um arquivo comum (pasta, symlink, dispositivo etc.)")]
    SourceNotAFile,
    #[error("o arquivo na pasta-fonte tem {0} bytes; o limite é 1 MiB")]
    SourceTooBig(u64),
    #[error("já está ligado: o destino é um symlink para a pasta-fonte")]
    AlreadyLinked,
    #[error("o destino já existe no HOME; o nodus nunca sobrescreve (apague ou renomeie à mão)")]
    DestExists,
}

/// O que o `link` vai fazer (ADR 0024): criar o symlink `link` apontando para `target`. Dado, sem
/// efeito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlan {
    pub path: String,
    /// `<home>/<caminho>`: onde o symlink será criado (não pode existir).
    pub link: PathBuf,
    /// `<pasta-fonte>/<caminho>`: o arquivo para o qual o symlink aponta.
    pub target: PathBuf,
    pub size: u64,
}

/// Valida tudo o que dá para validar sem tocar o disco. A fonte precisa ser arquivo comum de até
/// 1 MiB; o destino não pode existir (nem como symlink para outro lugar). Um symlink exatamente
/// para o alvo, comparado por texto como o `adopt` o grava, vira `AlreadyLinked`.
pub fn plan_link(
    home: &Path,
    dir: &Path,
    path: &str,
    source: &Observed,
    dest: &Observed,
) -> Result<LinkPlan, LinkError> {
    validate_path(path)?;
    validate_dir(home, dir)?;
    let target = dir.join(path);
    let size = match source {
        Observed::File { size } if *size > MAX_ADOPT_BYTES => {
            return Err(LinkError::SourceTooBig(*size));
        }
        Observed::File { size } => *size,
        Observed::Missing => return Err(LinkError::SourceMissing),
        Observed::Symlink { .. } | Observed::Dir | Observed::Other => {
            return Err(LinkError::SourceNotAFile);
        }
    };
    match dest {
        Observed::Missing => {}
        Observed::Symlink { target: found } if *found == target.to_string_lossy() => {
            return Err(LinkError::AlreadyLinked);
        }
        _ => return Err(LinkError::DestExists),
    }
    Ok(LinkPlan {
        path: path.to_string(),
        link: home.join(path),
        target,
        size,
    })
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UndoLinkError {
    #[error("caminho inválido: {0}")]
    Path(#[from] DotfileError),
    #[error(transparent)]
    Dir(#[from] DirError),
    #[error("o caminho no HOME não é um symlink; o nodus só remove o que o `link` criou")]
    NotALink,
    #[error("o symlink aponta para {found}, não para {expected}; o nodus só desfaz o que criou")]
    WrongTarget { expected: String, found: String },
}

/// O que o `undo` de uma ligação vai fazer (ADR 0025): remover o symlink `link`, que aponta para
/// `target`. O alvo não é tocado. Dado, sem efeito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoLinkPlan {
    pub path: String,
    /// `<home>/<caminho>`: o symlink que será removido.
    pub link: PathBuf,
    /// `<pasta-fonte>/<caminho>`: para onde o symlink aponta; não é alterado.
    pub target: PathBuf,
}

/// `path` e `dir` vêm do histórico, que não é assinado: são revalidados aqui. O symlink precisa
/// apontar **exatamente** (texto, não `Path`, que ignora a barra final) para `<dir>/<path>`.
pub fn plan_undo_link(
    home: &Path,
    dir: &Path,
    path: &str,
    link: &Observed,
) -> Result<UndoLinkPlan, UndoLinkError> {
    validate_path(path)?;
    validate_dir(home, dir)?;
    let target = dir.join(path);
    let expected = target.to_string_lossy().into_owned();
    match link {
        Observed::Symlink { target: found } if *found == expected => {}
        Observed::Symlink { target: found } => {
            return Err(UndoLinkError::WrongTarget {
                expected: sem_controle(&expected),
                found: sem_controle(found),
            });
        }
        _ => return Err(UndoLinkError::NotALink),
    }
    Ok(UndoLinkPlan {
        path: path.to_string(),
        link: home.join(path),
        target,
    })
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UndoAdoptError {
    #[error("caminho inválido: {0}")]
    Path(#[from] DotfileError),
    #[error(transparent)]
    Dir(#[from] DirError),
    #[error("o caminho no HOME não é mais um symlink; o nodus não toca em arquivo comum")]
    NotALink,
    #[error("o symlink aponta para {found}, não para {expected}; o nodus só desfaz o que criou")]
    WrongTarget { expected: String, found: String },
    #[error("o arquivo na pasta-fonte não existe mais")]
    SourceMissing,
    #[error("na pasta-fonte, o caminho não é um arquivo comum")]
    SourceNotAFile,
    #[error("o arquivo na pasta-fonte tem {0} bytes; o limite é 1 MiB")]
    SourceTooBig(u64),
}

/// O que o `undo` de uma adoção vai fazer (ADR 0023): trocar o symlink `link` por uma cópia de
/// `source`, que fica onde está. Dado, sem efeito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoAdoptPlan {
    pub path: String,
    /// `<home>/<caminho>`: o symlink que será trocado por um arquivo comum.
    pub link: PathBuf,
    /// `<pasta-fonte>/<caminho>`: de onde a cópia sai; não é alterada.
    pub source: PathBuf,
    pub size: u64,
    /// Só os 9 bits de permissão da fonte.
    pub mode: u32,
}

/// `path` e `dir` vêm do histórico, que não é assinado: são revalidados aqui. O symlink precisa
/// apontar exatamente para `<dir>/<path>`, e a fonte ser arquivo comum de até 1 MiB.
pub fn plan_undo_adopt(
    home: &Path,
    dir: &Path,
    path: &str,
    link: &Observed,
    source: &Observed,
    source_mode: u32,
) -> Result<UndoAdoptPlan, UndoAdoptError> {
    validate_path(path)?;
    validate_dir(home, dir)?;
    let source_path = dir.join(path);
    // Comparação de texto, não de `Path` (que ignora a barra final): o alvo tem de ser idêntico ao
    // que o `adopt` gravou.
    let expected = source_path.to_string_lossy().into_owned();
    match link {
        Observed::Symlink { target } if *target == expected => {}
        Observed::Symlink { target } => {
            return Err(UndoAdoptError::WrongTarget {
                expected: sem_controle(&expected),
                found: sem_controle(target),
            });
        }
        _ => return Err(UndoAdoptError::NotALink),
    }
    let size = match source {
        Observed::File { size } if *size > MAX_ADOPT_BYTES => {
            return Err(UndoAdoptError::SourceTooBig(*size));
        }
        Observed::File { size } => *size,
        Observed::Missing => return Err(UndoAdoptError::SourceMissing),
        Observed::Symlink { .. } | Observed::Dir | Observed::Other => {
            return Err(UndoAdoptError::SourceNotAFile);
        }
    };
    Ok(UndoAdoptPlan {
        path: path.to_string(),
        link: home.join(path),
        source: source_path,
        size,
        mode: source_mode & 0o777,
    })
}

/// O alvo, resolvido a partir da pasta física do link (`link_dir`) quando relativo, cai fora do
/// HOME real (`real`)? Normalização componente a componente (`/home/u2` não está em `/home/u`):
/// `..` sobe um nível, `.` some, e cada forma conhecida do HOME (`homes`) vira `real` antes de o
/// próximo componente ser resolvido, como o kernel faz com o symlink do HOME. Alvo absoluto ignora
/// `link_dir`.
fn leaves_home(real: &Path, homes: &[&Path], link_dir: &Path, target: &str) -> bool {
    let real_parts = path_parts(real);
    let aliases: Vec<Vec<OsString>> = homes
        .iter()
        .map(|home| path_parts(home))
        .filter(|parts| parts.as_slice() != real_parts.as_slice())
        .collect();
    let target = Path::new(target);
    let full = if target.is_absolute() {
        target.to_path_buf()
    } else {
        link_dir.join(target)
    };
    let mut stack: Vec<OsString> = Vec::new();
    for component in full.components() {
        match component {
            Component::Normal(name) => {
                stack.push(name.to_os_string());
                resolve_alias(&mut stack, &aliases, &real_parts);
            }
            Component::ParentDir => {
                stack.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    !stack.starts_with(&real_parts)
}

fn path_parts(path: &Path) -> Vec<OsString> {
    let mut stack: Vec<OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => stack.push(name.to_os_string()),
            Component::ParentDir => {
                stack.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    stack
}

fn resolve_alias(stack: &mut Vec<OsString>, aliases: &[Vec<OsString>], real_parts: &[OsString]) {
    if aliases
        .iter()
        .any(|alias| alias.as_slice() == stack.as_slice())
    {
        *stack = real_parts.to_vec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // ---- P-29 a4: pasta de segredo que é symlink (destino resolvido pelo CLI) ----

    #[test]
    fn denied_dirs_lista_as_pastas_de_segredo_do_home_e_o_config_do_gh() {
        let dirs = denied_dirs(Path::new("/home/u"));
        let esperadas: Vec<PathBuf> = [
            "/home/u/.ssh",
            "/home/u/.gnupg",
            "/home/u/.aws",
            "/home/u/.docker",
            "/home/u/.pki",
            "/home/u/.mozilla",
            "/home/u/.npmrc",
            "/home/u/.claude",
            "/home/u/.config/gh",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(dirs, esperadas);
    }

    #[test]
    fn check_dir_resolved_recusa_a_pasta_do_destino_e_o_que_esta_dentro_dela() {
        let resolved = [PathBuf::from("/mnt/cofre/ssh")];
        let casos = [
            ("/mnt/cofre/ssh", Err(DirError::Denied)),
            ("/mnt/cofre/ssh/dot", Err(DirError::Denied)),
            ("/mnt/cofre/ssh/dot/fundo", Err(DirError::Denied)),
            // Por componente, não por texto: `ssh2` e `ssh-velho` não estão dentro de `ssh`.
            ("/mnt/cofre/ssh2", Ok(())),
            ("/mnt/cofre/ssh-velho/dot", Ok(())),
            ("/mnt/cofre", Ok(())),
            ("/mnt/outro/dot", Ok(())),
        ];
        let errados: Vec<String> = casos
            .into_iter()
            .filter_map(|(dir, esperado)| {
                let obtido = check_dir_resolved(Path::new(dir), &resolved);
                (obtido != esperado).then(|| format!("{dir}: {obtido:?}, esperado {esperado:?}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn check_dir_resolved_sem_destino_resolvido_nao_recusa_nada() {
        assert_eq!(check_dir_resolved(Path::new("/mnt/cofre/ssh"), &[]), Ok(()));
    }

    #[test]
    fn check_dir_resolved_vale_para_qualquer_destino_da_lista() {
        let resolved = [PathBuf::from("/a/ssh"), PathBuf::from("/b/gpg")];
        let errados: Vec<String> = [("/a/ssh/x", true), ("/b/gpg/x", true), ("/c/x", false)]
            .into_iter()
            .filter_map(|(dir, recusa)| {
                let obtido = check_dir_resolved(Path::new(dir), &resolved).is_err();
                (obtido != recusa).then(|| format!("{dir}: recusou={obtido}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn check_dir_contains_recusa_a_pasta_que_e_ou_contem_o_destino() {
        let resolved = [PathBuf::from("/mnt/dot/ssh")];
        let casos = [
            ("/mnt/dot/ssh", Err(DirError::Denied)),
            ("/mnt/dot", Err(DirError::Denied)),
            ("/mnt", Err(DirError::Denied)),
            // Por componente: `dot2` e `d` não contêm `dot/ssh`, nem o texto `/mnt/d` o decide.
            ("/mnt/dot2", Ok(())),
            ("/mnt/d", Ok(())),
            // Uma pasta DENTRO do destino não o contém (esse lado é do `check_dir_resolved`).
            ("/mnt/dot/ssh/x", Ok(())),
            ("/mnt/dot/outra", Ok(())),
            ("/outro", Ok(())),
        ];
        let errados: Vec<String> = casos
            .into_iter()
            .filter_map(|(dir, esperado)| {
                let obtido = check_dir_contains(Path::new(dir), &resolved);
                (obtido != esperado).then(|| format!("{dir}: {obtido:?}, esperado {esperado:?}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn check_dir_contains_sem_destino_resolvido_nao_recusa_nada() {
        assert_eq!(check_dir_contains(Path::new("/mnt/dot"), &[]), Ok(()));
    }

    #[test]
    fn check_dir_contains_vale_para_qualquer_destino_da_lista() {
        let resolved = [PathBuf::from("/a/ssh"), PathBuf::from("/b/gpg")];
        let errados: Vec<String> = [("/a", true), ("/b", true), ("/c", false)]
            .into_iter()
            .filter_map(|(dir, recusa)| {
                let obtido = check_dir_contains(Path::new(dir), &resolved).is_err();
                (obtido != recusa).then(|| format!("{dir}: recusou={obtido}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    // ---- validate_path: caminho relativo ao HOME, fora da denylist ----

    #[test]
    fn aceita_dotfiles_comuns() {
        for path in [
            ".bashrc",
            ".gitconfig",
            ".config/git/config",
            ".config/nvim/init.lua",
            ".sshrc",
            ".config/ghostty",
        ] {
            assert_eq!(validate_path(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn recusa_caminho_vazio_absoluto_ou_com_componente_estranho() {
        assert_eq!(validate_path(""), Err(DotfileError::Empty));
        for path in ["/etc/passwd", "/home/x/.bashrc"] {
            assert_eq!(validate_path(path), Err(DotfileError::Absolute), "{path}");
        }
        for path in [
            "../.ssh/config",
            ".config/../.ssh/id_ed25519",
            "./.bashrc",
            ".config//git",
            ".bashrc/",
            "a\0b",
        ] {
            assert_eq!(
                validate_path(path),
                Err(DotfileError::BadComponent),
                "{path}"
            );
        }
    }

    #[test]
    fn recusa_caractere_de_controle_porque_o_caminho_vai_para_a_tela() {
        for path in [
            ".bashrc\n",
            "\u{1b}[31m.bashrc",
            ".config/a\tb",
            ".bash\u{7f}rc",
        ] {
            assert_eq!(
                validate_path(path),
                Err(DotfileError::BadComponent),
                "{path:?}"
            );
        }
    }

    #[test]
    fn recusa_a_denylist_de_segredos() {
        for path in [
            ".ssh",
            ".ssh/config",
            ".ssh/id_ed25519",
            ".gnupg/private-keys-v1.d",
            ".config/gh",
            ".config/gh/hosts.yml",
            ".aws/credentials",
            ".docker/config.json",
            ".pki/nssdb",
            ".mozilla/firefox",
            ".npmrc",
            ".claude.json",
            ".claude/settings.json",
            ".bash_history",
            ".config/fish/fish_history",
            ".irb_history",
        ] {
            assert_eq!(validate_path(path), Err(DotfileError::Denied), "{path}");
        }
    }

    #[test]
    fn variante_do_primeiro_nivel_casa_com_a_denylist() {
        // `.claude` é nome fixo (`denied_dirs`), não variante: o CLI não o resolve duas vezes.
        assert_eq!(validate_path(".claude"), Err(DotfileError::Denied));
        assert!(!is_denied_home_variant(".claude"));
        for (name, esperado) in [
            (".claude.json", true),
            (".claude-extra", true),
            (".bash_history", true),
            (".history_notes", false),
            (".sshrc", false),
            (".bashrc", false),
        ] {
            assert_eq!(is_denied_home_variant(name), esperado, "{name}");
            assert_eq!(
                validate_path(name) == Err(DotfileError::Denied),
                esperado,
                "{name}"
            );
        }
    }

    #[test]
    fn denylist_e_por_componente_nao_por_prefixo_de_texto() {
        // `.sshrc` e `.config/ghostty` não são `.ssh` nem `.config/gh`.
        assert_eq!(validate_path(".sshrc"), Ok(()));
        assert_eq!(validate_path(".config/ghostty/config"), Ok(()));
        assert_eq!(validate_path(".history_notes"), Ok(()));
    }

    #[test]
    fn a_lista_padrao_passa_na_propria_validacao() {
        for path in DEFAULT_PATHS {
            assert_eq!(validate_path(path), Ok(()), "{path}");
        }
    }

    // ---- effective_list: padrão + extras - pulados ----

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    #[test]
    fn sem_ajuste_a_lista_e_a_padrao() {
        let list = effective_list(&[], &[]);
        let default: Vec<String> = DEFAULT_PATHS.iter().map(|p| p.to_string()).collect();
        assert_eq!(list, default);
    }

    #[test]
    fn extra_entra_no_fim_sem_repetir() {
        let list = effective_list(&s(&[".config/starship.toml", ".bashrc"]), &[]);
        assert_eq!(
            list.last().map(String::as_str),
            Some(".config/starship.toml")
        );
        assert_eq!(list.iter().filter(|p| *p == ".bashrc").count(), 1);
    }

    #[test]
    fn skip_tira_da_lista_padrao_e_dos_extras() {
        let list = effective_list(
            &s(&[".config/starship.toml"]),
            &s(&[".zshrc", ".config/starship.toml"]),
        );
        assert!(!list.contains(&".zshrc".to_string()));
        assert!(!list.contains(&".config/starship.toml".to_string()));
        assert!(list.contains(&".bashrc".to_string()));
    }

    // ---- classify: o que foi observado vira uma entrada do relatório ----

    const HOME: &str = "/home/u";

    fn classify_at(path: &str, observed: Observed) -> Entry {
        let home = Path::new(HOME);
        let full = home.join(path);
        let link_dir = full.parent().unwrap_or(home);
        classify(home, &[home], link_dir, path, observed)
    }

    /// P-29 a3: com o HOME por symlink (`/home/u -> /data/u`) o alvo só sai do HOME se sair do texto
    /// cru e do caminho real; a ordem das duas formas não importa. `/home/u2` não está em `/home/u`.
    #[test]
    fn symlink_so_sai_do_home_se_sair_de_todas_as_formas_do_home() {
        let casos = [
            ("/home/u/dotfiles/.bashrc", false),
            ("/data/u/dotfiles/.bashrc", false),
            ("../dotfiles/.bashrc", false),
            ("/home/u2/dotfiles/.bashrc", true),
            ("/data/u2/dotfiles/.bashrc", true),
            ("/etc/profile", true),
        ];
        let ordens = [
            [Path::new("/data/u"), Path::new("/home/u")],
            [Path::new("/home/u"), Path::new("/data/u")],
        ];
        let errados: Vec<String> = ordens
            .iter()
            .flat_map(|homes| casos.iter().map(move |caso| (homes, caso)))
            .filter_map(|(homes, (alvo, fora))| {
                let observed = Observed::Symlink {
                    target: (*alvo).to_string(),
                };
                let link_dir = Path::new("/data/u/.config/git");
                match classify(
                    Path::new("/data/u"),
                    homes,
                    link_dir,
                    ".config/git/config",
                    observed,
                )
                .kind
                {
                    Kind::Symlink { outside_home, .. } if outside_home == *fora => None,
                    outro => Some(format!(
                        "{homes:?} {alvo}: esperava fora={fora}, deu {outro:?}"
                    )),
                }
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    /// P-29 a3: o kernel resolve um alvo RELATIVO a partir da pasta física do link (a do HOME real),
    /// e depois segue os symlinks do caminho, inclusive o do próprio HOME. Por isso o alvo é
    /// resolvido a partir do real e o resultado é comparado com TODAS as formas do HOME. Cada linha:
    /// (HOME real, HOME cru, alvo, sai do HOME?); o que o kernel faz está em cada comentário. A ordem
    /// das formas não importa.
    #[test]
    fn alvo_relativo_e_resolvido_pela_pasta_fisica_do_link_e_comparado_com_todas_as_formas() {
        let casos = [
            // Layout de profundidades diferentes: real `/data/dados/u`, cru `/data/home`.
            // `../home/x` -> `/data/dados/home/x` (fora); pelo texto cru daria `/data/home/x`.
            ("/data/dados/u", "/data/home", "../home/x", true),
            ("/data/dados/u", "/data/home", "dotfiles/../../home/x", true),
            // `../u/x` -> `/data/dados/u/x` (dentro do real; fora pelo texto cru).
            ("/data/dados/u", "/data/home", "../u/x", false),
            ("/data/dados/u", "/data/home", "dotfiles/x", false),
            // Absoluto: como antes, fora só se sair de todas as formas. `/data/home/a/../x`: o
            // kernel segue `/data/home` até o real, volta de `a` e cai dentro dele.
            (
                "/data/dados/u",
                "/data/home",
                "/data/home/dotfiles/x",
                false,
            ),
            ("/data/dados/u", "/data/home", "/data/home/a/../x", false),
            (
                "/data/dados/u",
                "/data/home",
                "/data/dados/u/dotfiles/x",
                false,
            ),
            ("/data/dados/u", "/data/home", "/etc/profile", true),
            // Layout comum: real `/data/u`, cru `/home/u`. `../../home/u/x` -> `/home/u/x`, e o
            // kernel segue o symlink do HOME de volta para `/data/u/x` (dentro).
            ("/data/u", "/home/u", "../../home/u/dotfiles/x", false),
            ("/data/u", "/home/u", "../../home/x", true),
            ("/data/u", "/home/u", "../home/x", true),
            ("/data/u", "/home/u", "../../u/x", true),
        ];
        let errados: Vec<String> = casos
            .iter()
            .flat_map(|caso| [false, true].map(move |invertida| (caso, invertida)))
            .filter_map(|((real, cru, alvo, fora), invertida)| {
                let (real, cru) = (Path::new(real), Path::new(cru));
                let homes = if invertida { [cru, real] } else { [real, cru] };
                let observed = Observed::Symlink {
                    target: (*alvo).to_string(),
                };
                match classify(real, &homes, real, ".bashrc", observed).kind {
                    Kind::Symlink { outside_home, .. } if outside_home == *fora => None,
                    outro => Some(format!(
                        "{homes:?} {alvo}: esperava fora={fora}, deu {outro:?}"
                    )),
                }
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    /// P-29 a3, alvo absoluto: o kernel segue o symlink do HOME cru antes do `..`
    /// (`/data/home/../home/x` com `/data/home -> /data/dados/u` cai em `/data/dados/home/x`,
    /// fora); a normalização léxica dizia "dentro".
    #[test]
    fn alvo_absoluto_com_dois_pontos_depois_do_home_cru_sai_do_home() {
        let observed = Observed::Symlink {
            target: "/data/home/../home/x".into(),
        };
        let real = Path::new("/data/dados/u");
        let homes = [real, Path::new("/data/home")];
        match classify(real, &homes, real, ".bashrc", observed).kind {
            Kind::Symlink { outside_home, .. } => {
                assert!(outside_home, "o kernel cai fora do HOME real");
            }
            outro => panic!("esperava symlink, veio {outro:?}"),
        }
    }

    /// HOME cru com `..` num componente comum (`/data/x/..`): `path_parts` normaliza o `..` do
    /// texto lexicalmente antes de casar o alias, e o alvo absoluto pelo alias cai dentro do real.
    /// (Se `x` fosse symlink, seria o limite de symlink intermediário no texto cru.)
    #[test]
    fn home_cru_com_dois_pontos_e_normalizado_para_o_alias() {
        let real = Path::new("/data/target");
        let cru = Path::new("/data/x/../link");
        let observed = Observed::Symlink {
            target: "/data/link/y".into(),
        };
        match classify(real, &[real, cru], real, ".bashrc", observed).kind {
            Kind::Symlink { outside_home, .. } => {
                assert!(
                    !outside_home,
                    "o alias normalizado leva o alvo para dentro do real"
                );
            }
            outro => panic!("esperava symlink, veio {outro:?}"),
        }
    }

    #[test]
    fn ausente_arquivo_diretorio_e_outro() {
        assert_eq!(
            classify_at(".gitconfig", Observed::Missing).kind,
            Kind::Missing
        );
        assert_eq!(
            classify_at(".bashrc", Observed::File { size: 1670 }).kind,
            Kind::File { size: 1670 }
        );
        assert_eq!(classify_at(".config/git", Observed::Dir).kind, Kind::Dir);
        assert_eq!(classify_at(".profile", Observed::Other).kind, Kind::Other);
        assert_eq!(classify_at(".bashrc", Observed::Missing).path, ".bashrc");
    }

    #[test]
    fn symlink_guarda_o_alvo_e_marca_se_sai_do_home() {
        let link = |path: &str, target: &str| {
            classify_at(
                path,
                Observed::Symlink {
                    target: target.to_string(),
                },
            )
            .kind
        };
        let inside = |target: &str| Kind::Symlink {
            target: target.to_string(),
            outside_home: false,
        };
        let outside = |target: &str| Kind::Symlink {
            target: target.to_string(),
            outside_home: true,
        };

        assert_eq!(
            link(".profile", "/home/u/dotfiles/profile"),
            inside("/home/u/dotfiles/profile")
        );
        assert_eq!(
            link(".profile", "dotfiles/profile"),
            inside("dotfiles/profile")
        );
        assert_eq!(
            link(".config/git/config", "../../dotfiles/git"),
            inside("../../dotfiles/git")
        );
        assert_eq!(link(".profile", "/etc/profile"), outside("/etc/profile"));
        assert_eq!(
            link(".profile", "../other/profile"),
            outside("../other/profile")
        );
        assert_eq!(
            link(".config/git/config", "../../../x"),
            outside("../../../x")
        );
        // `/home/u2` começa com o texto `/home/u`, mas é outro diretório.
        assert_eq!(
            link(".profile", "/home/u2/profile"),
            outside("/home/u2/profile")
        );
        // Passa por dentro e volta para fora.
        assert_eq!(link(".profile", "a/../../x"), outside("a/../../x"));
    }

    // ---- validate_dir: a pasta-fonte (ADR 0022) ----

    #[test]
    fn pasta_fonte_aceita_dentro_ou_fora_do_home() {
        for dir in ["/home/u/dotfiles", "/mnt/hd/dotfiles", "/home/u2/dotfiles"] {
            assert_eq!(
                validate_dir(Path::new(HOME), Path::new(dir)),
                Ok(()),
                "{dir}"
            );
        }
    }

    #[test]
    fn pasta_fonte_recusa_relativa_dot_dotdot_e_controle() {
        for dir in [
            "dotfiles",
            "",
            "/home/u/../u/dotfiles",
            "/home/u/./dotfiles",
            "/home/u/dot\nfiles",
            "/home/u/\u{1b}[31mx",
        ] {
            assert!(
                matches!(
                    validate_dir(Path::new(HOME), Path::new(dir)),
                    Err(DirError::Relative | DirError::BadComponent)
                ),
                "{dir:?}"
            );
        }
    }

    #[test]
    fn validate_dir_nomeia_o_segredo_conhecido() {
        let casos = [
            ("/home/u/.ssh", "~/.ssh"),
            ("/home/u/.ssh/dotfiles", "~/.ssh"),
            ("/home/u/.config/gh/x", "~/.config/gh"),
            ("/home/u/.claude.json/x", "~/.claude.json"),
            ("/home/u/.config/foo_history", "~/.config/foo_history"),
            // `.ssh` vem antes de `*_history` na mesma ordem do `is_denied`.
            ("/home/u/.ssh/foo_history", "~/.ssh"),
        ];
        let mut errados = Vec::new();
        for (dir, segredo) in casos {
            let esperado = format!(
                "a pasta-fonte {dir} está dentro do destino de {segredo}, um caminho de segredo ou credencial"
            );
            match validate_dir(Path::new(HOME), Path::new(dir)) {
                Ok(()) => errados.push(format!("{dir}: aceitou")),
                Err(e) if e.to_string() != esperado => {
                    errados.push(format!("{dir}: {e}"));
                }
                Err(_) => {}
            }
        }
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn pasta_fonte_recusa_a_denylist_e_o_proprio_home() {
        for (dir, segredo) in [
            ("/home/u/.ssh", ".ssh"),
            ("/home/u/.ssh/dotfiles", ".ssh"),
            ("/home/u/.gnupg/x", ".gnupg"),
            ("/home/u/.config/gh/x", ".config/gh"),
            ("/home/u/.aws", ".aws"),
        ] {
            assert_eq!(
                validate_dir(Path::new(HOME), Path::new(dir)),
                Err(DirError::DeniedSecret {
                    dir: PathBuf::from(dir),
                    segredo: PathBuf::from(segredo),
                }),
                "{dir}"
            );
        }
        for dir in ["/home/u", "/home/u/"] {
            assert_eq!(
                validate_dir(Path::new(HOME), Path::new(dir)),
                Err(DirError::IsHome),
                "{dir}"
            );
        }
    }

    // ---- plan_adopt: o plano puro, a partir do que o I/O observou ----

    const DIR: &str = "/home/u/dotfiles";
    const REGULAR: u32 = 0o100_000;

    fn plan_for(path: &str, observed: Observed, mode: u32) -> Result<AdoptPlan, AdoptError> {
        plan_adopt(Path::new(HOME), Path::new(DIR), path, &observed, mode)
    }

    #[test]
    fn plano_de_arquivo_comum_guarda_origem_destino_tamanho_e_permissao() {
        let plan = plan_for(".bashrc", Observed::File { size: 1670 }, REGULAR | 0o644).unwrap();
        assert_eq!(plan.path, ".bashrc");
        assert_eq!(plan.source, Path::new("/home/u/.bashrc"));
        assert_eq!(plan.dest, Path::new("/home/u/dotfiles/.bashrc"));
        assert_eq!(plan.size, 1670);
        assert_eq!(plan.mode, 0o644);
    }

    #[test]
    fn plano_aninhado_espelha_o_caminho_na_pasta_fonte() {
        let plan = plan_for(
            ".config/git/config",
            Observed::File { size: 10 },
            REGULAR | 0o600,
        )
        .unwrap();
        assert_eq!(plan.dest, Path::new("/home/u/dotfiles/.config/git/config"));
        assert_eq!(plan.mode, 0o600);
    }

    #[test]
    fn plano_tira_setuid_setgid_e_sticky_da_permissao() {
        for special in [0o4000, 0o2000, 0o1000, 0o7000] {
            let plan = plan_for(
                ".bashrc",
                Observed::File { size: 1 },
                REGULAR | special | 0o755,
            )
            .unwrap();
            assert_eq!(plan.mode, 0o755, "{special:o}");
        }
    }

    #[test]
    fn plano_aceita_vazio_e_exatamente_o_limite_mas_recusa_um_byte_a_mais() {
        assert!(plan_for(".bashrc", Observed::File { size: 0 }, REGULAR | 0o644).is_ok());
        let limite = MAX_ADOPT_BYTES;
        assert!(plan_for(".bashrc", Observed::File { size: limite }, REGULAR | 0o644).is_ok());
        assert_eq!(
            plan_for(
                ".bashrc",
                Observed::File { size: limite + 1 },
                REGULAR | 0o644
            ),
            Err(AdoptError::TooBig(limite + 1))
        );
    }

    #[test]
    fn plano_recusa_o_que_nao_e_arquivo_comum() {
        assert_eq!(
            plan_for(".bashrc", Observed::Missing, 0),
            Err(AdoptError::Missing)
        );
        assert_eq!(
            plan_for(".bashrc", Observed::Symlink { target: "x".into() }, 0),
            Err(AdoptError::Symlink)
        );
        assert_eq!(
            plan_for(".config/git", Observed::Dir, 0),
            Err(AdoptError::NotAFile)
        );
        assert_eq!(
            plan_for(".bashrc", Observed::Other, 0),
            Err(AdoptError::NotAFile)
        );
    }

    #[test]
    fn plano_recusa_caminho_invalido_antes_de_olhar_o_resto() {
        for (path, erro) in [
            (".ssh/config", DotfileError::Denied),
            ("../.bashrc", DotfileError::BadComponent),
            ("/etc/passwd", DotfileError::Absolute),
            ("", DotfileError::Empty),
        ] {
            assert_eq!(
                plan_for(path, Observed::File { size: 1 }, REGULAR | 0o644),
                Err(AdoptError::Path(erro)),
                "{path:?}"
            );
        }
    }

    #[test]
    fn plano_recusa_pasta_fonte_invalida_e_pasta_igual_ao_home() {
        let observed = Observed::File { size: 1 };
        assert_eq!(
            plan_adopt(
                Path::new(HOME),
                Path::new("/home/u/.ssh/dot"),
                ".bashrc",
                &observed,
                REGULAR | 0o644
            ),
            Err(AdoptError::Dir(DirError::DeniedSecret {
                dir: PathBuf::from("/home/u/.ssh/dot"),
                segredo: PathBuf::from(".ssh"),
            }))
        );
        // Com a pasta-fonte igual ao HOME, o destino seria o próprio arquivo.
        assert_eq!(
            plan_adopt(
                Path::new(HOME),
                Path::new(HOME),
                ".bashrc",
                &observed,
                REGULAR | 0o644
            ),
            Err(AdoptError::Dir(DirError::IsHome))
        );
    }

    // ---- plan_link: ligar um arquivo da pasta-fonte ao HOME (ADR 0024) ----

    fn link_for(path: &str, source: Observed, dest: Observed) -> Result<LinkPlan, LinkError> {
        plan_link(Path::new(HOME), Path::new(DIR), path, &source, &dest)
    }

    #[test]
    fn link_com_fonte_comum_e_destino_ausente_guarda_link_alvo_e_tamanho() {
        let plan = link_for(".bashrc", Observed::File { size: 1670 }, Observed::Missing).unwrap();
        assert_eq!(plan.path, ".bashrc");
        assert_eq!(plan.link, Path::new("/home/u/.bashrc"));
        assert_eq!(plan.target, Path::new("/home/u/dotfiles/.bashrc"));
        assert_eq!(plan.size, 1670);
    }

    #[test]
    fn link_aninhado_espelha_o_caminho_na_pasta_fonte() {
        let plan = link_for(
            ".config/git/config",
            Observed::File { size: 10 },
            Observed::Missing,
        )
        .unwrap();
        assert_eq!(plan.link, Path::new("/home/u/.config/git/config"));
        assert_eq!(
            plan.target,
            Path::new("/home/u/dotfiles/.config/git/config")
        );
    }

    #[test]
    fn link_recusa_destino_que_existe_seja_qual_for_o_tipo() {
        for dest in [
            Observed::File { size: 5 },
            Observed::Dir,
            Observed::Other,
            Observed::Symlink {
                target: "/etc/profile".into(),
            },
            Observed::Symlink {
                target: "/home/u/dotfiles/.zshrc".into(),
            },
        ] {
            let erro = link_for(".bashrc", Observed::File { size: 5 }, dest.clone()).unwrap_err();
            assert_eq!(erro, LinkError::DestExists, "{dest:?}");
        }
    }

    #[test]
    fn link_diz_que_ja_esta_ligado_so_quando_o_alvo_e_exatamente_o_da_fonte() {
        let ligado = Observed::Symlink {
            target: "/home/u/dotfiles/.bashrc".into(),
        };
        assert_eq!(
            link_for(".bashrc", Observed::File { size: 5 }, ligado).unwrap_err(),
            LinkError::AlreadyLinked
        );
        // barra final ou caminho relativo não são o que o nodus grava: contam como outro destino
        for alvo in ["/home/u/dotfiles/.bashrc/", "dotfiles/.bashrc", ".bashrc"] {
            let erro = link_for(
                ".bashrc",
                Observed::File { size: 5 },
                Observed::Symlink {
                    target: alvo.to_string(),
                },
            )
            .unwrap_err();
            assert_eq!(erro, LinkError::DestExists, "{alvo}");
        }
    }

    #[test]
    fn link_recusa_fonte_ausente_ou_que_nao_e_arquivo_comum() {
        let casos = [
            (Observed::Missing, LinkError::SourceMissing),
            (Observed::Dir, LinkError::SourceNotAFile),
            (Observed::Other, LinkError::SourceNotAFile),
            (
                Observed::Symlink {
                    target: "/etc/passwd".into(),
                },
                LinkError::SourceNotAFile,
            ),
        ];
        for (source, esperado) in casos {
            let erro = link_for(".bashrc", source, Observed::Missing).unwrap_err();
            assert_eq!(erro, esperado);
        }
    }

    #[test]
    fn link_aceita_fonte_de_exatamente_1_mib_e_recusa_um_byte_a_mais() {
        assert!(
            link_for(
                ".bashrc",
                Observed::File {
                    size: MAX_ADOPT_BYTES
                },
                Observed::Missing
            )
            .is_ok()
        );
        assert_eq!(
            link_for(
                ".bashrc",
                Observed::File {
                    size: MAX_ADOPT_BYTES + 1
                },
                Observed::Missing
            )
            .unwrap_err(),
            LinkError::SourceTooBig(MAX_ADOPT_BYTES + 1)
        );
    }

    #[test]
    fn link_revalida_o_caminho_e_a_pasta() {
        for path in [".ssh/config", "../x", "/etc/passwd", ""] {
            let erro = link_for(path, Observed::File { size: 5 }, Observed::Missing).unwrap_err();
            assert!(matches!(erro, LinkError::Path(_)), "{path}: {erro:?}");
        }
        for dir in ["/home/u", "/home/u/.ssh/dots", "relativa"] {
            let erro = plan_link(
                Path::new(HOME),
                Path::new(dir),
                ".bashrc",
                &Observed::File { size: 5 },
                &Observed::Missing,
            )
            .unwrap_err();
            assert!(matches!(erro, LinkError::Dir(_)), "{dir}: {erro:?}");
        }
    }

    // ---- plan_undo_link: desfazer a ligação (ADR 0025) ----

    fn undo_link_for(path: &str, link: Observed) -> Result<UndoLinkPlan, UndoLinkError> {
        plan_undo_link(Path::new(HOME), Path::new(DIR), path, &link)
    }

    #[test]
    fn undo_link_com_o_symlink_certo_guarda_link_e_alvo() {
        let plan = undo_link_for(".bashrc", link_ok(".bashrc")).unwrap();
        assert_eq!(plan.path, ".bashrc");
        assert_eq!(plan.link, Path::new("/home/u/.bashrc"));
        assert_eq!(plan.target, Path::new("/home/u/dotfiles/.bashrc"));
    }

    #[test]
    fn undo_link_aninhado_espelha_o_caminho() {
        let plan = undo_link_for(".config/git/config", link_ok(".config/git/config")).unwrap();
        assert_eq!(plan.link, Path::new("/home/u/.config/git/config"));
        assert_eq!(
            plan.target,
            Path::new("/home/u/dotfiles/.config/git/config")
        );
    }

    #[test]
    fn undo_link_recusa_quando_o_home_nao_e_symlink() {
        for link in [
            Observed::Missing,
            Observed::File { size: 5 },
            Observed::Dir,
            Observed::Other,
        ] {
            let erro = undo_link_for(".bashrc", link.clone()).unwrap_err();
            assert_eq!(erro, UndoLinkError::NotALink, "{link:?}");
        }
    }

    #[test]
    fn undo_link_recusa_alvo_que_nao_e_exatamente_o_da_fonte() {
        for alvo in [
            "/etc/profile",
            "/home/u/dotfiles/.zshrc",
            "/home/u/dotfiles/.bashrc/",
            "/home/u/outra/.bashrc",
            "dotfiles/.bashrc",
            ".bashrc",
        ] {
            let erro = undo_link_for(
                ".bashrc",
                Observed::Symlink {
                    target: alvo.to_string(),
                },
            )
            .unwrap_err();
            assert_eq!(
                erro,
                UndoLinkError::WrongTarget {
                    expected: "/home/u/dotfiles/.bashrc".to_string(),
                    found: alvo.to_string(),
                },
                "{alvo}"
            );
        }
    }

    #[test]
    fn undo_link_revalida_o_caminho_e_a_pasta_vindos_do_historico() {
        for path in [".ssh/authorized_keys", "../x", "/etc/passwd", ""] {
            let erro = undo_link_for(
                path,
                Observed::Symlink {
                    target: format!("{DIR}/{path}"),
                },
            )
            .unwrap_err();
            assert!(matches!(erro, UndoLinkError::Path(_)), "{path}: {erro:?}");
        }
        for dir in ["/home/u", "/home/u/.ssh/dots", "relativa"] {
            let erro = plan_undo_link(
                Path::new(HOME),
                Path::new(dir),
                ".bashrc",
                &Observed::Symlink {
                    target: format!("{dir}/.bashrc"),
                },
            )
            .unwrap_err();
            assert!(matches!(erro, UndoLinkError::Dir(_)), "{dir}: {erro:?}");
        }
    }

    // ---- plan_undo_adopt: desfazer a adoção (ADR 0023) ----

    fn undo_for(
        path: &str,
        link: Observed,
        source: Observed,
        mode: u32,
    ) -> Result<UndoAdoptPlan, UndoAdoptError> {
        plan_undo_adopt(Path::new(HOME), Path::new(DIR), path, &link, &source, mode)
    }

    fn link_ok(path: &str) -> Observed {
        Observed::Symlink {
            target: format!("{DIR}/{path}"),
        }
    }

    #[test]
    fn undo_com_symlink_certo_e_fonte_comum_guarda_link_fonte_tamanho_e_permissao() {
        let plan = undo_for(
            ".bashrc",
            link_ok(".bashrc"),
            Observed::File { size: 1670 },
            REGULAR | 0o644,
        )
        .unwrap();
        assert_eq!(plan.path, ".bashrc");
        assert_eq!(plan.link, Path::new("/home/u/.bashrc"));
        assert_eq!(plan.source, Path::new("/home/u/dotfiles/.bashrc"));
        assert_eq!(plan.size, 1670);
        assert_eq!(plan.mode, 0o644);
    }

    #[test]
    fn undo_tira_setuid_setgid_e_sticky_da_permissao() {
        let plan = undo_for(
            ".bashrc",
            link_ok(".bashrc"),
            Observed::File { size: 1 },
            REGULAR | 0o7755,
        )
        .unwrap();
        assert_eq!(plan.mode, 0o755);
    }

    #[test]
    fn undo_recusa_quando_o_home_nao_e_symlink() {
        for link in [
            Observed::Missing,
            Observed::File { size: 5 },
            Observed::Dir,
            Observed::Other,
        ] {
            let erro = undo_for(
                ".bashrc",
                link.clone(),
                Observed::File { size: 5 },
                REGULAR | 0o644,
            )
            .unwrap_err();
            assert_eq!(erro, UndoAdoptError::NotALink, "{link:?}");
        }
    }

    #[test]
    fn undo_recusa_symlink_que_aponta_para_outro_lugar() {
        for alvo in [
            "/etc/profile",
            "/home/u/dotfiles/.zshrc",
            "/home/u/dotfiles/.bashrc/",
            "/home/u/outra/.bashrc",
            ".bashrc",
        ] {
            let erro = undo_for(
                ".bashrc",
                Observed::Symlink {
                    target: alvo.to_string(),
                },
                Observed::File { size: 5 },
                REGULAR | 0o644,
            )
            .unwrap_err();
            assert_eq!(
                erro,
                UndoAdoptError::WrongTarget {
                    expected: "/home/u/dotfiles/.bashrc".to_string(),
                    found: alvo.to_string(),
                },
                "{alvo}"
            );
        }
    }

    #[test]
    fn undo_recusa_fonte_ausente_ou_que_nao_e_arquivo_comum() {
        let casos = [
            (Observed::Missing, UndoAdoptError::SourceMissing),
            (Observed::Dir, UndoAdoptError::SourceNotAFile),
            (Observed::Other, UndoAdoptError::SourceNotAFile),
            (
                Observed::Symlink {
                    target: "/etc/passwd".into(),
                },
                UndoAdoptError::SourceNotAFile,
            ),
        ];
        for (source, esperado) in casos {
            let erro =
                undo_for(".bashrc", link_ok(".bashrc"), source, REGULAR | 0o644).unwrap_err();
            assert_eq!(erro, esperado);
        }
    }

    #[test]
    fn undo_aceita_fonte_de_exatamente_1_mib_e_recusa_um_byte_a_mais() {
        assert!(
            undo_for(
                ".bashrc",
                link_ok(".bashrc"),
                Observed::File {
                    size: MAX_ADOPT_BYTES
                },
                REGULAR | 0o644
            )
            .is_ok()
        );
        assert_eq!(
            undo_for(
                ".bashrc",
                link_ok(".bashrc"),
                Observed::File {
                    size: MAX_ADOPT_BYTES + 1
                },
                REGULAR | 0o644
            )
            .unwrap_err(),
            UndoAdoptError::SourceTooBig(MAX_ADOPT_BYTES + 1)
        );
    }

    #[test]
    fn undo_revalida_o_caminho_e_a_pasta_vindos_do_historico() {
        // Histórico não é assinado (T5): uma linha plantada não pode virar escrita fora da regra.
        for path in [".ssh/authorized_keys", "../x", "/etc/passwd", ""] {
            let erro = undo_for(
                path,
                Observed::Symlink {
                    target: format!("{DIR}/{path}"),
                },
                Observed::File { size: 5 },
                REGULAR | 0o644,
            )
            .unwrap_err();
            assert!(matches!(erro, UndoAdoptError::Path(_)), "{path}: {erro:?}");
        }
        for dir in ["/home/u", "/home/u/.ssh/dots", "relativa"] {
            let erro = plan_undo_adopt(
                Path::new(HOME),
                Path::new(dir),
                ".bashrc",
                &Observed::Symlink {
                    target: format!("{dir}/.bashrc"),
                },
                &Observed::File { size: 5 },
                REGULAR | 0o644,
            )
            .unwrap_err();
            assert!(matches!(erro, UndoAdoptError::Dir(_)), "{dir}: {erro:?}");
        }
    }

    #[test]
    fn json_tem_path_kind_e_os_campos_do_tipo() {
        let json = |entry: Entry| serde_json::to_value(entry).unwrap();
        assert_eq!(
            json(classify_at(".bashrc", Observed::File { size: 7 })),
            serde_json::json!({"path": ".bashrc", "kind": "file", "size": 7})
        );
        assert_eq!(
            json(classify_at(".gitconfig", Observed::Missing)),
            serde_json::json!({"path": ".gitconfig", "kind": "missing"})
        );
        assert_eq!(
            json(classify_at(
                ".profile",
                Observed::Symlink {
                    target: "/etc/profile".into()
                }
            )),
            serde_json::json!({
                "path": ".profile",
                "kind": "symlink",
                "target": "/etc/profile",
                "outside_home": true
            })
        );
    }
}
