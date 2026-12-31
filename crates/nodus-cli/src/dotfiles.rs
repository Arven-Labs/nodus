//! `nodusctl dotfiles`: o I/O fino do relatório (ADR 0021). Para o arquivo, só `symlink_metadata` e
//! `read_link`: nunca abre o conteúdo nem segue o link. `canonicalize` só na pasta do link (o
//! alvo relativo parte da pasta física, P-29 a3), também sem ler conteúdo. A lógica (validação,
//! denylist, classificação) é do core.

use anyhow::{Context, Result, bail};
use nodus_core::dotfiles::{
    Entry, Observed, check_dir_contains, check_dir_resolved, classify, denied_dirs,
    is_denied_home_variant, is_history_file, validate_path,
};
use nodus_core::snapshot::{DotfileEntry, dotfile_state};
use std::collections::{BinaryHeap, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// Troca caractere de controle por `?` antes de pôr um caminho em texto de terminal (P-29):
/// nomes lidos do HOME/disco (variantes da denylist, caminho do link, destino resolvido), o
/// argumento do `dir set` e caminhos derivados de `HOME`/`XDG_*` no fluxo de dotfiles, config e
/// histórico. Implementa `crate::CaminhoSeguro::seguro`; não altera o `Path` usado nas comparações.
pub(crate) fn sem_controle(path: &Path) -> String {
    crate::sem_controle(&path.to_string_lossy())
}

/// O `$HOME`, que precisa ser absoluto: é a raiz de todos os caminhos da lista.
pub fn home_dir(home: Option<&str>) -> Result<PathBuf> {
    match home {
        Some(home) if !home.is_empty() && Path::new(home).is_absolute() => Ok(PathBuf::from(home)),
        _ => bail!("não achei o HOME: defina a variável HOME com um caminho absoluto"),
    }
}

/// O `$HOME` pelo caminho real (`canonicalize`). O `validate_dir` compara texto: a pasta-fonte já
/// vem canônica, então com `HOME=/home/u -> /data/u` o HOME cru nunca casaria com ela e a recusa do
/// próprio HOME e das pastas de segredo não valeria (P-29 a). Usado por `dir set`, `adopt`, `link`,
/// `link --all` e `history undo` de dotfile (que revalida a pasta-fonte vinda do histórico), que
/// também fazem todo o I/O e mostram os caminhos a partir dele (o efeito no disco é o mesmo, o texto
/// mostra `/data/u/...`). O `undo` valida o `dir` do histórico também contra o texto cru do `$HOME`
/// (`Request.raw_home`). Quem tem uma adoção ou ligação antiga numa pasta de segredo, feita com HOME
/// por symlink antes do #615, não desfaz mais pelo nodus: numa ligação, remova o symlink à mão; numa
/// adoção, copie `<dir>/<caminho>` por cima do symlink (a fonte não é tocada).
/// O `snapshot` lê as entradas pelo `home_dir` cru, mas confere a pasta-fonte contra o HOME real
/// (P-29 a4c), com o cru se o HOME não existe. O relatório `dotfiles`
/// observa pelo real e compara os alvos com as duas formas (cru e real), com o cru como fallback se
/// o HOME não resolve.
pub fn canonical_home(home: Option<&str>) -> Result<PathBuf> {
    let home = home_dir(home)?;
    std::fs::canonicalize(&home)
        .with_context(|| format!("resolvendo o HOME {}", sem_controle(&home)))
}

/// Recusa uma pasta-fonte canônica que cai dentro do destino de uma pasta de segredo que é symlink
/// (`~/.ssh -> /mnt/cofre/ssh`, P-29 a4) ou que CONTÉM esse destino (`dotfiles_dir = ~/dotfiles`
/// com `~/.ssh -> ~/dotfiles/ssh`, a4b: o segredo iria para o repositório). `home` é o HOME real.
/// "Dentro" só entra pelo destino que difere do caminho léxico: com a pasta de segredo comum o
/// `validate_dir` recusa pelo texto (e no lote `link --all` isso vira "pulado", não erro). "Contém"
/// vale também pelo caminho léxico, com a pasta de segredo comum ou ausente: um ancestral do HOME
/// ou `~/.config` contém `~/.config/gh`. O destino da pasta de segredo é resolvido seguindo
/// symlinks mesmo com cauda ainda inexistente (`~/.ssh -> ~/dotfiles/ssh` pendurado, ou `.config`
/// symlink para pasta existente com `gh` ainda ausente, P-29): o caminho onde ela cairia já conta
/// para "dentro" e "contém". Um componente existente que não é pasta (como `~/.config` arquivo
/// comum) é "ausente"; qualquer outro erro ao resolvê-la (loop de symlink, permissão, teto de
/// profundidade) falha fechado, dizendo qual pasta, e vale para todo comando que passa por aqui.
/// A recusa diz qual segredo conhecido bateu, pelo nome lógico sob o HOME (`~/.ssh`,
/// `~/.config/gh`) e, quando o destino resolvido difere dele, pelo destino entre parênteses
/// (`~/.ssh (/mnt/cofre/ssh)`); iguais ou sem destino resolvido, mostra só o lógico. Na checagem
/// léxica o destino é resolvido só para a mensagem: um erro de resolução não troca a recusa
/// "contém" pelo erro. `dir`
/// precisa já ser canônico. É para os comandos que ESCREVEM na pasta-fonte ou a escolhem. Além dos
/// nomes fixos de `denied_dirs`, resolve as variantes encontradas no HOME por `denied_paths`:
/// `.claude*` e `*_history` no primeiro nível e `*_history` até `MAX_VARIANT_DEPTH` níveis
/// (`.config/fish/fish_history`), seguindo qualquer pasta que seja symlink até o teto — inclusive
/// para fora do HOME e da pasta-fonte, porque qualquer pasta pode ser ancestral de um `*_history`
/// (`~/.local/share -> /mnt/share` com `fish/fish_history/key` apontando para a fonte); e os
/// symlinks descendentes de qualquer caminho negado (ex.: `~/.ssh/id_rsa -> <pasta-fonte>/chave`),
/// que sob caminho negado descem além de `MAX_VARIANT_DEPTH` (entradas no nível ≥ 7 a partir do
/// HOME; fora de caminho negado o teto continua 6). Cada entrada lida de diretório externo
/// (destino real fora do HOME) consome o orçamento externo `MAX_EXTERNAL_SCAN_ENTRIES`, e cada
/// entrada lida de diretório sob caminho negado em profundidade maior que `MAX_VARIANT_DEPTH`
/// consome o orçamento próprio `MAX_DENIED_SCAN_ENTRIES` (compartilhados entre diretórios,
/// caminhos e níveis); estourar qualquer um falha fechado com o limite e o diretório lógico
/// listado (entradas do próprio HOME não consomem o externo; caminho negado externo consome os
/// dois; com HOME canônico `/`, todas consomem o externo). Symlink sob
/// caminho negado que resolve para dentro do HOME
/// (na raiz, subpasta ou ancestral) não é descido, para não reclassificar symlinks legítimos do
/// HOME; o symlink em si continua em `descendentes`, e o lado "dentro" não se aplica quando o
/// destino é o HOME/ancestral (ver `denied_paths` e `check_secret_dir`). `home` é o HOME real e
/// `raw_home` o `$HOME` como o ambiente o escreveu (pode ser igual): um ancestral do HOME cru que
/// não é ancestral do real (`HOME=/home/u -> /data/u` com `.ssh/link -> /home`, ou o prefixo cru
/// resolvido por symlink em `HomeForms`) também não é descido em `collect_denied` nem aplica o
/// lado "dentro" a descendentes (falso positivo fail-closed, P-29); raízes (`lexical_contains`)
/// e o lado "contém" continuam como antes.
pub fn check_source_dir(home: &Path, raw_home: &Path, dir: &Path) -> Result<()> {
    check_secret_dirs(home, raw_home, dir, true)
}

/// Só o lado "dentro" de `check_source_dir`. O `history undo` usa este: desfazer só remove o symlink
/// ou copia um arquivo já validado para o HOME, sem gravar na pasta-fonte, e o `dir` vem do
/// histórico, onde "mude o `dotfiles_dir`" não ajuda; recusá-lo por "contém" tiraria de quem adotou
/// com o layout stow a única reversão pelo nodus (decisão do dono, 2026-12-13).
pub fn check_source_dir_inside(home: &Path, raw_home: &Path, dir: &Path) -> Result<()> {
    check_secret_dirs(home, raw_home, dir, false)
}

/// A saída que as recusas de "contém" oferecem: vale para `dir set` (o argumento) e para `adopt`,
/// `link` e `link --all` (o `dotfiles_dir` do config).
const CONTAINS_HINT: &str = "Aponte `dotfiles_dir` para uma pasta que não o contenha (quem \
                             espelha o HOME inteiro precisa tirar o segredo da pasta-fonte)";

/// Teto de profundidade de `resolve_secret_dir` (P-29 S4): cada chamada da recursão é um nível
/// (a chamada inicial é o nível 1; cada descida de componente ou salto de symlink consome um);
/// acima dele a resolução falha fechada em vez de crescer a pilha sem limite.
const MAX_RESOLVE_DEPTH: usize = 64;

/// O teto de `MAX_RESOLVE_DEPTH` como erro próprio (P-29, Sessão 173): o `check_not_history`
/// distingue este caso de permissão/laço para falhar fechado — sem resolver os dois caminhos não dá
/// para afirmar que o alvo não cai no histórico. O `Display` mantém o texto que os comandos já
/// mostravam; o `Debug` delega nele para o caminho cru (com possível controle) não vazar por ele.
struct LimiteDeResolucao {
    original: PathBuf,
}

impl std::fmt::Display for LimiteDeResolucao {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "resolvendo {}: limite de {MAX_RESOLVE_DEPTH} níveis (cadeia de symlinks ou caminho profundo demais)",
            sem_controle(&self.original)
        )
    }
}

impl std::fmt::Debug for LimiteDeResolucao {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for LimiteDeResolucao {}

/// Resolve um caminho mesmo quando o destino ainda não existe (P-29): segue symlinks componente a
/// componente, como o kernel faria, e devolve o caminho onde ele cairia. Usado nas pastas de segredo
/// e no alvo/origem de `check_not_history`. `None` quando um componente existente não é pasta
/// (nada pode existir ali, como sob um `~/.config` arquivo comum) ou há `..` depois de pasta
/// ausente. Erro de resolução (permissão, loop de symlink, teto de profundidade) sobe.
fn resolve_secret_dir(path: &Path) -> Result<Option<PathBuf>> {
    resolve_com_teto(path, path, MAX_RESOLVE_DEPTH, false)
}

/// Resolve o caminho do histórico para o `check_not_history` (P-29), aproximando o que o
/// `create_dir_all` de `history::open_for_append` criará: `..` depois de pasta ausente sobe para o
/// pai (a pasta ausente vira pasta criada antes) e uma pasta que é arquivo comum não é "ausente" —
/// devolve o caminho que ficaria sob o arquivo, para o `check_not_history` recusar o arquivo que
/// tem o nome de uma pasta acima do histórico. Em `..` depois de arquivo ou de symlink pendurado a
/// aproximação só pode recusar a mais, nunca escrever. Fora isso, segue as mesmas regras de
/// `resolve_secret_dir`.
fn resolve_history_path(path: &Path) -> Result<Option<PathBuf>> {
    resolve_com_teto(path, path, MAX_RESOLVE_DEPTH, true)
}

/// `original` é o caminho da chamada de fora, que a mensagem do teto mostra; `path` é o passo
/// atual da resolução; `historico` liga o modo de `resolve_history_path`. Só as duas funções
/// acima e a própria recursão chamam esta função, então `restante` começa sempre em
/// `MAX_RESOLVE_DEPTH`.
fn resolve_com_teto(
    original: &Path,
    path: &Path,
    restante: usize,
    historico: bool,
) -> Result<Option<PathBuf>> {
    if restante == 0 {
        return Err(anyhow::Error::new(LimiteDeResolucao {
            original: original.to_path_buf(),
        }));
    }
    match std::fs::canonicalize(path) {
        Ok(real) => return Ok(Some(real)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(e) => return Err(e).with_context(|| format!("resolvendo {}", sem_controle(path))),
    }
    let termina_em_pai = matches!(path.components().next_back(), Some(Component::ParentDir));
    if termina_em_pai && !historico {
        return Ok(None);
    }
    if termina_em_pai {
        // Modo histórico: `pai/..` é o pai do caminho resolvido de `pai` (ausente vira pasta
        // criada; pasta que é arquivo comum não é atravessada).
        let Some(parent) = path.parent() else {
            return Ok(None);
        };
        let Some(parent_real) = resolve_com_teto(original, parent, restante - 1, historico)? else {
            return Ok(None);
        };
        match std::fs::symlink_metadata(&parent_real) {
            Ok(meta) if !meta.is_dir() => return Ok(None),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if historico && e.kind() == std::io::ErrorKind::NotADirectory => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("resolvendo {}", sem_controle(&parent_real)));
            }
        }
        return Ok(Some(
            parent_real
                .parent()
                .unwrap_or(parent_real.as_path())
                .to_path_buf(),
        ));
    }
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    let Some(parent_real) = resolve_com_teto(original, parent, restante - 1, historico)? else {
        return Ok(None);
    };
    match std::fs::symlink_metadata(&parent_real) {
        Ok(meta) if !meta.is_dir() && !historico => return Ok(None),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if historico && e.kind() == std::io::ErrorKind::NotADirectory => {}
        Err(e) => {
            return Err(e).with_context(|| format!("resolvendo {}", sem_controle(&parent_real)));
        }
    }
    let candidate = parent_real.join(name);
    match std::fs::symlink_metadata(&candidate) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = std::fs::read_link(&candidate)
                .with_context(|| format!("lendo o symlink {}", sem_controle(&candidate)))?;
            let target = if target.is_absolute() {
                target
            } else {
                parent_real.join(target)
            };
            resolve_com_teto(original, &target, restante - 1, historico)
        }
        Ok(_) => Ok(Some(candidate)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(Some(candidate))
        }
        Err(e) => Err(e).with_context(|| format!("resolvendo {}", sem_controle(&candidate))),
    }
}

/// Recusa `adopt`/`link` sobre o arquivo de histórico (P-26): adotado, ele viraria um symlink, que
/// o `history` não segue; ligado, a checagem anterior à pergunta o cria no lugar do link. Confere
/// os dois lados resolvidos: o caminho no HOME (`home/<caminho>`, destino do `link` ou arquivo a
/// adotar) e o caminho na pasta-fonte (`dir/<caminho>`, origem do `link` ou destino da cópia do
/// `adopt`), comparados com o histórico resolvido, porque o `home` dos dotfiles é o real e o do
/// histórico vem do texto cru de `HOME` ou `XDG_STATE_HOME`.
///
/// O teto de resolução (`LimiteDeResolucao`) do alvo, da origem na pasta-fonte **ou do histórico**
/// falha fechado aqui: sem resolver esses caminhos não dá para afirmar que não são o mesmo arquivo.
/// Era o limite da Sessão 154 (um
/// caminho >64 níveis que igualava o histórico passava, criava o arquivo do histórico antes da
/// confirmação e depois falhava com `EEXIST`; a Sessão 173 fechou o alvo e o histórico, inclusive o
/// alias/symlink pendurado que só estoura o teto de um lado). Erros de permissão e laço do alvo
/// continuam passando: no `link` quem os recusa são `missing_home_dirs`/`observe`/`plan_link` e no
/// `adopt` `observe`/`plan_adopt` roda antes desta checagem, com o texto de sempre. Do histórico,
/// permissão/laço continuam passando aqui: quem recusa é o `history::check_before`, antes de
/// ligar/adotar (ele cria a pasta e o arquivo vazio do histórico nessa conferência). O teto do
/// histórico é conferido uma vez pelo `link --all` antes de preparar os itens
/// (`check_history_limit`), para o erro não virar "pulado" em todos.
///
/// Cobre hardlink e qualquer mesmo inode que `metadata` devolva para os dois caminhos (bind mount
/// e caixa em FS que ignora maiúsculas não foram medidos). Cobre também o arquivo que tem o nome
/// de uma pasta acima do histórico: um candidato que não é pasta e é ancestral do histórico
/// resolvido é recusado (`history.starts_with(candidato)`), mesmo quando um arquivo ocupa o lugar
/// da pasta no caminho do histórico; um candidato que já é pasta segue para as recusas seguintes
/// (`observe`/`plan_*`). O histórico é resolvido por `resolve_history_path`, que aproxima o
/// `create_dir_all` de `history::open_for_append`: `..` depois de pasta ausente no
/// `XDG_STATE_HOME` sobe para o pai. Um descendente do histórico (ex.: `history.jsonl/x`) não é
/// recusado aqui: `check_before`, `ensure_dirs` e `observe` barram antes de qualquer escrita.
/// Erro ao ler `metadata` devolve `false` (fail-open, mantida a política anterior de
/// permissão/laço do alvo e da origem). Só protege o histórico do ambiente atual.
pub(crate) fn check_not_history(
    home: &Path,
    dir: &Path,
    path: &str,
    history_path: &Path,
) -> Result<()> {
    let resolver = |caminho: &Path| match resolve_secret_dir(caminho) {
        Ok(resolvido) => Ok(resolvido),
        Err(erro) if e_limite_de_resolucao(&erro) => Err(erro),
        Err(_) => Ok(None),
    };
    let resolver_historico = |caminho: &Path| match resolve_history_path(caminho) {
        Ok(resolvido) => Ok(resolvido),
        Err(erro) if e_limite_de_resolucao(&erro) => Err(erro),
        Err(_) => Ok(None),
    };
    let conferir = |candidato: &Option<PathBuf>, history: &Option<PathBuf>| -> Result<()> {
        if let (Some(candidato), Some(history)) = (candidato, history)
            && (candidato == history
                || mesmo_arquivo(candidato, history)
                || (!candidato.is_dir()
                    && history
                        .to_string_lossy()
                        .starts_with(candidato.to_string_lossy().as_ref())))
        {
            bail!("o nodus grava o próprio histórico neste arquivo, então não o adota nem liga");
        }
        Ok(())
    };
    let alvo = resolver(&home.join(path))?;
    let history = resolver_historico(history_path)?;
    conferir(&alvo, &history)?;
    let origem = resolver(&dir.join(path))?;
    conferir(&origem, &history)?;
    Ok(())
}

/// `a` e `b` nomeiam o mesmo arquivo, inclusive por hardlink: `canonicalize` em
/// `resolve_secret_dir` não tem um nome canônico para hardlink, cada nome continua o seu. Erro ao
/// ler metadata (ausente, permissão) não é hardlink; quem chama mantém a política de antes.
fn mesmo_arquivo(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

/// Falha fechado no teto de resolução do histórico (P-29, Sessão 173), para o `link --all` chamar
/// antes de preparar os itens: o `check_not_history` já propaga esse erro, mas no lote ele viraria
/// "pulado" para todos ("Nada a ligar", saída 0). Permissão/laço não são tratados aqui: quem recusa
/// é o `history::check_before`, com o erro dele. O `check_not_history` de cada item resolve o
/// histórico de novo; se ele mudar entre as duas leituras, o item vira "pulado" (sem escrita), não
/// erro do lote.
pub(crate) fn check_history_limit(history_path: &Path) -> Result<()> {
    match resolve_history_path(history_path) {
        Err(erro) if e_limite_de_resolucao(&erro) => Err(erro),
        _ => Ok(()),
    }
}

/// O erro é o teto de `resolve_secret_dir`? Olha a cadeia inteira do `anyhow` (contexto incluso).
fn e_limite_de_resolucao(erro: &anyhow::Error) -> bool {
    erro.chain()
        .any(|causa| causa.downcast_ref::<LimiteDeResolucao>().is_some())
}

/// Teto de profundidade de `denied_paths` (P-29): o nível 1 é o filho direto do HOME; um
/// `*_history` ou um symlink descendente de segredo até esse nível entra na denylist. Pasta no
/// nível do teto não é descida (fora de caminho negado), então entradas no nível seguinte ficam
/// de fora; sob caminho negado a descida continua além do teto, com o orçamento próprio
/// `MAX_DENIED_SCAN_ENTRIES` (Sessão 176).
const MAX_VARIANT_DEPTH: usize = 6;

/// Orçamento padrão de entradas da varredura externa (P-29, Sessão 171): cada entrada lida de um
/// `read_dir` de diretório cujo destino real está fora do HOME canônico consome uma unidade,
/// compartilhada entre todos os destinos externos e níveis. Excedido, a varredura falha fechado
/// com o limite e o diretório lógico listado; as entradas do próprio HOME não entram no
/// orçamento. Valor escolhido para caber num teste que exercita o padrão real (100.000 entradas
/// externas, ~0,3 s para criar no tmpfs da VM em 2026-12-30; o job Rust do CI em 2026-12-30 levou
/// ~40 s no total com os dois testes de 100k) e ainda dar margem a uma árvore externa comum; o
/// HOME medido na VM em 2026-12-30 tinha ~194 mil entradas até o nível 6. Um bind mount de
/// árvore externa sob o HOME tem caminho real sob o HOME e não consome orçamento (limite
/// conhecido, exige privilégio de montagem). Com HOME canônico `/`, toda entrada é externa.
const MAX_EXTERNAL_SCAN_ENTRIES: usize = 100_000;

/// Orçamento padrão de entradas da descida sob caminho negado (P-29, Sessão 176): cada entrada
/// lida de um diretório sob caminho negado em profundidade maior que `MAX_VARIANT_DEPTH` (entradas
/// no nível ≥ 7 a partir do HOME) consome uma unidade, compartilhada entre todos os caminhos
/// negados e níveis. Excedido, a varredura falha fechado com o limite e o diretório lógico
/// listado. Entradas até o nível 6 não entram no orçamento (comportamento anterior preservado);
/// caminho negado que também é externo consome os dois orçamentos. Valor igual ao externo: o HOME
/// real medido na Sessão 174 tinha 3.512 entradas de `.claude` no nível ≥ 7, e 100.000 arquivos
/// vazios no nível 8 custaram +0,065 s e ~4 MB; estourá-lo bloqueia os seis comandos sem knob.
const MAX_DENIED_SCAN_ENTRIES: usize = 100_000;

/// `ELOOP` do Linux (o nodus roda em Arch): symlink em loop é pulado na varredura; outro erro ao
/// resolver o destino de um symlink falha fechado, como na pasta real.
const ELOOP: i32 = 40;

/// As formas do HOME conhecidas: o real (`canonicalize`), o cru (`$HOME` como o ambiente o
/// escreveu; pode ser igual ao real) e os prefixos do cru já resolvidos (`canonicalize`), para
/// reconhecer um ancestral do caminho cru mesmo quando o próprio prefixo passa por symlink
/// (`HOME=/x/alias/u` com `/x/alias -> /x/srv` e `.ssh/link -> /x/alias`).
struct HomeForms<'a> {
    real: &'a Path,
    raw: &'a Path,
    raw_ancestors: Vec<PathBuf>,
}

impl<'a> HomeForms<'a> {
    fn novo(real: &'a Path, raw: &'a Path) -> Self {
        let mut raw_ancestors = Vec::new();
        let mut prefixo = PathBuf::new();
        for componente in raw.components() {
            prefixo.push(componente);
            if let Ok(canonico) = std::fs::canonicalize(&prefixo) {
                raw_ancestors.push(canonico);
            }
        }
        HomeForms {
            real,
            raw,
            raw_ancestors,
        }
    }

    /// O destino canônico `real` está dentro do HOME, é o HOME ou é um ancestral dele em alguma
    /// das formas (real, cru ou prefixo do cru resolvido)? Usado só em `collect_denied` para não
    /// descer em symlink sob caminho negado que reentra no HOME/ancestral; o lado "dentro" de
    /// `check_secret_dir` usa só `e_ancestral_do_home` (não o de dentro), de propósito.
    fn reentra_no_home(&self, real: &Path) -> bool {
        real.starts_with(self.real) || self.e_ancestral_do_home(real)
    }

    /// `real` é o HOME ou um ancestral do caminho dele em alguma das formas (real, texto cru ou
    /// prefixo do cru resolvido por symlink, inclusive um ancestral estrito desse prefixo)?
    fn e_ancestral_do_home(&self, real: &Path) -> bool {
        self.real.starts_with(real)
            || self.raw.starts_with(real)
            || self
                .raw_ancestors
                .iter()
                .any(|ancestral| ancestral.starts_with(real))
    }
}

/// Caminhos extras que `check_secret_dirs` resolve além dos fixos de `denied_dirs`.
struct DeniedPaths {
    /// Variantes sem nome fixo no HOME (`.claude*` e `*_history`): raízes de segredo que também
    /// valem por texto ("contém" léxico).
    variantes: Vec<PathBuf>,
    /// Symlinks descendentes de um caminho negado: só o destino resolvido importa (o texto já
    /// está coberto pela raiz negada).
    descendentes: Vec<PathBuf>,
    /// Orçamento de entradas da varredura externa, corrido entre todos os diretórios e níveis.
    orcamento: Orcamento,
    /// Orçamento de entradas da descida sob caminho negado além de `MAX_VARIANT_DEPTH`, corrido
    /// entre todos os caminhos negados e níveis.
    orcamento_negado: Orcamento,
}

/// Qual texto o orçamento usa ao estourar (P-29): a varredura externa e a descida sob caminho
/// negado têm mensagens distintas.
#[derive(Clone, Copy)]
enum TipoOrcamento {
    Externo,
    CaminhoNegado,
}

/// Orçamento de entradas da varredura (P-29): `restante` chega a zero na última entrada aceita (o
/// limite é inclusive) e a entrada seguinte falha fechado com `limite` e o diretório lógico que
/// estava sendo listado. `limite` guardado para a mensagem e para os testes de borda.
struct Orcamento {
    limite: usize,
    restante: usize,
    tipo: TipoOrcamento,
}

impl Orcamento {
    fn novo(limite: usize, tipo: TipoOrcamento) -> Self {
        Self {
            limite,
            restante: limite,
            tipo,
        }
    }

    /// Consome uma entrada do diretório `dir`; erro quando o orçamento já acabou.
    fn gastar(&mut self, dir: &Path) -> Result<()> {
        if self.restante == 0 {
            match self.tipo {
                TipoOrcamento::Externo => bail!(
                    "a varredura externa da denylist passou do limite de {} entradas (listando {})",
                    self.limite,
                    sem_controle(dir)
                ),
                TipoOrcamento::CaminhoNegado => bail!(
                    "a varredura sob caminho negado da denylist passou do limite de {} entradas (listando {})",
                    self.limite,
                    sem_controle(dir)
                ),
            }
        }
        self.restante -= 1;
        Ok(())
    }
}

/// O diretório real `real` está fora do HOME canônico `home_real`? Com HOME canônico `/`, todo
/// caminho tem o prefixo `/` e `starts_with` diria "dentro" para tudo; aí toda entrada conta no
/// orçamento (inclusive a raiz), senão um `HOME=/` varreria `/` sem teto.
fn diretorio_externo(real: &Path, home_real: &Path) -> bool {
    home_real == Path::new("/") || !real.starts_with(home_real)
}

/// Os nomes fixos de `denied_dirs` e, para os que existem, o destino resolvido (`canonicalize`,
/// erros ignorados aqui porque `check_secret_dirs` resolve cada raiz com erro próprio). Um alias
/// symlinkado de uma pasta negada (ex.: `~/.cfg -> ~/.config`) ou o destino real de uma raiz fixa
/// symlinkada (ex.: `~/.ssh -> ~/.keys`) pode ser alcançado antes do nome fixo correspondente; o
/// destino resolvido deixa reconhecer o caso como a raiz fixa e nomear os descendentes pelo
/// caminho lógico fixo.
struct Fixos {
    logicos: Vec<PathBuf>,
    reais: Vec<(PathBuf, PathBuf)>,
}

fn fixos_de(home: &Path) -> Fixos {
    let logicos = denied_dirs(home);
    let reais = logicos
        .iter()
        .filter_map(|logico| {
            std::fs::canonicalize(logico)
                .ok()
                .map(|real| (real, logico.clone()))
        })
        .collect();
    Fixos { logicos, reais }
}

impl Fixos {
    fn contem(&self, caminho: &Path) -> bool {
        self.logicos.iter().any(|fixo| fixo == caminho)
    }

    /// Prefere o destino real com mais componentes; no empate de profundidade do real (ex.: dois
    /// nomes fixos de um componente, `.aws` e `.claude`, symlink para o mesmo cofre), vence o
    /// menor caminho lógico mapeado, independente da ordem de `denied_dirs`.
    fn logico_de_real(&self, real: &Path) -> Option<PathBuf> {
        let mut melhor: Option<(usize, PathBuf)> = None;
        for (real_fixo, logico) in &self.reais {
            let Ok(rel) = real.strip_prefix(real_fixo) else {
                continue;
            };
            let mapeado = if rel.as_os_str().is_empty() {
                logico.clone()
            } else {
                logico.join(rel)
            };
            let niveis = real_fixo.components().count();
            let vence = match &melhor {
                None => true,
                Some((melhor_niveis, melhor_caminho)) => {
                    niveis > *melhor_niveis
                        || (niveis == *melhor_niveis && mapeado < *melhor_caminho)
                }
            };
            if vence {
                melhor = Some((niveis, mapeado));
            }
        }
        melhor.map(|(_, mapeado)| mapeado)
    }
}

/// Caminhos da denylist além dos fixos de `denied_dirs` cujo destino precisa ser resolvido:
/// - as variantes sem nome fixo encontradas no HOME: no primeiro nível, `.claude*` e `*_history`
///   (`is_denied_home_variant`); nos níveis 2 até `MAX_VARIANT_DEPTH`, só `*_history`
///   (`is_history_file`, o que `is_denied` recusa em qualquer profundidade);
/// - os symlinks **descendentes** de qualquer caminho negado (fixo ou variante), como
///   `~/.ssh/id_rsa -> <pasta-fonte>/chave` (P-29): a denylist léxica cobre a árvore toda, mas só
///   o caminho negado em si era resolvido; um descendente que aponta para a pasta-fonte (ou cujo
///   destino a contém) passa a ser tratado como segredo.
///
/// O caminho lógico basta para resolver o destino, como nos nomes fixos. A varredura desce até
/// `MAX_VARIANT_DEPTH` níveis a partir do HOME (nível 1 = filho direto, então descendentes de
/// `.config/gh` param antes dos de `.ssh`) e, **sob caminho negado**, continua além do teto
/// (entradas no nível ≥ 7; fora de caminho negado o teto continua 6). As entradas lidas nesses
/// níveis sob caminho negado consomem o orçamento próprio (`MAX_DENIED_SCAN_ENTRIES`), além do
/// externo quando o destino é externo. Quando os dois orçamentos se aplicam, o externo é cobrado
/// primeiro; se os dois estouram na mesma entrada, a mensagem externa vence. Toda pasta que é
/// symlink é seguida até o teto (e além, sob caminho negado), para dentro ou para fora do HOME
/// e da pasta-fonte, porque
/// qualquer nome pode ser ancestral de um `*_history` (`~/.local/share -> /mnt/share` com
/// `fish/fish_history`, `~/.config/fish -> /mnt/fish`): a árvore externa seguida só é negada
/// (`denegado`) quando a pasta é uma raiz negada (`~/.ssh -> /mnt/cofre/ssh`, variante
/// `.claude-extra -> ...`) ou está sob caminho negado (descendentes de `~/.ssh`, inclusive em
/// pasta symlinkada para fora); seguir um symlink comum para fora varre o destino só à procura de
/// variantes e raízes fixas, sem coletar seus symlinks como descendentes. HOME ausente ou que não
/// é pasta (o `snapshot` com HOME inexistente) não tem caminhos extras; outro erro ao listar ou
/// resolver qualquer nível, inclusive no destino externo, falha fechado. Cada entrada lida de um
/// diretório cujo destino real está fora do HOME consome o orçamento externo
/// (`MAX_EXTERNAL_SCAN_ENTRIES`, compartilhado entre diretórios e níveis); estourá-lo também
/// falha fechado, dizendo o limite e o diretório lógico listado. Entradas do próprio HOME não
/// consomem o orçamento (com HOME canônico `/`, todas consomem; bind mount externo sob o HOME não
/// é distinguido e não consome). Um symlink quebrado ou em loop é pulado na descida, mas se está sob caminho
/// negado entra em `descendentes` e a resolução em `check_secret_dirs` pode falhar fechado (loop)
/// ou recusar "contém" (quebrado com cauda na pasta-fonte). `visitados`
/// guarda a menor profundidade em que cada pasta real já foi varrida em cada estado (fora ou sob
/// caminho negado): a mesma pasta por um caminho mais raso, ou pelo estado negado depois do não
/// negado, volta a ser varrida. A varredura é em largura por prioridade `(profundidade, caminho
/// lógico)`: todos os candidatos de um nível são gerados antes de o primeiro do nível ser varrido,
/// então para cada `(real, estado)` vence o menor caminho lógico do nível mais raso,
/// independente da ordem do `read_dir` e de `denied_dirs`. Pasta cujo destino resolvido é uma
/// raiz fixa (ou está sob ela) é visitada pelo caminho lógico fixo, então um alias
/// (`~/.cfg -> ~/.config`) coleta os descendentes como `~/.config/gh/...`; raízes fixas com o
/// mesmo destino real desempatam por `Fixos::logico_de_real` (maior profundidade do real, depois
/// menor caminho lógico mapeado). Symlink sob caminho negado que resolve para dentro do HOME (ou
/// para um ancestral dele em qualquer das formas de `HomeForms`: real, cru ou prefixo do cru
/// resolvido) não é descido: o HOME já é varrido do nível 1 em estado normal e marcar seus
/// symlinks legítimos como descendentes de segredo recusaria pasta-fonte válida (falso positivo
/// de reentrada, P-29); o symlink em si continua em `descendentes`, e o lado "dentro" de
/// `check_secret_dir` não o trata como destino de segredo quando ele aponta para o
/// HOME/ancestral. Não descer deixa de coletar os symlinks dessa subárvore do HOME alcançada
/// pelo symlink negado (que passariam a apontar para a pasta-fonte); o symlink em si, o destino
/// dele ("dentro"/"contém") e as raízes e variantes do HOME continuam checados. Ancestral do
/// HOME cru que não é ancestral do real (`HOME=/home/u -> /data/u`, `.ssh/link -> /home`, ou um
/// prefixo do cru que passa por symlink e resolve para o alvo) é reconhecido por `HomeForms`
/// (texto cru ou prefixos canonicalizados), em vez de descer na árvore sob `/home`.
fn denied_paths(home: &Path, raw_home: &Path) -> Result<DeniedPaths> {
    denied_paths_com_orcamentos(
        home,
        raw_home,
        MAX_EXTERNAL_SCAN_ENTRIES,
        MAX_DENIED_SCAN_ENTRIES,
    )
}

/// `denied_paths` com os dois orçamentos explícitos: a produção passa os padrões; os testes de
/// borda passam limites pequenos para não criar dezenas de milhares de entradas.
fn denied_paths_com_orcamentos(
    home: &Path,
    raw_home: &Path,
    limite_externo: usize,
    limite_negado: usize,
) -> Result<DeniedPaths> {
    let mut paths = DeniedPaths {
        variantes: Vec::new(),
        descendentes: Vec::new(),
        orcamento: Orcamento::novo(limite_externo, TipoOrcamento::Externo),
        orcamento_negado: Orcamento::novo(limite_negado, TipoOrcamento::CaminhoNegado),
    };
    let fixos = fixos_de(home);
    let home_real = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let formas = HomeForms::novo(&home_real, raw_home);
    let mut visitados = HashMap::new();
    visitados.insert((home_real.clone(), false), 1usize);
    collect_denied(home, 1, false, &fixos, &formas, &mut visitados, &mut paths)?;
    paths.variantes.sort();
    paths.variantes.dedup();
    paths.descendentes.sort();
    paths.descendentes.dedup();
    Ok(paths)
}

/// Candidato a diretório da varredura, ordenado para o heap de menor prioridade primeiro:
/// `(profundidade, caminho lógico)` crescente; `denegado` e `real` completam a ordem total.
#[derive(PartialEq, Eq)]
struct Pendente {
    profundidade: usize,
    logico: PathBuf,
    denegado: bool,
    real: PathBuf,
}

impl Ord for Pendente {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .profundidade
            .cmp(&self.profundidade)
            .then_with(|| other.logico.cmp(&self.logico))
            .then_with(|| other.denegado.cmp(&self.denegado))
            .then_with(|| other.real.cmp(&self.real))
    }
}

impl PartialOrd for Pendente {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn collect_denied(
    dir: &Path,
    depth: usize,
    sob_denegado: bool,
    fixos: &Fixos,
    home: &HomeForms<'_>,
    visitados: &mut HashMap<(PathBuf, bool), usize>,
    paths: &mut DeniedPaths,
) -> Result<()> {
    let raiz = Pendente {
        profundidade: depth,
        logico: dir.to_path_buf(),
        denegado: sob_denegado,
        real: std::fs::canonicalize(dir).unwrap_or_else(|_| home.real.to_path_buf()),
    };
    let mut pendentes = BinaryHeap::new();
    visitar_entradas(&raiz, fixos, home, paths, &mut pendentes)?;
    while let Some(pendente) = pendentes.pop() {
        let chave = (pendente.real.clone(), pendente.denegado);
        if visitados
            .get(&chave)
            .is_some_and(|&anterior| anterior <= pendente.profundidade)
        {
            continue;
        }
        visitados.insert(chave, pendente.profundidade);
        visitar_entradas(&pendente, fixos, home, paths, &mut pendentes)?;
    }
    Ok(())
}

fn visitar_entradas(
    pendente: &Pendente,
    fixos: &Fixos,
    home: &HomeForms<'_>,
    paths: &mut DeniedPaths,
    pendentes: &mut BinaryHeap<Pendente>,
) -> Result<()> {
    let dir = pendente.logico.as_path();
    let depth = pendente.profundidade;
    let sob_denegado = pendente.denegado;
    let externo = diretorio_externo(&pendente.real, home.real);
    let cobrar_negado = sob_denegado && depth > MAX_VARIANT_DEPTH;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(e) => {
            let contexto = if depth == 1 {
                format!("listando o HOME {}", sem_controle(dir))
            } else {
                format!("listando {}", sem_controle(dir))
            };
            return Err(e).with_context(|| contexto);
        }
    };
    // Ordena por nome para que os erros ao processar cada entrada (`file_type`/`canonicalize`, que
    // nomeiam o caminho) saiam em ordem de nome; erro do iterador do `read_dir` continua na ordem
    // da leitura. Os orçamentos (externo e da descida sob caminho negado) são cobrados enquanto lê
    // cada entrada, antes de guardar no `Vec`, para limitar também a memória de um diretório
    // grande.
    let mut entradas = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("listando {}", sem_controle(dir)))?;
        if externo {
            paths.orcamento.gastar(dir)?;
        }
        if cobrar_negado {
            paths.orcamento_negado.gastar(dir)?;
        }
        entradas.push((entry.file_name(), entry));
    }
    entradas.sort_by(|(a, _), (b, _)| a.cmp(b));
    for (name, entry) in entradas {
        // Os padrões são ASCII: `to_string_lossy` casa nomes fora de UTF-8 e `entry.path()`
        // preserva o caminho original.
        let nome = name.to_string_lossy();
        let caminho = entry.path();
        let variante = if depth == 1 {
            is_denied_home_variant(&nome)
        } else {
            is_history_file(&nome)
        };
        let fixo = fixos.contem(&caminho);
        let variante_raiz = variante && !fixo && !sob_denegado;
        // `file_type` de `DirEntry` não segue symlink: pasta symlinkada é tratada à parte.
        let tipo = entry
            .file_type()
            .with_context(|| format!("lendo {}", sem_controle(&caminho)))?;
        if variante_raiz {
            paths.variantes.push(caminho.clone());
        } else if tipo.is_symlink() && sob_denegado {
            paths.descendentes.push(caminho.clone());
        }
        // Até o teto, qualquer pasta é descida; acima dele, só sob caminho negado (P-29,
        // Sessão 176), e aí as entradas lidas em `depth > MAX_VARIANT_DEPTH` já foram cobradas do
        // orçamento próprio.
        if depth >= MAX_VARIANT_DEPTH && !sob_denegado {
            continue;
        }
        if !tipo.is_dir() && !tipo.is_symlink() {
            continue;
        }
        let real = match std::fs::canonicalize(&caminho) {
            Ok(real) => real,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(e) if tipo.is_symlink() && e.raw_os_error() == Some(ELOOP) => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("resolvendo {}", sem_controle(&caminho)));
            }
        };
        if !real.is_dir() {
            continue;
        }
        if sob_denegado && tipo.is_symlink() && home.reentra_no_home(&real) {
            // Reentrância no HOME (ou num ancestral, nas formas de `HomeForms`: real, cru ou
            // prefixo do cru resolvido): a árvore do HOME já é varrida do nível 1 em estado
            // normal; descer aqui marcaria symlinks legítimos do HOME como descendentes de
            // segredo (falso positivo, P-29).
            continue;
        }
        let proximo = depth + 1;
        let logico_mapeado = fixos.logico_de_real(&real);
        let tele_negado = logico_mapeado.is_some();
        let denegado = fixo || variante_raiz || tele_negado || sob_denegado;
        let proximo_dir = logico_mapeado.unwrap_or(caminho);
        pendentes.push(Pendente {
            profundidade: proximo,
            logico: proximo_dir,
            denegado,
            real,
        });
    }
    Ok(())
}

/// O nome lógico do segredo sob o HOME (`~/.ssh`, `~/.config/gh`) e o destino resolvido entre
/// parênteses só quando difere dele: `~/.ssh (/mnt/cofre/ssh)` ou `~/.ssh`; sem destino resolvido
/// (erro de resolução ou componente que não é pasta), mostra só o lógico. O lógico e o destino saem
/// por `sem_controle` (nomes lidos do disco e HOME).
fn nome_do_segredo(home: &Path, denied: &Path, destino: Option<&Path>) -> String {
    let logico = if let Ok(rel) = denied.strip_prefix(home) {
        format!("~/{}", sem_controle(rel))
    } else {
        sem_controle(denied)
    };
    match destino {
        Some(destino) if destino != denied => format!("{logico} ({})", sem_controle(destino)),
        _ => logico,
    }
}

/// Frase única da recusa "dentro do destino": usada pelo `check_secret_dirs` e pelo
/// `erro_validate_dir`; o teste unitário a prende ao `Display` do `DirError::DeniedSecret`. `dir`
/// e `segredo` saem por `sem_controle` (o chamador já passa `nome_do_segredo` sanitizado; a segunda
/// passada é defesa em profundidade).
fn frase_dentro_do_destino(dir: &Path, segredo: &str) -> String {
    format!(
        "a pasta-fonte {} está dentro do destino de {}, um caminho de segredo ou credencial",
        sem_controle(dir),
        crate::sem_controle(segredo)
    )
}

/// Formata a recusa de `validate_dir` como o `check_secret_dirs`: nome lógico e destino resolvido
/// entre parênteses só quando difere (os mesmos `nome_do_segredo`/`sem_controle`). O destino é
/// resolvido só para a mensagem: erro de resolução cai no lógico, sem trocar a recusa. Outros
/// erros de `validate_dir` passam como vieram.
pub(crate) fn erro_validate_dir(
    home: &Path,
    erro: nodus_core::dotfiles::DirError,
) -> anyhow::Error {
    match erro {
        nodus_core::dotfiles::DirError::DeniedSecret { dir, segredo } => {
            let denied = home.join(&segredo);
            let destino = resolve_secret_dir(&denied).ok().flatten();
            anyhow::Error::msg(frase_dentro_do_destino(
                &dir,
                &nome_do_segredo(home, &denied, destino.as_deref()),
            ))
        }
        outro => anyhow::Error::new(outro),
    }
}

/// Uma entrada da denylist (`denied`) contra o `dir` canônico. `lexical_contains` é `true` para
/// raízes (fixas e variantes), cujo "contém" léxico também importa; para symlinks descendentes
/// (`false`), só o destino resolvido importa — a árvore lógica já está coberta pela raiz negada.
/// Descendente cujo caminho lógico está dentro de `dir` (inclusive `dir == raiz negada`, que
/// `link --all` trata como "pulado") não é checado. Descendente que resolve para o HOME (ou um
/// ancestral dele, em qualquer das formas: real, cru ou prefixo do cru resolvido) não aplica o
/// lado "dentro": senão toda pasta-fonte no HOME seria recusada por causa de um symlink sob
/// segredo que volta para o HOME (falso positivo de reentrada, P-29); o lado "contém" continua
/// valendo. Retorna cedo no skip da raiz comum (`real == denied && dir == denied`), como antes.
fn check_secret_dir(
    home: &Path,
    formas: &HomeForms<'_>,
    dir: &Path,
    denied: &PathBuf,
    also_contains: bool,
    lexical_contains: bool,
) -> Result<()> {
    if !lexical_contains && denied.as_path().starts_with(dir) {
        return Ok(());
    }
    let resolvido = resolve_secret_dir(denied);
    // `dir == denied` é "dentro" (o `validate_dir` recusa, ou o `link --all` pula o item), não
    // "contém": só um ancestral estrito entra aqui.
    if lexical_contains && also_contains && dir != denied.as_path() {
        let destino = match &resolvido {
            Ok(Some(real)) => Some(real.as_path()),
            _ => None,
        };
        // Sem `{e}`: o texto de `Denied` diz "está dentro de", falso para "contém".
        check_dir_contains(dir, std::slice::from_ref(denied)).map_err(|_| {
            anyhow::anyhow!(
                "a pasta-fonte {} contém {}, um caminho de segredo ou credencial. {CONTAINS_HINT}",
                sem_controle(dir),
                nome_do_segredo(home, denied, destino)
            )
        })?;
    }
    let Some(real) = resolvido? else {
        return Ok(());
    };
    if real == *denied && dir == denied.as_path() {
        return Ok(());
    }
    // Só ancestral (sem o ramo "dentro" de `reentra_no_home`): descendente apontando para dentro
    // do HOME continua recusando a pasta-fonte que contém o destino (P-29).
    let home_ou_ancestral = formas.e_ancestral_do_home(&real);
    if lexical_contains || !home_ou_ancestral {
        check_dir_resolved(dir, std::slice::from_ref(&real)).map_err(|_| {
            anyhow::Error::msg(frase_dentro_do_destino(
                dir,
                &nome_do_segredo(home, denied, Some(&real)),
            ))
        })?;
    }
    if also_contains {
        // Sem `{e}`: o texto de `Denied` diz "está dentro de", falso para "contém".
        check_dir_contains(dir, std::slice::from_ref(&real)).map_err(|_| {
            anyhow::anyhow!(
                "a pasta-fonte {} contém {}, um caminho de segredo ou credencial. {CONTAINS_HINT}",
                sem_controle(dir),
                nome_do_segredo(home, denied, Some(&real))
            )
        })?;
    }
    Ok(())
}

fn check_secret_dirs(home: &Path, raw_home: &Path, dir: &Path, also_contains: bool) -> Result<()> {
    let formas = HomeForms::novo(home, raw_home);
    let extras = denied_paths(home, raw_home)?;
    for denied in denied_dirs(home).into_iter().chain(extras.variantes) {
        check_secret_dir(home, &formas, dir, &denied, also_contains, true)?;
    }
    for denied in extras.descendentes {
        check_secret_dir(home, &formas, dir, &denied, also_contains, false)?;
    }
    Ok(())
}

/// O que há em `home/path`, sem abrir o arquivo e sem seguir o symlink. Ausente (inclusive pai
/// ausente) não é erro; qualquer outra falha (permissão no pai, por exemplo) é.
pub fn observe(home: &Path, path: &str) -> Result<Observed> {
    let full = home.join(path);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(erro) if erro.kind() == std::io::ErrorKind::NotFound => return Ok(Observed::Missing),
        Err(erro) => return Err(erro).with_context(|| format!("lendo {}", sem_controle(&full))),
    };
    let kind = meta.file_type();
    if kind.is_symlink() {
        let target = std::fs::read_link(&full)
            .with_context(|| format!("lendo o link {}", sem_controle(&full)))?;
        Ok(Observed::Symlink {
            target: target.to_string_lossy().into_owned(),
        })
    } else if kind.is_file() {
        Ok(Observed::File { size: meta.len() })
    } else if kind.is_dir() {
        Ok(Observed::Dir)
    } else {
        Ok(Observed::Other)
    }
}

/// O estado de cada item da lista para o snapshot v2, na ordem dela. `dir` é a pasta-fonte: só um
/// symlink cujo alvo é, em texto, `<dir>/<caminho>` conta como `linked`. Valida cada caminho de novo
/// (denylist) e, como o relatório, não abre arquivo nem segue symlink.
pub fn dotfile_entries(home: &Path, dir: &Path, list: &[String]) -> Result<Vec<DotfileEntry>> {
    list.iter()
        .map(|path| {
            validate_path(path).with_context(|| format!("dotfile {path:?}"))?;
            Ok(DotfileEntry {
                path: path.clone(),
                state: dotfile_state(dir, path, &observe(home, path)?),
            })
        })
        .collect()
}

/// Uma entrada por item da lista, na ordem dela. Valida cada caminho de novo, mesmo vindo do
/// config (que já valida): o relatório não confia em quem o chamou para barrar segredo.
///
/// `home` é onde se observa; `homes` são as formas do HOME contra as quais o alvo de um symlink é
/// comparado (o texto cru da variável e o caminho real, que diferem com o HOME por symlink).
pub fn report(home: &Path, homes: &[&Path], list: &[String]) -> Result<Vec<Entry>> {
    list.iter()
        .map(|path| {
            validate_path(path).with_context(|| format!("dotfile {path:?}"))?;
            let observed = observe(home, path)?;
            let link_dir = if matches!(observed, Observed::Symlink { .. }) {
                link_dir_real(home, path)
            } else {
                home.to_path_buf()
            };
            Ok(classify(home, homes, &link_dir, path, observed))
        })
        .collect()
}

/// Pasta FÍSICA do link (`~/.config` do stow pode ser symlink): o kernel resolve um alvo relativo a
/// partir dela, não do caminho lógico. Se o `canonicalize` falhar (pasta sumiu, permissão), cai no
/// caminho lógico: o relatório é só leitura e, no pior caso, a nota "(fora do HOME)" fica como no
/// cálculo antigo.
fn link_dir_real(home: &Path, path: &str) -> PathBuf {
    let full = home.join(path);
    let parent = full.parent().unwrap_or(home);
    std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use nodus_core::dotfiles::{Kind, Observed};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn home_forms(home: &Path) -> HomeForms<'_> {
        HomeForms::novo(home, home)
    }

    #[test]
    fn limite_de_resolucao_reconhece_contexto_e_escapa_controle_no_display_e_debug() {
        let erro = anyhow::Error::new(LimiteDeResolucao {
            original: PathBuf::from("/home/u/a\u{1b}[31m"),
        })
        .context("embrulhado");
        assert!(e_limite_de_resolucao(&erro));
        assert!(!e_limite_de_resolucao(&anyhow::anyhow!("outro erro")));
        assert_eq!(
            format!("{erro:#}"),
            "embrulhado: resolvendo /home/u/a?[31m: limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)"
        );
        let debug = format!("{erro:?}");
        assert!(debug.contains("limite de 64 níveis"), "{debug}");
        assert!(!debug.contains('\u{1b}'), "{debug:?}");
        let direto = LimiteDeResolucao {
            original: PathBuf::from("/home/u/a\u{1b}[31m"),
        };
        assert_eq!(
            format!("{direto:?}"),
            "resolvendo /home/u/a?[31m: limite de 64 níveis (cadeia de symlinks ou caminho profundo demais)"
        );
        assert!(!format!("{erro:#?}").contains('\u{1b}'), "{erro:#?}");
    }

    #[test]
    fn resolve_history_path_sobe_dois_pontos_depois_de_pasta_ausente_e_resolve_sob_arquivo() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("state/nodus")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let sob_ausente = home.join("missing/../state/nodus/history.jsonl");
        assert_eq!(
            resolve_history_path(&sob_ausente).unwrap(),
            Some(home.join("state/nodus/history.jsonl"))
        );
        assert_eq!(resolve_secret_dir(&sob_ausente).unwrap(), None);
        fs::write(home.join("arquivo"), b"x\n").unwrap();
        let sob_arquivo = home.join("arquivo/nodus/history.jsonl");
        assert_eq!(
            resolve_history_path(&sob_arquivo).unwrap(),
            Some(sob_arquivo.clone())
        );
        assert_eq!(resolve_secret_dir(&sob_arquivo).unwrap(), None);
        let sob_arquivo_mais_acima = home.join("arquivo/sub/history.jsonl");
        assert_eq!(
            resolve_history_path(&sob_arquivo_mais_acima).unwrap(),
            Some(sob_arquivo_mais_acima.clone())
        );
        assert_eq!(
            resolve_history_path(&home.join("arquivo/..")).unwrap(),
            None
        );
        assert_eq!(
            resolve_history_path(&home.join("arquivo/sub/..")).unwrap(),
            Some(home.join("arquivo"))
        );
    }

    #[test]
    fn frase_da_recusa_do_validate_dir_bate_com_o_display_do_core() {
        let dir = Path::new("/home/u/.ssh/chaves");
        let erro = nodus_core::dotfiles::DirError::DeniedSecret {
            dir: dir.to_path_buf(),
            segredo: PathBuf::from(".ssh"),
        };
        assert_eq!(frase_dentro_do_destino(dir, "~/.ssh"), erro.to_string());
        assert_eq!(
            frase_dentro_do_destino(Path::new("/home/u/a\u{1b}b"), "~/.ssh\u{1b}"),
            "a pasta-fonte /home/u/a?b está dentro do destino de ~/.ssh?, um caminho de segredo ou credencial"
        );
    }

    // --- estados para o snapshot v2 (Fase 2, fatia 6) ---

    fn lista(caminhos: &[&str]) -> Vec<String> {
        caminhos.iter().map(|c| (*c).to_string()).collect()
    }

    #[test]
    fn entries_classifica_ligado_arquivo_ausente_e_outro_na_ordem_da_lista() {
        use nodus_core::snapshot::DotfileState::{File, Linked, Missing, Other};
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("fonte");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(dir.join(".config/git")).unwrap();
        fs::write(dir.join(".bashrc"), "x").unwrap();
        fs::write(dir.join(".config/git/config"), "x").unwrap();
        symlink(dir.join(".bashrc"), home.join(".bashrc")).unwrap();
        fs::write(home.join(".gitconfig"), "oi").unwrap();
        symlink("/etc/hostname", home.join(".zshrc")).unwrap();
        fs::create_dir_all(home.join(".tmux.conf")).unwrap();
        fs::create_dir_all(home.join(".config/git")).unwrap();
        symlink(
            dir.join(".config/git/config"),
            home.join(".config/git/config"),
        )
        .unwrap();
        let entradas = dotfile_entries(
            &home,
            &dir,
            &lista(&[
                ".bashrc",
                ".gitconfig",
                ".vimrc",
                ".zshrc",
                ".tmux.conf",
                ".config/git/config",
            ]),
        )
        .unwrap();
        let visto: Vec<(&str, nodus_core::snapshot::DotfileState)> = entradas
            .iter()
            .map(|e| (e.path.as_str(), e.state))
            .collect();
        assert_eq!(
            visto,
            [
                (".bashrc", Linked),
                (".gitconfig", File),
                (".vimrc", Missing),
                (".zshrc", Other),
                (".tmux.conf", Other),
                (".config/git/config", Linked),
            ]
        );
    }

    #[test]
    fn entries_symlink_quebrado_para_a_fonte_ainda_e_ligado_e_nao_segue_nada() {
        // Só o texto do alvo conta: a fonte pode nem ter o arquivo (ligado por engano) e o link vale.
        use nodus_core::snapshot::DotfileState::Linked;
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("fonte");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        symlink(dir.join(".bashrc"), home.join(".bashrc")).unwrap();
        let entradas = dotfile_entries(&home, &dir, &lista(&[".bashrc"])).unwrap();
        assert_eq!(entradas[0].state, Linked);
    }

    #[test]
    fn entries_recusa_caminho_da_denylist_mesmo_vindo_de_fora_do_config() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("fonte");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        for ruim in [
            ".ssh/id_rsa",
            ".gnupg/x",
            ".config/gh/hosts.yml",
            "../x",
            "/etc/passwd",
        ] {
            let erro = format!(
                "{:#}",
                dotfile_entries(&home, &dir, &lista(&[".bashrc", ruim])).unwrap_err()
            );
            assert!(erro.contains(ruim), "{ruim}: {erro}");
        }
    }

    #[test]
    fn entries_nao_abre_o_arquivo() {
        use nodus_core::snapshot::DotfileState::File;
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let dir = tmp.path().join("fonte");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(home.join(".bashrc"), "segredo").unwrap();
        fs::set_permissions(home.join(".bashrc"), fs::Permissions::from_mode(0o000)).unwrap();
        let entradas = dotfile_entries(&home, &dir, &lista(&[".bashrc"])).unwrap();
        assert_eq!(entradas[0].state, File);
    }

    #[test]
    fn home_precisa_ser_absoluto_e_o_erro_diz_a_variavel() {
        assert_eq!(
            home_dir(Some("/home/u")).unwrap(),
            std::path::PathBuf::from("/home/u")
        );
        for home in [None, Some(""), Some("relativo")] {
            let erro = home_dir(home).unwrap_err().to_string();
            assert!(erro.contains("HOME"), "{home:?}: {erro}");
        }
    }

    #[test]
    fn observa_ausente_arquivo_e_pasta() {
        let tmp = TmpDir::novo();
        fs::write(tmp.path().join(".bashrc"), "alias x=y\n").unwrap();
        fs::create_dir_all(tmp.path().join(".config/git")).unwrap();

        assert_eq!(
            observe(tmp.path(), ".gitconfig").unwrap(),
            Observed::Missing
        );
        assert_eq!(
            observe(tmp.path(), ".bashrc").unwrap(),
            Observed::File { size: 10 }
        );
        assert_eq!(observe(tmp.path(), ".config/git").unwrap(), Observed::Dir);
        // O pai nem existe: continua "ausente", não é erro.
        assert_eq!(
            observe(tmp.path(), ".config/nvim/init.lua").unwrap(),
            Observed::Missing
        );
    }

    #[test]
    fn symlink_mostra_o_alvo_sem_seguir_e_vale_mesmo_quebrado() {
        let tmp = TmpDir::novo();
        symlink("dotfiles/profile", tmp.path().join(".profile")).unwrap();
        // Alvo que não existe: o link continua sendo um symlink.
        assert_eq!(
            observe(tmp.path(), ".profile").unwrap(),
            Observed::Symlink {
                target: "dotfiles/profile".into()
            }
        );
        // Link para uma pasta: não entra nela, só mostra o alvo.
        fs::create_dir_all(tmp.path().join("segredos")).unwrap();
        symlink("segredos", tmp.path().join(".vimrc")).unwrap();
        assert_eq!(
            observe(tmp.path(), ".vimrc").unwrap(),
            Observed::Symlink {
                target: "segredos".into()
            }
        );
    }

    #[test]
    fn nao_abre_o_arquivo_so_olha_os_metadados() {
        // Sem permissão de leitura, o tamanho ainda sai: prova que o conteúdo não é aberto.
        let tmp = TmpDir::novo();
        let path = tmp.path().join(".bashrc");
        fs::write(&path, "segredo").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            observe(tmp.path(), ".bashrc").unwrap(),
            Observed::File { size: 7 }
        );
    }

    #[test]
    fn report_mantem_a_ordem_da_lista_e_classifica() {
        let tmp = TmpDir::novo();
        fs::write(tmp.path().join(".bashrc"), "x").unwrap();
        symlink("/etc/profile", tmp.path().join(".profile")).unwrap();
        let lista: Vec<String> = [".profile", ".gitconfig", ".bashrc"]
            .iter()
            .map(|p| p.to_string())
            .collect();

        let entradas = report(tmp.path(), &[tmp.path()], &lista).unwrap();

        let caminhos: Vec<&str> = entradas.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(caminhos, [".profile", ".gitconfig", ".bashrc"]);
        assert_eq!(
            entradas[0].kind,
            Kind::Symlink {
                target: "/etc/profile".into(),
                outside_home: true
            }
        );
        assert_eq!(entradas[1].kind, Kind::Missing);
        assert_eq!(entradas[2].kind, Kind::File { size: 1 });
    }

    #[test]
    fn sem_controle_troca_caractere_de_controle_por_interrogacao() {
        for (entrada, esperado) in [
            ("/x/a\u{1b}[31mb", "/x/a?[31mb"),
            ("/x/a\u{9b}b", "/x/a?b"),
            ("/x/a\u{7f}b", "/x/a?b"),
            ("/x/a\nb", "/x/a?b"),
            ("/x/a\tb", "/x/a?b"),
            ("/x/a\u{0}b", "/x/a?b"),
            ("/x/normal", "/x/normal"),
        ] {
            assert_eq!(sem_controle(Path::new(entrada)), esperado, "{entrada:?}");
        }
    }

    #[test]
    fn sem_controle_preserva_utf8_invalido_como_replacement() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"/x/\xff"));
        assert_eq!(sem_controle(path), "/x/\u{fffd}");
    }

    #[test]
    fn denied_paths_encontra_history_aninhada_ate_o_teto_exato() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let mut no_teto = home.clone();
        for _ in 0..5 {
            no_teto.push("d");
        }
        fs::create_dir_all(&no_teto).unwrap();
        fs::write(no_teto.join("no_teto_history"), "x").unwrap();
        let mut alem_do_teto = home.join("alem");
        for _ in 0..5 {
            alem_do_teto.push("d");
        }
        fs::create_dir_all(&alem_do_teto).unwrap();
        fs::write(alem_do_teto.join("alem_history"), "x").unwrap();
        let aninhado_claude = home.join(".config/fish/.claude.json");
        fs::create_dir_all(aninhado_claude.parent().unwrap()).unwrap();
        fs::write(&aninhado_claude, "{}").unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(
            paths.variantes,
            vec![home.join("d/d/d/d/d/no_teto_history")]
        );
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_encontra_history_atras_de_symlink_para_fora_do_home_e_da_fonte() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fora = tmp.path().join("fora");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fora).unwrap();
        fs::write(fora.join("fora_history"), "x").unwrap();
        symlink(&fora, home.join(".atalho")).unwrap();
        symlink(&home, home.join(".loop")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".atalho/fora_history")]);
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_sem_history_atras_de_symlink_para_fora_nao_coleta_nada() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fora = tmp.path().join("fora");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(fora.join("sub")).unwrap();
        fs::write(fora.join("sub/comum"), "x").unwrap();
        symlink(&fora, home.join(".atalho")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert!(paths.variantes.is_empty());
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_pula_symlink_em_loop_e_quebrado_com_nome_comum() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        symlink("b", home.join("a")).unwrap();
        symlink("a", home.join("b")).unwrap();
        symlink("nao-existe", home.join("quebrado")).unwrap();
        symlink("a", home.join("normal_history")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join("normal_history")]);
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_segue_pasta_symlinkada_para_dentro_do_home() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let alvo = home.join("a/b/c/d/e/f/real");
        fs::create_dir_all(&alvo).unwrap();
        fs::write(alvo.join("x_history"), "x").unwrap();
        symlink(&alvo, home.join(".config")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".config/x_history")]);
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn collect_denied_revisita_pasta_ja_vista_em_nivel_mais_fundo() {
        // A ordem do `read_dir` do HOME não pode decidir: se o mesmo destino real foi varrido
        // antes por um caminho fundo (aqui semeado como nível 6), o caminho raso pelo symlink ainda
        // precisa ser varrido.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(fonte.join("config")).unwrap();
        fs::write(fonte.join("config/x_history"), "x").unwrap();
        symlink(fonte.join("config"), home.join(".config")).unwrap();
        let home_real = std::fs::canonicalize(&home).unwrap();
        let destino_real = std::fs::canonicalize(fonte.join("config")).unwrap();
        let fixos = fixos_de(&home);
        let mut visitados = HashMap::new();
        visitados.insert((home_real.clone(), false), 1);
        visitados.insert((destino_real, false), 6);
        let mut paths = DeniedPaths {
            variantes: Vec::new(),
            descendentes: Vec::new(),
            orcamento: Orcamento::novo(MAX_EXTERNAL_SCAN_ENTRIES, TipoOrcamento::Externo),
            orcamento_negado: Orcamento::novo(
                MAX_DENIED_SCAN_ENTRIES,
                TipoOrcamento::CaminhoNegado,
            ),
        };
        collect_denied(
            &home,
            1,
            false,
            &fixos,
            &home_forms(&home_real),
            &mut visitados,
            &mut paths,
        )
        .unwrap();
        assert_eq!(paths.variantes, vec![home.join(".config/x_history")]);
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn collect_denied_mapeia_alias_de_raiz_fixa_para_o_caminho_logico_fixo() {
        // `~/.cfg -> ~/.config`: um alias não-negado visitado antes precisa reconhecer
        // `~/.cfg/gh` como a raiz fixa `~/.config/gh` e coletar `~/.config/gh/hosts.yml`.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        fs::create_dir_all(home.join(".config/gh")).unwrap();
        symlink(fonte.join("y"), home.join(".config/gh/hosts.yml")).unwrap();
        symlink(home.join(".config"), home.join(".cfg")).unwrap();
        let home_real = std::fs::canonicalize(&home).unwrap();
        let fixos = fixos_de(&home);
        let mut visitados = HashMap::new();
        visitados.insert((home_real.clone(), false), 1);
        let mut paths = DeniedPaths {
            variantes: Vec::new(),
            descendentes: Vec::new(),
            orcamento: Orcamento::novo(MAX_EXTERNAL_SCAN_ENTRIES, TipoOrcamento::Externo),
            orcamento_negado: Orcamento::novo(
                MAX_DENIED_SCAN_ENTRIES,
                TipoOrcamento::CaminhoNegado,
            ),
        };
        collect_denied(
            &home.join(".cfg"),
            1,
            false,
            &fixos,
            &home_forms(&home_real),
            &mut visitados,
            &mut paths,
        )
        .unwrap();
        assert!(paths.variantes.is_empty());
        assert_eq!(paths.descendentes, vec![home.join(".config/gh/hosts.yml")]);
    }

    #[test]
    fn collect_denied_revisita_pasta_variante_depois_de_nao_negra_no_mesmo_nivel() {
        // Um alias não-negado (`~/.cfg -> ~/.claude-extra`) visitado antes no mesmo nível não pode
        // esconder a raiz variante (`~/.claude-extra`) e seus descendentes.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        let extra = home.join(".claude-extra");
        fs::create_dir_all(&extra).unwrap();
        symlink(fonte.join("x"), extra.join("key")).unwrap();
        symlink(&extra, home.join(".cfg")).unwrap();
        let home_real = std::fs::canonicalize(&home).unwrap();
        let extra_real = std::fs::canonicalize(&extra).unwrap();
        let fixos = fixos_de(&home);
        let mut visitados = HashMap::new();
        visitados.insert((home_real.clone(), false), 1);
        // Simula a visita não-negada anterior de `~/.cfg`, no nível 2.
        visitados.insert((extra_real, false), 2);
        let mut paths = DeniedPaths {
            variantes: Vec::new(),
            descendentes: Vec::new(),
            orcamento: Orcamento::novo(MAX_EXTERNAL_SCAN_ENTRIES, TipoOrcamento::Externo),
            orcamento_negado: Orcamento::novo(
                MAX_DENIED_SCAN_ENTRIES,
                TipoOrcamento::CaminhoNegado,
            ),
        };
        collect_denied(
            &home,
            1,
            false,
            &fixos,
            &home_forms(&home_real),
            &mut visitados,
            &mut paths,
        )
        .unwrap();
        assert_eq!(paths.variantes, vec![home.join(".claude-extra")]);
        assert_eq!(paths.descendentes, vec![home.join(".claude-extra/key")]);
    }

    #[test]
    fn collect_denied_escolhe_o_alias_de_nome_menor_no_mesmo_nivel() {
        // Dois aliases para o mesmo destino real no mesmo nível: a varredura escolhe o menor
        // caminho lógico (`.a`), independente da ordem em que o `read_dir` devolve as entradas.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let segredo = tmp.path().join("segredo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&segredo).unwrap();
        fs::write(segredo.join("x_history"), "x").unwrap();
        symlink(&segredo, home.join(".z")).unwrap();
        symlink(&segredo, home.join(".a")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".a/x_history")]);
    }

    #[test]
    fn collect_denied_escolhe_o_alias_menor_em_subpasta_de_raiz_negada() {
        // Aliases dentro de uma raiz negada (`~/.ssh/.a` e `~/.ssh/.z` para o mesmo destino):
        // estado `denegado = true` e o mesmo critério de menor caminho lógico.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let x = tmp.path().join("x");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        fs::create_dir_all(&x).unwrap();
        symlink(fonte.join("y"), x.join("leak")).unwrap();
        symlink(&x, home.join(".ssh/.z")).unwrap();
        symlink(&x, home.join(".ssh/.a")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert!(
            paths.descendentes.contains(&home.join(".ssh/.a/leak"))
                && !paths.descendentes.contains(&home.join(".ssh/.z/leak")),
            "{:?}",
            paths.descendentes
        );
    }

    #[test]
    fn collect_denied_prefere_o_caminho_mais_raso_ao_mesmo_destino() {
        // `~/.z -> X` (profundidade 2, HOME = 1) e `~/.a/b -> X` (profundidade 3): a profundidade
        // vem antes do caminho lógico (como em `visitados`), então o destino é varrido uma vez,
        // pelo alias mais raso.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let segredo = tmp.path().join("segredo");
        fs::create_dir_all(home.join(".a")).unwrap();
        fs::create_dir_all(&segredo).unwrap();
        fs::write(segredo.join("x_history"), "x").unwrap();
        symlink(&segredo, home.join(".z")).unwrap();
        symlink(&segredo, home.join(".a/b")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".z/x_history")]);
    }

    #[test]
    fn collect_denied_prefere_o_menor_caminho_logico_com_alias_remapado() {
        // `~/.a -> ~/.ssh` é remapeado para a raiz fixa `~/.ssh`; no mesmo nível do destino, o
        // candidato `~/.aws/out2` ordena antes de `~/.ssh/out` e precisa ser o visitado; na base
        // anterior o alias `.a` fazia a varredura descer por `~/.ssh/out` antes de `~/.aws/out2`.
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let x = tmp.path().join("x");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::create_dir_all(home.join(".aws")).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        fs::create_dir_all(&x).unwrap();
        symlink(fonte.join("y"), x.join("leak")).unwrap();
        symlink(&x, home.join(".ssh/out")).unwrap();
        symlink(&x, home.join(".aws/out2")).unwrap();
        symlink(home.join(".ssh"), home.join(".a")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert!(
            paths.descendentes.contains(&home.join(".aws/out2/leak"))
                && !paths.descendentes.contains(&home.join(".ssh/out/leak")),
            "{:?}",
            paths.descendentes
        );
    }

    #[test]
    fn denied_paths_segue_pasta_symlinkada_para_dentro_da_fonte() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(fonte.join("config")).unwrap();
        fs::write(fonte.join("config/x_history"), "x").unwrap();
        symlink(fonte.join("config"), home.join(".config")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".config/x_history")]);
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_nao_reentra_no_home_por_symlink_negado() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let fonte = base.join("dotfiles");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::create_dir_all(home.join(".config")).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        fs::write(fonte.join("foo"), "x").unwrap();
        fs::write(fonte.join(".bashrc"), "x").unwrap();
        symlink(fonte.join("foo"), home.join(".config/foo")).unwrap();
        symlink(fonte.join(".bashrc"), home.join(".bashrc")).unwrap();
        symlink(&home, home.join(".ssh/para_home")).unwrap();
        symlink(home.join(".config"), home.join(".ssh/para_config")).unwrap();
        symlink(&base, home.join(".ssh/para_ancestral")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert!(paths.variantes.is_empty());
        assert_eq!(
            paths.descendentes,
            vec![
                home.join(".ssh/para_ancestral"),
                home.join(".ssh/para_config"),
                home.join(".ssh/para_home"),
            ]
        );
    }

    #[test]
    fn denied_paths_nao_desce_em_ancestral_do_home_cru() {
        // `HOME` cru = `<base>/cru/u -> <base>/dados/u`: `<base>/cru` é ancestral do HOME cru e
        // não do real. O symlink `.ssh/para_cru -> <base>/cru` não pode fazer a varredura descer
        // em `<base>/cru` e coletar symlinks irmãos (`outro/link`) como descendentes de segredo.
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let cru = base.join("cru");
        let home_real = base.join("dados/u");
        let home_cru = cru.join("u");
        let ssh = home_real.join(".ssh");
        let outro = cru.join("outro");
        let alvo = base.join("alvo");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(&outro).unwrap();
        fs::create_dir_all(&alvo).unwrap();
        symlink(&home_real, &home_cru).unwrap();
        symlink(&cru, ssh.join("para_cru")).unwrap();
        symlink(&alvo, outro.join("link")).unwrap();
        let paths = denied_paths(&home_real, &home_cru).unwrap();
        assert_eq!(paths.descendentes, vec![ssh.join("para_cru")]);
        assert!(paths.variantes.is_empty());
    }

    #[test]
    fn check_source_dir_aceita_dir_sob_ancestral_do_home_cru() {
        // Pasta-fonte sob `<base>/cru` (pai do HOME cru) está dentro do destino de
        // `.ssh/para_cru -> <base>/cru`, mas o lado "dentro" não vale para HOME/ancestral em
        // nenhuma das formas conhecidas de `HomeForms`.
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let cru = base.join("cru");
        let home_real = base.join("dados/u");
        let home_cru = cru.join("u");
        let dir = cru.join("dotfiles");
        let ssh = home_real.join(".ssh");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&ssh).unwrap();
        symlink(&home_real, &home_cru).unwrap();
        symlink(&cru, ssh.join("para_cru")).unwrap();
        assert!(check_source_dir(&home_real, &home_cru, &dir).is_ok());
        assert!(check_source_dir_inside(&home_real, &home_cru, &dir).is_ok());
    }

    #[test]
    fn check_source_dir_aceita_dir_sob_ancestral_symlinkado_do_home_cru() {
        // HOME cru = `<base>/alias/u`, `alias -> <base>/srv/sub`, `sub/u -> <base>/dados/u`: os
        // prefixos resolvidos do caminho cru incluem `<base>/srv/sub` (igual ao alvo de
        // `para_alias`) e `<base>/srv` (ancestral estrito dele, alvo de `para_srv`), que não estão
        // no texto cru nem são ancestrais do HOME real. Nem a descida nem o lado "dentro" valem
        // para eles.
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let srv = base.join("srv");
        let sub = srv.join("sub");
        let alias = base.join("alias");
        let home_real = base.join("dados/u");
        let ssh = home_real.join(".ssh");
        let dir = srv.join("dotfiles");
        let outro = srv.join("outro");
        let alvo = base.join("alvo");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(&outro).unwrap();
        fs::create_dir_all(&alvo).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&sub).unwrap();
        symlink(&sub, &alias).unwrap();
        symlink(&home_real, sub.join("u")).unwrap();
        symlink(&alias, ssh.join("para_alias")).unwrap();
        symlink(&srv, ssh.join("para_srv")).unwrap();
        symlink(&alvo, outro.join("link")).unwrap();
        let home_cru = alias.join("u");
        assert_eq!(std::fs::canonicalize(&home_cru).unwrap(), home_real);
        let paths = denied_paths(&home_real, &home_cru).unwrap();
        assert_eq!(
            paths.descendentes,
            vec![ssh.join("para_alias"), ssh.join("para_srv")]
        );
        assert!(paths.variantes.is_empty());
        assert!(check_source_dir(&home_real, &home_cru, &dir).is_ok());
        assert!(check_source_dir_inside(&home_real, &home_cru, &dir).is_ok());
    }

    #[test]
    fn check_source_dir_aceita_dir_no_home_com_descendente_que_aponta_para_o_home() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let dir = home.join("dotfiles");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(home.join(".ssh")).unwrap();
        symlink(&home, home.join(".ssh/atalho")).unwrap();
        assert!(check_source_dir(&home, &home, &dir).is_ok());
        assert!(check_source_dir_inside(&home, &home, &dir).is_ok());
    }

    #[test]
    fn check_source_dir_aceita_dir_no_home_com_variante_que_aponta_para_o_home() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let dir = home.join("dotfiles");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(home.join(".claude-extra")).unwrap();
        symlink(&home, home.join(".claude-extra/atalho")).unwrap();
        assert!(check_source_dir(&home, &home, &dir).is_ok());
        assert!(check_source_dir_inside(&home, &home, &dir).is_ok());
    }

    #[test]
    fn check_source_dir_recusa_pasta_dentro_de_descendente_que_aponta_para_dentro_do_home() {
        let errados: Vec<String> = [".ssh", ".claude-extra"]
            .iter()
            .filter_map(|raiz| {
                let tmp = TmpDir::novo();
                let base = std::fs::canonicalize(tmp.path()).unwrap();
                let home = base.join("home");
                let dir = home.join("segredos/sub");
                fs::create_dir_all(&dir).unwrap();
                fs::create_dir_all(home.join(raiz)).unwrap();
                symlink(home.join("segredos"), home.join(raiz).join("atalho")).unwrap();
                let erro = check_source_dir(&home, &home, &dir)
                    .map(|()| "aceitou".to_string())
                    .unwrap_or_else(|e| format!("{e:#}"));
                let esperado = format!("está dentro do destino de ~/{raiz}/atalho (");
                (!erro.contains(&esperado)).then(|| format!("{raiz}: {erro}"))
            })
            .collect();
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn check_source_dir_recusa_raiz_negra_que_aponta_para_o_home() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let dir = home.join("dotfiles");
        fs::create_dir_all(&dir).unwrap();
        symlink(&home, home.join(".ssh")).unwrap();
        let erro = format!("{:#}", check_source_dir(&home, &home, &dir).unwrap_err());
        assert!(erro.contains("está dentro do destino de ~/.ssh"), "{erro}");
    }

    #[test]
    fn denied_paths_inclui_symlinks_descendentes_de_fixos_e_variantes() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&fonte).unwrap();
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/regular"), "x").unwrap();
        symlink(fonte.join("x"), home.join(".ssh/id_rsa")).unwrap();
        fs::create_dir_all(home.join(".config/gh")).unwrap();
        symlink(fonte.join("y"), home.join(".config/gh/hosts.yml")).unwrap();
        fs::create_dir_all(home.join(".claude-extra")).unwrap();
        symlink(fonte.join("z"), home.join(".claude-extra/key")).unwrap();
        fs::create_dir_all(home.join(".config/foo_history")).unwrap();
        symlink(fonte.join("w"), home.join(".config/foo_history/key")).unwrap();
        // Fora da denylist: symlink comum e prefixo de texto de nome fixo não entram.
        symlink(fonte.join("q"), home.join(".config/outro")).unwrap();
        symlink(fonte.join("q"), home.join(".sshrc")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(
            paths.variantes,
            vec![home.join(".claude-extra"), home.join(".config/foo_history"),]
        );
        assert_eq!(
            paths.descendentes,
            vec![
                home.join(".claude-extra/key"),
                home.join(".config/foo_history/key"),
                home.join(".config/gh/hosts.yml"),
                home.join(".ssh/id_rsa"),
            ]
        );
    }

    #[test]
    fn denied_paths_segue_raiz_negra_symlinkada_para_fora_e_coleta_descendentes() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let cofre = tmp.path().join("cofre");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        // Raiz fixa (`~/.ssh`) e variante (`~/.claude-extra`) symlinkadas para fora do HOME e da
        // pasta-fonte, com descendentes (diretos, em subpasta e em pasta symlinkada) apontando
        // para a fonte.
        let ssh = cofre.join("ssh");
        fs::create_dir_all(ssh.join("sub")).unwrap();
        symlink(&ssh, home.join(".ssh")).unwrap();
        symlink(fonte.join("x"), ssh.join("id_rsa")).unwrap();
        symlink(fonte.join("y"), ssh.join("sub/outro")).unwrap();
        let claude = cofre.join("claude");
        fs::create_dir_all(&claude).unwrap();
        symlink(&claude, home.join(".claude-extra")).unwrap();
        symlink(fonte.join("z"), claude.join("key")).unwrap();
        // Symlink comum para fora é seguido à procura de variantes, mas não vira caminho negado.
        let comum = cofre.join("comum");
        fs::create_dir_all(&comum).unwrap();
        symlink(fonte.join("w"), comum.join("solto")).unwrap();
        symlink(&comum, home.join(".atalho")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".claude-extra")]);
        assert_eq!(
            paths.descendentes,
            vec![
                home.join(".claude-extra/key"),
                home.join(".ssh/id_rsa"),
                home.join(".ssh/sub/outro"),
            ]
        );
    }

    #[test]
    fn denied_paths_segue_symlink_de_pasta_dentro_de_raiz_negra_para_fora() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let cofre = tmp.path().join("cofre");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        let ssh = cofre.join("ssh");
        let comum = cofre.join("comum");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(&comum).unwrap();
        symlink(&ssh, home.join(".ssh")).unwrap();
        symlink(&comum, ssh.join("atalho")).unwrap();
        symlink(fonte.join("x"), comum.join("solto")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        // Uma pasta symlinkada sob caminho negado também é seguida para fora do HOME e da fonte.
        assert_eq!(
            paths.descendentes,
            vec![home.join(".ssh/atalho"), home.join(".ssh/atalho/solto")]
        );
    }

    #[test]
    fn denied_paths_segue_ancestral_symlinkado_de_raiz_fixa_para_fora() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let cofre = tmp.path().join("cofre");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        let config = cofre.join("config");
        fs::create_dir_all(config.join("gh")).unwrap();
        symlink(&config, home.join(".config")).unwrap();
        symlink(fonte.join("x"), config.join("gh/hosts.yml")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.descendentes, vec![home.join(".config/gh/hosts.yml")]);
    }

    #[test]
    fn denied_paths_segue_ancestral_symlinkado_de_variante_history_para_fora() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let cofre = tmp.path().join("cofre");
        fs::create_dir_all(home.join(".local")).unwrap();
        fs::create_dir_all(home.join(".config")).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        // `~/.local/share -> /mnt/share` com `fish/fish_history/key -> <fonte>/x`.
        let share = cofre.join("share");
        let history = share.join("fish/fish_history");
        fs::create_dir_all(&history).unwrap();
        symlink(fonte.join("x"), history.join("key")).unwrap();
        symlink(&share, home.join(".local/share")).unwrap();
        // `~/.config/fish -> /mnt/fish` com `fish_history/key -> <fonte>/y`.
        let fish = cofre.join("fish");
        let history = fish.join("fish_history");
        fs::create_dir_all(&history).unwrap();
        symlink(fonte.join("y"), history.join("key")).unwrap();
        symlink(&fish, home.join(".config/fish")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(
            paths.variantes,
            vec![
                home.join(".config/fish/fish_history"),
                home.join(".local/share/fish/fish_history"),
            ]
        );
        assert_eq!(
            paths.descendentes,
            vec![
                home.join(".config/fish/fish_history/key"),
                home.join(".local/share/fish/fish_history/key"),
            ]
        );
    }

    #[test]
    fn denied_paths_encontra_history_no_teto_atras_de_ancestral_symlinkado() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        let cofre = tmp.path().join("cofre");
        fs::create_dir_all(home.join(".local")).unwrap();
        fs::create_dir_all(&fonte).unwrap();
        let share = cofre.join("share");
        fs::create_dir_all(share.join("d/d/d")).unwrap();
        fs::write(share.join("d/d/d/no_teto_history"), "x").unwrap();
        fs::create_dir_all(share.join("d/d/d/d")).unwrap();
        fs::write(share.join("d/d/d/d/alem_history"), "x").unwrap();
        symlink(&share, home.join(".local/share")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(
            paths.variantes,
            vec![home.join(".local/share/d/d/d/no_teto_history")]
        );
        assert!(paths.descendentes.is_empty());
    }

    #[test]
    fn denied_paths_encontra_symlink_descendente_ate_o_teto_e_alem_sob_caminho_negado() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&fonte).unwrap();
        let no_teto = home.join(".ssh/d/d/d/d");
        fs::create_dir_all(&no_teto).unwrap();
        symlink(fonte.join("x"), no_teto.join("no_teto")).unwrap();
        let alem = no_teto.join("d");
        fs::create_dir_all(&alem).unwrap();
        symlink(fonte.join("x"), alem.join("alem")).unwrap();
        // `.config/gh` gasta dois níveis, então o teto cai três `d` abaixo de `gh`.
        let gh_no_teto = home.join(".config/gh/d/d/d");
        fs::create_dir_all(&gh_no_teto).unwrap();
        symlink(fonte.join("x"), gh_no_teto.join("no_teto")).unwrap();
        let gh_alem = gh_no_teto.join("d");
        fs::create_dir_all(&gh_alem).unwrap();
        symlink(fonte.join("x"), gh_alem.join("alem")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert!(paths.variantes.is_empty());
        assert_eq!(
            paths.descendentes,
            vec![
                home.join(".config/gh/d/d/d/d/alem"),
                home.join(".config/gh/d/d/d/no_teto"),
                home.join(".ssh/d/d/d/d/d/alem"),
                home.join(".ssh/d/d/d/d/no_teto"),
            ]
        );
    }

    #[test]
    fn denied_paths_encontra_symlink_descendente_alem_do_teto_em_variante() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let fonte = tmp.path().join("dotfiles");
        fs::create_dir_all(&fonte).unwrap();
        let alem = home.join(".claude-extra/d/d/d/d/d");
        fs::create_dir_all(&alem).unwrap();
        symlink(fonte.join("x"), alem.join("alem")).unwrap();
        let paths = denied_paths(&home, &home).unwrap();
        assert_eq!(paths.variantes, vec![home.join(".claude-extra")]);
        assert_eq!(
            paths.descendentes,
            vec![home.join(".claude-extra/d/d/d/d/d/alem")]
        );
    }

    #[test]
    fn check_source_dir_com_dir_igual_a_raiz_negra_ignora_descendentes() {
        // `dir == raiz negada` (fixa ou variante) é o caso comum que o `link --all` trata como
        // "pulado": o descendente em loop não troca a recusa pelo erro de resolução.
        for (raiz, filho) in [
            (".ssh", "config"),
            (".config/gh", "hosts.yml"),
            (".claude-extra", "key"),
        ] {
            let tmp = TmpDir::novo();
            let base = std::fs::canonicalize(tmp.path()).unwrap();
            let home = base.join("home");
            let dir = home.join(raiz);
            std::fs::create_dir_all(&dir).unwrap();
            symlink(filho, dir.join(filho)).unwrap();
            assert!(check_source_dir(&home, &home, &dir).is_ok(), "{raiz}");
        }
    }

    #[test]
    fn logico_de_real_desempata_por_menor_caminho_na_mesma_profundidade() {
        // Duas raízes fixas do mesmo nível apontando para o mesmo destino real: vence o menor
        // caminho lógico, tanto quando ele vem antes de `denied_dirs` (`.aws` antes de `.claude`)
        // quanto quando vem depois (`.claude` depois de `.ssh`).
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let casos = [(".aws", ".claude", ".aws"), (".ssh", ".claude", ".claude")];
        let mut errados = Vec::new();
        for (i, (primeiro, segundo, esperado)) in casos.into_iter().enumerate() {
            let home = base.join(format!("home-{i}"));
            let cofre = base.join(format!("cofre-{i}"));
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&cofre).unwrap();
            symlink(&cofre, home.join(primeiro)).unwrap();
            symlink(&cofre, home.join(segundo)).unwrap();
            let fixos = fixos_de(&home);
            let obtido = fixos.logico_de_real(&cofre.join("hosts.yml"));
            let esperado = Some(home.join(esperado).join("hosts.yml"));
            if obtido != esperado {
                errados.push(format!(
                    "{primeiro}/{segundo}: {obtido:?}, esperado {esperado:?}"
                ));
            }
        }
        assert!(errados.is_empty(), "{errados:#?}");
    }

    #[test]
    fn logico_de_real_prefere_a_raiz_fixa_mais_especifica() {
        // `~/.claude -> ~/.config`: o descendente de `.config/gh` é nomeado pela raiz mais
        // específica, `.config/gh`, e não por `~/.claude/gh`.
        let tmp = TmpDir::novo();
        let home = std::fs::canonicalize(tmp.path()).unwrap().join("home");
        std::fs::create_dir_all(home.join(".config/gh")).unwrap();
        symlink(home.join(".config"), home.join(".claude")).unwrap();
        let fixos = fixos_de(&home);
        let real_gh = fixos
            .reais
            .iter()
            .find(|(_, logico)| *logico == home.join(".config/gh"))
            .map(|(real, _)| real.clone())
            .unwrap();
        assert_eq!(
            fixos.logico_de_real(&real_gh.join("hosts.yml")),
            Some(home.join(".config/gh/hosts.yml"))
        );
    }

    #[test]
    fn nome_do_segredo_mostra_logico_e_destino_so_quando_diferem() {
        let home = Path::new("/data/u");
        assert_eq!(
            nome_do_segredo(home, &home.join(".ssh"), Some(&home.join(".ssh"))),
            "~/.ssh"
        );
        assert_eq!(
            nome_do_segredo(home, &home.join(".config/gh"), None),
            "~/.config/gh"
        );
        assert_eq!(
            nome_do_segredo(home, &home.join(".ssh"), Some(Path::new("/mnt/cofre/ssh"))),
            "~/.ssh (/mnt/cofre/ssh)"
        );
        assert_eq!(
            nome_do_segredo(home, Path::new("/outro/.ssh"), None),
            "/outro/.ssh"
        );
    }

    #[test]
    fn check_source_dir_escapa_controle_no_destino_resolvido() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        let ssh = base.join("cofre\u{1b}[31m/ssh");
        let dentro = ssh.join("dot");
        fs::create_dir_all(&dentro).unwrap();
        symlink(&ssh, home.join(".ssh")).unwrap();
        let erro = format!("{:#}", check_source_dir(&home, &home, &dentro).unwrap_err());
        assert!(
            erro.contains("está dentro do destino de ~/.ssh (")
                && erro.contains("cofre?[31m")
                && !erro.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{erro:?}"
        );
    }

    #[test]
    fn check_source_dir_nao_mostra_o_home_real_no_nome_lexico_contido() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home\u{1b}[31m");
        fs::create_dir_all(&home).unwrap();
        let erro = format!("{:#}", check_source_dir(&home, &home, &base).unwrap_err());
        assert!(
            erro.contains("contém ~/.ssh, um caminho de segredo ou credencial")
                && !erro.contains(&sem_controle(&home))
                && !erro.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{erro:?}"
        );
    }

    #[test]
    fn check_source_dir_escapa_controle_no_nome_logico_de_variante() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let fonte = base.join("dotfiles");
        let destino = fonte.join("segredo");
        fs::create_dir_all(&destino).unwrap();
        fs::create_dir_all(&home).unwrap();
        symlink(&destino, home.join(".claude\u{1b}[31m")).unwrap();
        let erro = format!("{:#}", check_source_dir(&home, &home, &fonte).unwrap_err());
        assert!(
            erro.contains("contém ~/.claude?[31m (")
                && erro.contains("segredo")
                && !erro.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{erro:?}"
        );
    }

    #[test]
    fn report_recusa_caminho_da_denylist_mesmo_vindo_de_fora_do_config() {
        // Defesa em profundidade: o config já valida, mas o relatório não confia nisso.
        let tmp = TmpDir::novo();
        fs::create_dir_all(tmp.path().join(".ssh")).unwrap();
        let erro = report(tmp.path(), &[tmp.path()], &[".ssh/id_ed25519".to_string()]).unwrap_err();
        assert!(format!("{erro:#}").contains(".ssh/id_ed25519"), "{erro:#}");
    }

    /// P-29, Sessão 171: a varredura externa tem orçamento de entradas. O destino externo é
    /// alcançado por um symlink de pasta no HOME (`.share -> <externo>`). Usa o `denied_paths`
    /// real (sem parâmetro de limite) para provar o valor padrão: exatamente 100_000 entradas
    /// externas passam; a 100_001ª recusa com o limite e o diretório lógico.
    #[test]
    fn denied_paths_recusa_acima_do_limite_de_entradas_externas() {
        let tmp = TmpDir::novo();
        let home = tmp.path().join("home");
        let externo = tmp.path().join("externo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&externo).unwrap();
        symlink(&externo, home.join(".share")).unwrap();
        for i in 0..100_000 {
            fs::File::create(externo.join(format!("f{i:06}"))).unwrap();
        }
        let no_limite = denied_paths(&home, &home);
        assert!(
            no_limite.is_ok(),
            "exatamente 100000 entradas externas deviam ser aceitas: {:?}",
            no_limite.err().map(|e| format!("{e:#}"))
        );
        fs::File::create(externo.join("f100000")).unwrap();
        let acima = denied_paths(&home, &home);
        let texto = match acima {
            Ok(_) => String::new(),
            Err(erro) => format!("{erro:#}"),
        };
        let dir = sem_controle(&home.join(".share"));
        let esperado = format!(
            "a varredura externa da denylist passou do limite de 100000 entradas (listando {dir})"
        );
        assert!(
            texto.contains(&esperado),
            "esperava a recusa pelo limite; veio: {texto:?}"
        );
    }

    fn denied_paths_com_limite(home: &Path, raw_home: &Path, limite: usize) -> Result<DeniedPaths> {
        denied_paths_com_orcamentos(home, raw_home, limite, MAX_DENIED_SCAN_ENTRIES)
    }

    fn recusa_do_orcamento(home: &Path, limite: usize) -> String {
        recusa_do_orcamento_bruto(home, home, limite)
    }

    fn recusa_do_orcamento_bruto(home: &Path, raw_home: &Path, limite: usize) -> String {
        match denied_paths_com_limite(home, raw_home, limite) {
            Ok(_) => panic!("esperava a recusa pelo orçamento externo"),
            Err(erro) => format!("{erro:#}"),
        }
    }

    fn recusa_do_orcamento_negado(home: &Path, limite: usize) -> String {
        match denied_paths_com_orcamentos(home, home, MAX_EXTERNAL_SCAN_ENTRIES, limite) {
            Ok(_) => panic!("esperava a recusa pelo orçamento de descida"),
            Err(erro) => format!("{erro:#}"),
        }
    }

    fn mensagem_negada(limite: usize, dir: &Path) -> String {
        format!(
            "a varredura sob caminho negado da denylist passou do limite de {limite} entradas (listando {})",
            sem_controle(dir)
        )
    }

    #[test]
    fn entradas_do_home_nao_consomem_orcamento_externo() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(home.join("sub")).unwrap();
        for i in 0..10 {
            fs::write(home.join(format!(".f{i}")), "x").unwrap();
        }
        fs::write(home.join("sub/a"), "x").unwrap();
        fs::create_dir_all(&externo).unwrap();
        symlink(&externo, home.join(".share")).unwrap();
        // HOME com entradas e diretório externo vazio passam com orçamento zero.
        let paths = denied_paths_com_limite(&home, &home, 0).unwrap();
        assert!(paths.variantes.is_empty() && paths.descendentes.is_empty());

        fs::write(externo.join("a"), "x").unwrap();
        let erro = recusa_do_orcamento(&home, 0);
        let dir = sem_controle(&home.join(".share"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn orcamento_externo_acumula_entre_diretorios_e_niveis() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(home.join(".local")).unwrap();
        fs::create_dir_all(externo.join("sub")).unwrap();
        fs::write(externo.join("a"), "x").unwrap();
        fs::write(externo.join("sub/b"), "x").unwrap();
        fs::write(externo.join("sub/c"), "x").unwrap();
        symlink(&externo, home.join(".local/share")).unwrap();
        // `.local/share` (2 entradas: `a` e `sub`) + `.local/share/sub` (2: `b` e `c`) = 4.
        assert!(denied_paths_com_limite(&home, &home, 4).is_ok());
        let erro = recusa_do_orcamento(&home, 3);
        let dir_sub = sem_controle(&home.join(".local/share/sub"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 3 entradas (listando {dir_sub})"
            )
        );
        let erro = recusa_do_orcamento(&home, 0);
        let dir = sem_controle(&home.join(".local/share"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn erro_do_orcamento_externo_escapa_controle_no_diretorio() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&externo).unwrap();
        fs::write(externo.join("a"), "x").unwrap();
        symlink(&externo, home.join(".share\u{1b}[31m")).unwrap();
        let erro = recusa_do_orcamento(&home, 0);
        let dir = sem_controle(&home.join(".share\u{1b}[31m"));
        assert!(
            erro.contains(&format!("(listando {dir})"))
                && !erro.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{erro:?}"
        );
    }

    #[test]
    fn diretorio_externo_trata_home_raiz_e_limites_de_prefixo() {
        assert!(diretorio_externo(Path::new("/"), Path::new("/")));
        assert!(diretorio_externo(Path::new("/usr"), Path::new("/")));
        assert!(!diretorio_externo(
            Path::new("/home/u"),
            Path::new("/home/u")
        ));
        assert!(!diretorio_externo(
            Path::new("/home/u/x"),
            Path::new("/home/u")
        ));
        assert!(diretorio_externo(
            Path::new("/home/u2"),
            Path::new("/home/u")
        ));
        assert!(diretorio_externo(Path::new("/home"), Path::new("/home/u")));
    }

    #[test]
    fn home_por_symlink_nao_consome_orcamento_externo() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let real = base.join("dados/u");
        let cru = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(&externo).unwrap();
        for i in 0..10 {
            fs::write(real.join(format!(".f{i}")), "x").unwrap();
        }
        symlink(&real, &cru).unwrap();
        symlink(&externo, real.join(".share")).unwrap();
        // O HOME real tem 11 entradas (10 arquivos + .share) e cru é outro texto; nenhuma delas
        // consome orçamento (limite zero passa com externo vazio).
        assert!(denied_paths_com_limite(&real, &cru, 0).is_ok());
        fs::write(externo.join("a"), "x").unwrap();
        assert!(denied_paths_com_limite(&real, &cru, 1).is_ok());
        let erro = recusa_do_orcamento_bruto(&real, &cru, 0);
        let dir = sem_controle(&real.join(".share"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn symlink_externo_para_ancestral_do_home_consome_orcamento() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(base.join("a"), "x").unwrap();
        symlink(&base, home.join(".ancestral")).unwrap();
        // `base` é ancestral do HOME, mas não está sob ele: suas 2 entradas (`a` e `home`) contam.
        assert!(denied_paths_com_limite(&home, &home, 2).is_ok());
        let erro = recusa_do_orcamento(&home, 0);
        let dir = sem_controle(&home.join(".ancestral"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn dois_destinos_externos_dividem_o_orcamento() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let a = base.join("externo_a");
        let b = base.join("externo_b");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("1"), "x").unwrap();
        fs::write(a.join("2"), "x").unwrap();
        fs::write(b.join("1"), "x").unwrap();
        fs::write(b.join("2"), "x").unwrap();
        symlink(&a, home.join(".a")).unwrap();
        symlink(&b, home.join(".b")).unwrap();
        // `.a` (2 entradas) + `.b` (2) = 4; o heap visita `.a` antes de `.b` no mesmo nível.
        assert!(denied_paths_com_limite(&home, &home, 4).is_ok());
        let erro = recusa_do_orcamento(&home, 3);
        let dir = sem_controle(&home.join(".b"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 3 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn raiz_fixa_symlinkada_para_fora_consome_orcamento_com_nome_logico() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&externo).unwrap();
        fs::write(externo.join("a"), "x").unwrap();
        symlink(&externo, home.join(".ssh")).unwrap();
        let erro = recusa_do_orcamento(&home, 0);
        let dir = sem_controle(&home.join(".ssh"));
        assert_eq!(
            erro,
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn visitar_entradas_com_home_raiz_cobra_como_externo() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let dir = base.join("dir");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a"), "x").unwrap();
        let fixos = fixos_de(&dir);
        let home = HomeForms::novo(Path::new("/"), Path::new("/"));
        let pendente = Pendente {
            profundidade: 1,
            logico: dir.clone(),
            denegado: false,
            real: PathBuf::from("/"),
        };
        let mut paths = DeniedPaths {
            variantes: Vec::new(),
            descendentes: Vec::new(),
            orcamento: Orcamento::novo(0, TipoOrcamento::Externo),
            orcamento_negado: Orcamento::novo(0, TipoOrcamento::CaminhoNegado),
        };
        let mut pendentes = BinaryHeap::new();
        let erro =
            visitar_entradas(&pendente, &fixos, &home, &mut paths, &mut pendentes).unwrap_err();
        let esperado = format!(
            "a varredura externa da denylist passou do limite de 0 entradas (listando {})",
            sem_controle(&dir)
        );
        assert_eq!(format!("{erro:#}"), esperado);
    }

    #[test]
    fn collect_denied_com_raiz_externa_cobra_entradas_da_raiz() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&externo).unwrap();
        fs::write(externo.join("a"), "x").unwrap();
        let home_real = std::fs::canonicalize(&home).unwrap();
        let fixos = fixos_de(&home);
        let mut visitados = HashMap::new();
        visitados.insert((home_real.clone(), false), 1);
        let mut paths = DeniedPaths {
            variantes: Vec::new(),
            descendentes: Vec::new(),
            orcamento: Orcamento::novo(0, TipoOrcamento::Externo),
            orcamento_negado: Orcamento::novo(0, TipoOrcamento::CaminhoNegado),
        };
        let erro = collect_denied(
            &externo,
            2,
            false,
            &fixos,
            &home_forms(&home_real),
            &mut visitados,
            &mut paths,
        )
        .unwrap_err();
        let dir = sem_controle(&externo);
        assert_eq!(
            format!("{erro:#}"),
            format!(
                "a varredura externa da denylist passou do limite de 0 entradas (listando {dir})"
            )
        );
    }

    #[test]
    fn entradas_de_caminho_negado_ate_o_teto_nao_consomem_orcamento_de_descida() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let d = home.join(".ssh/a/b/c/d");
        fs::create_dir_all(d.join("vazia")).unwrap();
        fs::write(d.join("arquivo"), "x").unwrap();
        // Sentinela positiva: o symlink no nível 6 sob caminho negado é coletado (a varredura
        // chegou ao nível 6), mas não consome o orçamento de descida (só `depth > 6`).
        symlink("fonte/x", d.join("link")).unwrap();
        let paths =
            denied_paths_com_orcamentos(&home, &home, MAX_EXTERNAL_SCAN_ENTRIES, 0).unwrap();
        assert!(paths.variantes.is_empty());
        assert_eq!(paths.descendentes, vec![d.join("link")]);
    }

    #[test]
    fn orcamento_de_descida_sob_caminho_negado_aceita_o_limite_e_recusa_o_seguinte() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let e = home.join(".ssh/a/b/c/d/e");
        fs::create_dir_all(&e).unwrap();
        fs::write(e.join("x"), "x").unwrap();
        fs::write(e.join("y"), "x").unwrap();
        assert!(
            denied_paths_com_orcamentos(&home, &home, MAX_EXTERNAL_SCAN_ENTRIES, 2).is_ok(),
            "duas entradas no nível 7 deviam caber no limite 2"
        );
        assert_eq!(recusa_do_orcamento_negado(&home, 1), mensagem_negada(1, &e));
        assert_eq!(recusa_do_orcamento_negado(&home, 0), mensagem_negada(0, &e));
    }

    #[test]
    fn orcamento_de_descida_acumula_entre_diretorios_e_niveis() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let e = home.join(".ssh/a/b/c/d/e");
        let sub = e.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("x"), "x").unwrap();
        // `.ssh/.../e` (nível 6, listado em profundidade 7) tem 1 entrada (`sub`); `sub`
        // (profundidade 8) tem 1 entrada (`x`); total 2.
        assert!(denied_paths_com_orcamentos(&home, &home, MAX_EXTERNAL_SCAN_ENTRIES, 2).is_ok());
        assert_eq!(recusa_do_orcamento_negado(&home, 0), mensagem_negada(0, &e));
        assert_eq!(
            recusa_do_orcamento_negado(&home, 1),
            mensagem_negada(1, &sub)
        );
    }

    #[test]
    fn dois_caminhos_negados_dividem_o_orcamento_de_descida() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let ssh = home.join(".ssh/a/b/c/d/e");
        let variante = home.join(".claude-extra/a/b/c/d/e");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(&variante).unwrap();
        fs::write(ssh.join("x"), "x").unwrap();
        fs::write(variante.join("x"), "x").unwrap();
        assert!(denied_paths_com_orcamentos(&home, &home, MAX_EXTERNAL_SCAN_ENTRIES, 2).is_ok());
        // `.claude-extra/...` vem antes de `.ssh/...` na ordem lógica do mesmo nível; com limite
        // 1, a 2ª entrada já é a de `.ssh/.../e`.
        assert_eq!(
            recusa_do_orcamento_negado(&home, 1),
            mensagem_negada(1, &ssh)
        );
        assert_eq!(
            recusa_do_orcamento_negado(&home, 0),
            mensagem_negada(0, &variante)
        );
    }

    #[test]
    fn caminho_negado_externo_consome_os_dois_orcamentos() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let externo = base.join("externo/ssh");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(externo.join("a/b/c/d/e")).unwrap();
        fs::write(externo.join("a/b/c/d/e/x"), "x").unwrap();
        symlink(&externo, home.join(".ssh")).unwrap();
        let e = home.join(".ssh/a/b/c/d/e");
        // Entradas externas: `a`..`e` (níveis 2..6) e `x` (nível 7) = 6; negadas: só `x` = 1.
        assert!(denied_paths_com_orcamentos(&home, &home, 6, 1).is_ok());
        let externo5 = match denied_paths_com_orcamentos(&home, &home, 5, 1) {
            Ok(_) => panic!("esperava a recusa pelo orçamento externo"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(
            externo5,
            format!(
                "a varredura externa da denylist passou do limite de 5 entradas (listando {})",
                sem_controle(&e)
            )
        );
        // Os dois estouram na mesma entrada (`x`): o externo é conferido primeiro e sua mensagem
        // vence.
        let os_dois = match denied_paths_com_orcamentos(&home, &home, 5, 0) {
            Ok(_) => panic!("esperava a recusa pelos dois orçamentos"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(
            os_dois,
            format!(
                "a varredura externa da denylist passou do limite de 5 entradas (listando {})",
                sem_controle(&e)
            )
        );
        let negado0 = match denied_paths_com_orcamentos(&home, &home, 6, 0) {
            Ok(_) => panic!("esperava a recusa pelo orçamento de descida"),
            Err(erro) => format!("{erro:#}"),
        };
        assert_eq!(negado0, mensagem_negada(0, &e));
    }

    #[test]
    fn erro_do_orcamento_de_descida_escapa_controle_no_diretorio() {
        let tmp = TmpDir::novo();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        let profundo = home.join(".ssh/a/b/c/d").join("e\u{1b}[31m");
        fs::create_dir_all(&profundo).unwrap();
        fs::write(profundo.join("x"), "x").unwrap();
        let erro = recusa_do_orcamento_negado(&home, 0);
        let dir = sem_controle(&profundo);
        assert!(
            erro.contains(&format!("(listando {dir})"))
                && !erro.chars().any(|ch| ch.is_control() && ch != '\n')
                && !erro.contains('\u{1b}'),
            "{erro:?}"
        );
    }
}
