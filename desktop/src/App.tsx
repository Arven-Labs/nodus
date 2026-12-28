import { useEffect, useRef, useState } from "react";
import { parseActionOutcome } from "./lib/action";
import { BackendError, readNodusctl, runAction, type Command } from "./lib/backend";
import { type Comparison, type DotfileState, type DotfilesComparison, type ListComparison, type OsInfo, parseCompare } from "./lib/compare";
import { type Dotfile, parseDotfiles } from "./lib/dotfiles";
import { canUndo, formatCommand, formatUtc, type HistoryEntry, hasPackageEntry, hasUpdateEntry, MAX_UPDATE_NAMES, parseHistory } from "./lib/history";
import { parseInventory } from "./lib/inventory";
import { ParseError } from "./lib/parse";
import { parsePresetPlan } from "./lib/preset";
import { exceptionSnippet, type MachineStatus, parsePresetStatus } from "./lib/presetStatus";
import { parsePresetSuggest } from "./lib/presetSuggest";
import { parseRepos, type Repo } from "./lib/repos";
import { parseHealth, type Health } from "./lib/health";
import { hasUpdates, parseUpdates, type Updates } from "./lib/updates";
import { parseWorkspace, type WorkspaceSource } from "./lib/workspace";
import "./App.css";

type State<T> =
  | { status: "loading" }
  | { status: "ok"; data: T }
  | { status: "error"; kind: string; message: string };

/** O estado de uma tela sob demanda: `ok` traz o instante em que a leitura TERMINOU (é quando a lista passa a existir). Dentro do estado, a hora nunca discorda da lista. */
type RunState<T> =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ok"; data: T; lidoEm: Date }
  | { status: "error"; kind: string; message: string };

/** Quantos pacotes a lista mostra de uma vez (a contagem é sempre a total). */
const PACKAGE_LIST_LIMIT = 500;

function gib(bytes: number): string {
  const value = bytes / 1024 ** 3;
  return `${Number.isInteger(value) ? value : value.toFixed(1)} GiB`;
}

function toError(error: unknown): { status: "error"; kind: string; message: string } {
  if (error instanceof BackendError) return { status: "error", kind: error.kind, message: error.message };
  if (error instanceof ParseError) return { status: "error", kind: "invalid_json", message: error.message };
  return { status: "error", kind: "failed", message: String(error) };
}

/** Carrega ao montar: cada tela só roda o seu comando quando a aba é aberta. */
function useLoad<T>(command: Command, parse: (text: string) => T): State<T> {
  const [state, setState] = useState<State<T>>({ status: "loading" });
  useEffect(() => {
    let alive = true;
    readNodusctl(command)
      .then((text): State<T> => ({ status: "ok", data: parse(text) }))
      .catch(toError)
      .then((next) => {
        if (alive) setState(next);
      });
    return () => {
      alive = false;
    };
    // `parse` é uma função de módulo (estável): o efeito depende só do comando.
  }, [command]);
  return state;
}

/**
 * `prefix`: só a tela que fica montada e escondida (Atualizações) o passa. O erro dela continua no DOM com a aba fora de vista, e sem
 * testid próprio ele se somaria ao `erro` de outra aba (o seletor do Playwright dá violação de modo estrito).
 */
function ErrorView({ kind, message, what, prefix }: { kind: string; message: string; what: string; prefix?: string }) {
  const testid = (nome: string) => (prefix ? `${prefix}-${nome}` : nome);
  if (kind === "version_mismatch") {
    return (
      <section data-testid={testid("versao-incompativel")}>
        <h1>Versão incompatível</h1>
        <p>{message}</p>
        <p>Instale uma versão do nodusctl com o mesmo major.minor desta interface.</p>
      </section>
    );
  }
  return (
    <section data-testid={testid("erro")}>
      <h1>{`Não foi possível ler ${what}`}</h1>
      <p>{message}</p>
    </section>
  );
}

function InventoryScreen() {
  const state = useLoad("inventory", parseInventory);
  const [showPackages, setShowPackages] = useState(false);

  if (state.status === "loading") return <p>Lendo o inventário…</p>;
  if (state.status === "error") return <ErrorView {...state} what="o inventário" />;

  const { system, hardware, packages, flatpakApps } = state.data;
  return (
    <section>
      <h1>Inventário</h1>
      <dl>
        <dt>Sistema</dt>
        <dd data-testid="system">{[system.osName, system.osVersion].filter(Boolean).join(" ")}</dd>
        <dt>Kernel</dt>
        <dd data-testid="kernel">{system.kernel}</dd>
        <dt>CPU</dt>
        <dd data-testid="cpu">{`${hardware.cpuModel} (${hardware.cpuThreads} threads)`}</dd>
        <dt>Memória</dt>
        <dd data-testid="memory">{gib(hardware.memoryTotalBytes)}</dd>
        <dt>Discos</dt>
        <dd data-testid="disks">
          {hardware.disks.length === 0
            ? "nenhum"
            : hardware.disks.map((d) => `${d.name} ${d.mountPoint} ${d.fileSystem} ${gib(d.totalBytes)}`).join("; ")}
        </dd>
        <dt>Pacotes</dt>
        <dd data-testid="packages-count">{packages.length}</dd>
        <dt>Apps Flatpak</dt>
        <dd data-testid="flatpak-count">{flatpakApps === null ? "Flatpak não instalado" : flatpakApps.length}</dd>
      </dl>
      <button type="button" data-testid="packages-toggle" onClick={() => setShowPackages((v) => !v)}>
        {showPackages ? "Esconder pacotes" : "Ver pacotes"}
      </button>
      {showPackages && (
        <>
          <ul data-testid="packages-list">
            {packages.slice(0, PACKAGE_LIST_LIMIT).map((p, i) => (
              <li key={i}>{`${p.name} ${p.version}`}</li>
            ))}
          </ul>
          {packages.length > PACKAGE_LIST_LIMIT && (
            <p>{`Mostrando ${PACKAGE_LIST_LIMIT} de ${packages.length} pacotes.`}</p>
          )}
        </>
      )}
    </section>
  );
}

function trackingText(repo: Repo): string {
  if (repo.upstreamGone) return "upstream removido";
  if (repo.ahead === null || repo.behind === null) return "sem upstream";
  return `${repo.ahead} à frente, ${repo.behind} atrás`;
}

function ReposScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("repos", parseRepos);

  if (state.status === "loading") return <p>Lendo os repositórios…</p>;
  if (state.status === "error") return <ErrorView {...state} what="os repositórios" />;

  const repos = state.data;
  return (
    <section>
      <h1>Repositórios</h1>
      {repos.length === 0 ? (
        <p data-testid="repos-vazio">Nenhum repositório encontrado no workspace.</p>
      ) : (
        <>
        {/* Sem argumento da tela: quem decide o que avança é a CLI, que faz `fetch`, mostra o plano e pergunta `[s/N]` no terminal. O
            `behind` daqui é o da última busca (a GUI nunca pede `--fetch`), então o botão não depende dele. */}
        <TerminalAction
          prefix="repos-sincronizar"
          buttonId="repos-sincronizar"
          label="Sincronizar no terminal"
          confirmWhat="a sincronização"
          run={() => runAction("repos_sync")}
          onRefresh={onRefresh}
        />
        <ul data-testid="repos-list" className="repos">
          {repos.map((repo, i) => (
            <li key={i} data-testid="repo">
              <strong>{repo.name}</strong>
              {repo.error === null ? (
                <>
                  {` ${repo.branch ?? "(HEAD solto)"} · ${trackingText(repo)}`}
                  {repo.originUrl !== null && <div className="detail">{repo.originUrl}</div>}
                </>
              ) : (
                <div className="repo-error">{repo.error}</div>
              )}
              <div className="detail">{repo.path}</div>
            </li>
          ))}
        </ul>
        </>
      )}
    </section>
  );
}

function dotfileState(entry: Dotfile): string {
  switch (entry.kind) {
    case "missing":
      return "ausente";
    case "file":
      return `arquivo (${entry.size} bytes)`;
    case "dir":
      return "pasta";
    case "other":
      return "outro tipo";
    case "symlink":
      return `symlink -> ${entry.target}${entry.outsideHome ? " (fora do HOME)" : ""}`;
  }
}

/** O limite do `dotfiles adopt` (`MAX_ADOPT_BYTES`, 1 MiB): acima disso a CLI recusa, e o botão abriria um terminal à toa. */
const MAX_ADOPT_BYTES = 1 << 20;

function DotfilesScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("dotfiles", parseDotfiles);

  if (state.status === "loading") return <p>Lendo os dotfiles…</p>;
  if (state.status === "error") return <ErrorView {...state} what="os dotfiles" />;

  const entries = state.data;
  const present = entries.filter((e) => e.kind !== "missing").length;
  return (
    <section>
      <h1>Dotfiles</h1>
      {entries.length === 0 ? (
        <p data-testid="dotfiles-vazio">Nenhum dotfile na lista.</p>
      ) : (
        <>
          {/* O lote só tem o que ligar se a CLI listou alguma entrada ausente. Quem decide o que entra e o que é pulado é a CLI, no
              terminal (plano e `[s/N]`); a tela não manda caminho nenhum. */}
          {present < entries.length && (
            <TerminalAction
              prefix="dotfiles-ligar-todos"
              buttonId="dotfiles-ligar-todos"
              label="Ligar todos no terminal"
              confirmWhat="a ligação"
              run={() => runAction("dotfiles_link_all")}
              onRefresh={onRefresh}
            />
          )}
          <ul data-testid="dotfiles-list" className="repos">
            {entries.map((entry, i) => (
              <li key={i} data-testid="dotfile">
                <strong>{entry.path}</strong>
                <div className="detail">{dotfileState(entry)}</div>
                {/* Só arquivo comum tem o que adotar. O caminho é o que a CLI acabou de listar; o Rust o confere de novo (ADR 0028). */}
                {entry.kind === "file" && entry.size <= MAX_ADOPT_BYTES && (
                  <TerminalAction
                    prefix="dotfile-adotar"
                    buttonId="dotfile-adotar"
                    label="Adotar no terminal"
                    confirmWhat="a adoção"
                    run={() => runAction("dotfiles_adopt", entry.path)}
                    onRefresh={onRefresh}
                  />
                )}
                {/* Só entrada ausente do HOME se liga (o `link` recusa um destino existente). A tela não vê a pasta-fonte: se o arquivo
                    não estiver lá, a CLI recusa no terminal. */}
                {entry.kind === "missing" && (
                  <TerminalAction
                    prefix="dotfile-ligar"
                    buttonId="dotfile-ligar"
                    label="Ligar no terminal"
                    confirmWhat="a ligação"
                    run={() => runAction("dotfiles_link", entry.path)}
                    onRefresh={onRefresh}
                  />
                )}
              </li>
            ))}
          </ul>
          <p data-testid="dotfiles-resumo">{`Presentes: ${present} de ${entries.length}.`}</p>
        </>
      )}
    </section>
  );
}

/** Como `useLoad`, mas só roda quando a tela pede (`run`): o comando usa a rede e não deve disparar ao abrir a aba. */
function useRunOnDemand<T>(command: Command, parse: (text: string) => T): { state: RunState<T>; run: () => void } {
  const [state, setState] = useState<RunState<T>>({ status: "idle" });
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const run = () => {
    setState({ status: "loading" });
    readNodusctl(command)
      .then((text): RunState<T> => ({ status: "ok", data: parse(text), lidoEm: new Date() }))
      .catch(toError)
      .then((next) => {
        if (alive.current) setState(next);
      });
  };
  return { state, run };
}

/**
 * Quando o texto da hora precisa dizer o dia: a aba fica montada por dias, e "Lido às 23:50" visto no dia seguinte se leria como hoje.
 * Limites conhecidos: o dia só é reavaliado quando algo renderiza (sem timer: com a aba aberta e parada na meia-noite, o texto fica como
 * estava até a próxima renderização), e um relógio que volta (NTP) pode deixar a leitura "no futuro", o que a tela mostra como outro dia.
 */
function lidoEmTexto(lidoEm: Date, agora: Date): string {
  const hora = lidoEm.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  if (lidoEm.toDateString() === agora.toDateString()) return `Lido às ${hora}`;
  const mesmoAno = lidoEm.getFullYear() === agora.getFullYear();
  const dia = lidoEm.toLocaleDateString("pt-BR", mesmoAno ? { day: "2-digit", month: "2-digit" } : { day: "2-digit", month: "2-digit", year: "numeric" });
  return `Lido em ${dia} às ${hora}`;
}

function UpdatesScreen() {
  const { state, run } = useRunOnDemand("updates", parseUpdates);
  const loading = state.status === "loading";
  // O botão de atualizar fica no pai, e não dentro do resultado, de propósito: reler a lista desmonta o resultado, e com ele a
  // memória de que o terminal já foi aberto. A GUI não sabe quando o `sudo pacman -Syu` termina; se a releitura (com o `-Syu` ainda
  // rodando) devolvesse o botão habilitado, um clique abriria um segundo `-Syu`. Por isso o botão só é desmontado (e o estado volta ao
  // zero) quando uma verificação concluída não acha mais nada a atualizar; durante a releitura e depois de um erro ele continua lá
  // (só o `version_mismatch` o esconde da tela, sem desmontar: ver `incompativel`).
  // Trocar de aba não zera nada (o `App` mantém esta tela montada), então o destravamento é do dono: "liberar" remonta o botão (outra
  // `key`) quando ele sabe que o terminal já fechou, por exemplo depois de responder `n` e a lista não esvaziar. Recarregar a janela
  // também zera (não verificado). O único "Verificar de novo" é o do topo: o aviso de terminal aberto só manda clicar nele.
  const [liberacoes, setLiberacoes] = useState(0);
  const [aplicavel, setAplicavel] = useState(false);
  if (state.status === "ok" && aplicavel !== hasUpdates(state.data)) setAplicavel(hasUpdates(state.data));
  // Com o `nodusctl` incompatível o botão não deve ficar ao lado do bloqueio, mas é escondido, não desmontado: o terminal pode ainda estar
  // aberto, e a trava (estado do botão) volta com a próxima leitura boa. Outro erro (timeout) não esconde: a trava fica à vista.
  // Vale a última leitura concluída (como `aplicavel`), não o estado de agora: durante o "Verificando…" que segue um mismatch o botão
  // continua escondido, em vez de piscar de volta, habilitado se o terminal nunca foi aberto.
  const [incompativel, setIncompativel] = useState(false);
  if (state.status === "ok" || state.status === "error") {
    const agora = state.status === "error" && state.kind === "version_mismatch";
    if (incompativel !== agora) setIncompativel(agora);
  }

  return (
    <section>
      <h1>Atualizações</h1>
      <button type="button" data-testid="updates-verificar" disabled={loading} onClick={run}>
        {state.status === "idle" ? "Verificar" : "Verificar de novo"}
      </button>
      {state.status === "idle" && <p>Consulta a rede (espelhos do pacman e Flathub). Clique em Verificar.</p>}
      {loading && <p data-testid="updates-carregando">Verificando… pode levar até 2 minutos.</p>}
      {state.status === "error" && <ErrorView {...state} what="as atualizações" prefix="updates" />}
      {/* Sem argumento da tela: o `updates apply` refaz a lista, mostra o plano e pergunta `[s/N]` no terminal; o `-Syu` e o `[Y/n]` do
          pacman também são de lá. O botão some quando a verificação seguinte não acha nada (ou fica até lá, se ela falhar, ou até o dono
          liberar); com `version_mismatch` ele só fica escondido (`hidden`) até uma leitura boa. */}
      {aplicavel && (
        <div hidden={incompativel}>
          <TerminalAction
            key={liberacoes}
            onRelease={() => setLiberacoes((n) => n + 1)}
            prefix="updates-aplicar"
            buttonId="updates-aplicar"
            label="Atualizar no terminal"
            confirmWhat="a atualização"
            run={() => runAction("updates_apply")}
            refreshLabel="Verificar de novo"
            launchedNote="O terminal pode pedir a senha do sudo e mais de uma confirmação (o pacman atualiza o sistema inteiro, não só os itens da lista). Depois de Verificar de novo, se o terminal já fechou e a lista não esvaziou (por exemplo, depois de responder n), use o botão “O terminal já fechou”; com o terminal ainda aberto, não o use."
            fallbackNote="Depois de rodar, clique em Verificar de novo."
          />
        </div>
      )}
      {state.status === "ok" && <UpdatesResult updates={state.data} lidoEm={state.lidoEm} />}
    </section>
  );
}

function UpdatesResult({ updates, lidoEm }: { updates: Updates; lidoEm: Date }) {
  return (
    <div data-testid="updates-resultado">
      <p data-testid="updates-lido-em">{lidoEmTexto(lidoEm, new Date())}</p>
      {updates.pacmanSource === "pacman-qu" && (
        <p data-testid="updates-aviso-desatualizado">
          Pode estar desatualizado: `checkupdates` indisponível ou com erro, usei `pacman -Qu` (banco local).
        </p>
      )}
      <h2>{`Pacman (${updates.pacman.length})`}</h2>
      <div data-testid="updates-pacman">
        {updates.pacman.length === 0 ? (
          updates.pacmanSource === "pacman-qu" ? (
            <p>Nenhuma atualização no banco local; isto não prova que o sistema está em dia.</p>
          ) : (
            <p>Nenhuma atualização.</p>
          )
        ) : (
          <ul className="repos">
            {updates.pacman.map((p, i) => (
              <li key={i} data-testid="update-pacman">
                <strong>{p.name}</strong>
                {` ${p.oldVersion} → ${p.newVersion}`}
              </li>
            ))}
          </ul>
        )}
      </div>
      <h2>{updates.flatpak === null ? "Flatpak" : `Flatpak (${updates.flatpak.length})`}</h2>
      <div data-testid="updates-flatpak">
        {updates.flatpak === null ? (
          <p>Flatpak não instalado.</p>
        ) : updates.flatpak.length === 0 ? (
          <p>Nenhuma atualização.</p>
        ) : (
          <ul className="repos">
            {updates.flatpak.map((f, i) => (
              <li key={i} data-testid="update-flatpak">
                <strong>{f.application}</strong>
                {` ${f.version ?? "(sem versão)"} · ${f.branch}`}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

const SOURCE_LABEL: Record<WorkspaceSource, string> = {
  informed: "informado por argumento",
  environment: "variável NODUS_WORKSPACE",
  stored: "gravado com `workspace set`",
  detected: "detectado sob o HOME",
};

function repoCountText(n: number): string {
  return `${n} ${n === 1 ? "repositório" : "repositórios"}`;
}

function WorkspaceScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("workspace", parseWorkspace);

  if (state.status === "loading") return <p>Lendo o workspace…</p>;
  if (state.status === "error") return <ErrorView {...state} what="o workspace" />;

  const { chosen, candidates } = state.data;
  return (
    <section>
      <h1>Workspace</h1>
      {chosen === null ? (
        <p data-testid="workspace-nenhum">Nenhum workspace detectado. Use `nodusctl workspace set &lt;pasta&gt;` no terminal.</p>
      ) : (
        <div data-testid="workspace-escolhido">
          <strong>{chosen.path}</strong>
          <div className="detail">{`${repoCountText(chosen.repoCount)} · ${SOURCE_LABEL[chosen.source]}`}</div>
        </div>
      )}
      {candidates.length > 0 && (
        <>
          <h2>Candidatos</h2>
          <ul data-testid="workspace-candidatos" className="repos">
            {candidates.map((c, i) => (
              <li key={i} data-testid="workspace-candidato">
                <strong>{c.path}</strong>
                <div className="detail">{repoCountText(c.repoCount)}</div>
                {/* O caminho do candidato é o que a CLI acabou de listar; o Rust o confere de novo antes de abrir o terminal (ADR 0028). */}
                <TerminalAction
                  prefix="workspace-usar"
                  buttonId="workspace-usar"
                  label="Usar no terminal"
                  run={() => runAction("workspace_set", c.path)}
                  onRefresh={onRefresh}
                />
              </li>
            ))}
          </ul>
        </>
      )}
      {/* O `unset` só tem o que apagar na escolha gravada; as outras origens (HOME, NODUS_WORKSPACE, argumento) ele não muda. */}
      {chosen?.source === "stored" && (
        <TerminalAction
          prefix="workspace"
          buttonId="workspace-esquecer"
          label="Esquecer no terminal"
          run={() => runAction("workspace_unset")}
          onRefresh={onRefresh}
        />
      )}
      <p data-testid="workspace-nota" className="detail">
        Esta janela não esquece nada: o botão abre um terminal e lá roda `nodusctl workspace unset`, que remove a escolha gravada.
      </p>
    </section>
  );
}

const ACTION_LABEL: Record<HistoryEntry["action"], string> = {
  install: "instalação",
  remove: "remoção",
  adopt: "dotfile adotado",
  link: "dotfile ligado",
  sync: "repositório avançado",
  update: "atualização do sistema",
};

function resultText(result: HistoryEntry["result"]): string {
  if (result.status === "ok") return "ok";
  return result.code === null ? "não concluiu" : `não concluiu (código ${result.code})`;
}

function HistoryItem({ entry, n, canUndo, onRefresh }: { entry: HistoryEntry; n: number; canUndo: boolean; onRefresh: () => void }) {
  const verb = entry.result.status === "ok" || entry.result.code === null ? "desfez" : "reversão de";
  const undoes = entry.undoes === null ? "" : ` · ${verb} #${entry.undoes}`;
  // `dir` é a pasta-fonte nos dotfiles e o repositório no `repos sync`; neste, a lista pedida é o commit de antes e a instalada, o de depois.
  const isSync = entry.action === "sync";
  const where = entry.dir === null ? "" : ` · ${isSync ? "repositório" : "pasta-fonte"} ${entry.dir}`;
  const requested = isSync
    ? `${entry.requested.join(", ")} -> ${entry.installed.join(", ")}`
    : entry.action === "update"
      ? `plano (nomes registrados, até ${MAX_UPDATE_NAMES}): ${entry.requested.join(", ")}${entry.requested.length >= MAX_UPDATE_NAMES ? " (pode haver mais)" : ""}`
      : entry.requested.join(", ");
  return (
    <li data-testid="history-entry">
      <strong>{`#${n}`}</strong>
      {` ${ACTION_LABEL[entry.action]} · ${resultText(entry.result)}${undoes}`}
      <div className="detail">{`${formatUtc(entry.atUnix)} · ${entry.manager}${where}`}</div>
      <div className="detail">{requested}</div>
      <div className="detail">{formatCommand(entry.command)}</div>
      {canUndo && (
        <TerminalAction
          prefix="history"
          buttonId="history-desfazer"
          label="Desfazer no terminal"
          confirmWhat="a remoção"
          run={() => runAction("history_undo", n)}
          onRefresh={onRefresh}
        />
      )}
    </li>
  );
}

function HistoryScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("history", parseHistory);

  if (state.status === "loading") return <p>Lendo o histórico…</p>;
  if (state.status === "error") return <ErrorView {...state} what="o histórico" />;

  const entries = state.data;
  // A CLI lista do mais antigo ao mais novo e numera a partir de 1 (é o número do `undo`); aqui o mais novo vem primeiro, com o mesmo número.
  const newestFirst = entries.map((entry, i) => ({ entry, n: i + 1 })).reverse();
  return (
    <section>
      <h1>Histórico</h1>
      {entries.length === 0 ? (
        <p data-testid="history-vazio">Nenhuma execução registrada.</p>
      ) : (
        <>
          <ul data-testid="history-list" className="repos">
            {newestFirst.map(({ entry, n }) => (
              <HistoryItem key={n} entry={entry} n={n} canUndo={canUndo(entries, n)} onRefresh={onRefresh} />
            ))}
          </ul>
          {hasPackageEntry(entries) && (
            <p data-testid="history-nota">
              Nota: só os pacotes pedidos são registrados; dependências instaladas ou removidas junto não aparecem aqui.
            </p>
          )}
          {hasUpdateEntry(entries) && (
            <p data-testid="history-nota-update">
              Nota: a atualização registra o plano de antes (até {MAX_UPDATE_NAMES} nomes), não o que o pacman instalou.
            </p>
          )}
        </>
      )}
    </section>
  );
}

function NameList({ items, testId }: { items: string[]; testId: string }) {
  if (items.length === 0) return null;
  return (
    <ul className="repos">
      {items.map((name, i) => (
        <li key={i} data-testid={testId}>
          {name}
        </li>
      ))}
    </ul>
  );
}

type ActionState =
  | { status: "idle" }
  | { status: "running" }
  | { status: "launched" }
  | { status: "fallback"; command: string }
  | { status: "error"; message: string };

/**
 * A máquina de estados de uma ação que abre um terminal (ADR 0027), compartilhada pelo Preset e pelo Histórico. `run` pede a ação ao
 * backend; aqui só se cuida do que a tela mostra: rodando, terminal aberto, sem terminal (o comando para colar) ou erro.
 */
function useTerminalAction(run: () => Promise<unknown>) {
  const [state, setState] = useState<ActionState>({ status: "idle" });
  const [copyFailed, setCopyFailed] = useState(false);
  // O estado só muda na renderização seguinte; o `ref` barra o segundo clique de um clique duplo (uma janela só).
  const inFlight = useRef(false);
  const busy = state.status === "running" || state.status === "launched";

  async function start() {
    if (inFlight.current) return;
    inFlight.current = true;
    setState({ status: "running" });
    setCopyFailed(false);
    try {
      const outcome = parseActionOutcome(await run());
      setState(outcome.launched ? { status: "launched" } : { status: "fallback", command: outcome.command });
    } catch (error) {
      setState({ status: "error", message: error instanceof Error ? error.message : String(error) });
    } finally {
      inFlight.current = false;
    }
  }

  async function copy(command: string) {
    try {
      await navigator.clipboard.writeText(command);
      setCopyFailed(false);
    } catch {
      setCopyFailed(true);
    }
  }

  return { state, copyFailed, busy, start, copy };
}

/**
 * O botão que abre um terminal rodando um comando da CLI que escreve (ADR 0027). A janela não instala nem remove nada, não confirma e
 * não vê senha: manda só o nome da ação (e o número, no desfazer), e o plano, o `[s/N]` e o `sudo` são da CLI, no terminal. Sem
 * terminal conhecido, mostra o comando. `prefix` dá os `data-testid` (`<prefix>-acao-ok` etc.); `buttonId` é o do botão.
 */
function TerminalAction({
  prefix,
  buttonId,
  label,
  confirmWhat,
  run,
  onRefresh,
  refreshLabel = "Atualizar",
  launchedNote,
  fallbackNote,
  onRelease,
}: {
  prefix: string;
  buttonId: string;
  label: string;
  /** O que a CLI pede para confirmar. Sem isto (comando que não pergunta nada), o texto não promete confirmação. */
  confirmWhat?: string;
  run: () => Promise<unknown>;
  /** Refaz a leitura da tela. Sem ele, o aviso não traz o botão (a aba Atualizações já tem o "Verificar de novo" no topo, e o texto manda clicar nele). */
  onRefresh?: () => void;
  /** O nome do botão que refaz a leitura. Onde "Atualizar" soaria como a ação em si (a aba Atualizações), vira "Verificar de novo". */
  refreshLabel?: string;
  /** Frase a mais no aviso de "terminal aberto" (por exemplo, que o terminal pode pedir a senha do `sudo`). */
  launchedNote?: string;
  /** Frase a mais no fallback (sem terminal): o que fazer depois de colar o comando. */
  fallbackNote?: string;
  /** Só para a trava que a GUI não consegue soltar sozinha (aba Atualizações): com o terminal aberto, mostra a saída "liberar". */
  onRelease?: () => void;
}) {
  const { state, copyFailed, busy, start, copy } = useTerminalAction(run);
  return (
    <div data-testid={`${prefix}-acao`}>
      <button type="button" data-testid={buttonId} disabled={busy} onClick={start}>
        {label}
      </button>
      {state.status === "launched" && (
        <>
          <p data-testid={`${prefix}-acao-ok`}>
            {confirmWhat === undefined
              ? "Terminal aberto. O nodusctl roda lá e mostra o resultado."
              : `Terminal aberto. Confirme ${confirmWhat} lá: o nodusctl mostra o comando e pergunta antes.`}
            {launchedNote === undefined ? "" : ` ${launchedNote}`}
            {` Quando terminar, clique em ${refreshLabel}.`}
          </p>
          {onRefresh !== undefined && (
            <button type="button" data-testid={`${prefix}-atualizar`} onClick={onRefresh}>
              {refreshLabel}
            </button>
          )}
          {onRelease !== undefined && (
            <button type="button" data-testid={`${buttonId}-liberar`} onClick={onRelease}>
              O terminal já fechou: liberar o botão Atualizar no terminal
            </button>
          )}
        </>
      )}
      {state.status === "fallback" && (
        <div data-testid={`${prefix}-sem-terminal`}>
          <p>Nenhum terminal conhecido foi encontrado. Cole este comando num terminal:</p>
          <pre data-testid={`${prefix}-comando`}>{state.command}</pre>
          <button type="button" data-testid={`${prefix}-copiar`} onClick={() => copy(state.command)}>
            Copiar
          </button>
          {copyFailed && <p data-testid={`${prefix}-copiar-erro`}>Não consegui copiar: selecione o texto acima e copie à mão.</p>}
          {fallbackNote !== undefined && <p>{fallbackNote}</p>}
        </div>
      )}
      {state.status === "error" && <p data-testid={`${prefix}-acao-erro`}>{state.message}</p>}
    </div>
  );
}

function PresetAction({ onRefresh }: { onRefresh: () => void }) {
  return (
    <TerminalAction
      prefix="preset"
      buttonId="preset-instalar"
      label="Instalar no terminal"
      confirmWhat="a instalação"
      run={() => runAction("preset_apply")}
      onRefresh={onRefresh}
    />
  );
}

function PresetScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("preset_plan", parsePresetPlan);

  if (state.status === "loading") return <p>Comparando o preset com esta máquina…</p>;
  if (state.status === "error") return <ErrorView {...state} what="o plano do preset" />;

  const plan = state.data;
  const nothingToInstall = plan.pacmanMissing.length === 0 && plan.flatpakMissing.length === 0;
  // O que o `apply` instalaria: o pacman, e o Flatpak só se estiver instalado (sem ele o `apply` nem tenta).
  const canInstall = plan.pacmanMissing.length > 0 || (plan.flatpakInstalled && plan.flatpakMissing.length > 0);
  return (
    <section>
      <h1>Preset</h1>
      <div data-testid="preset-pacman">
        <h2>{`Pacman (instalar ${plan.pacmanMissing.length}, ${plan.pacmanPresent} já presentes)`}</h2>
        <NameList items={plan.pacmanMissing} testId="preset-pacman-item" />
      </div>
      {plan.pacmanUnavailable.length > 0 && (
        <div data-testid="preset-indisponiveis">
          <h2>{`Indisponíveis nos repositórios, o nodus não instala (${plan.pacmanUnavailable.length})`}</h2>
          <NameList items={plan.pacmanUnavailable} testId="preset-indisponivel-item" />
        </div>
      )}
      <div data-testid="preset-flatpak">
        <h2>
          {plan.flatpakInstalled
            ? `Flatpak (instalar ${plan.flatpakMissing.length}, ${plan.flatpakPresent} já presentes)`
            : `Flatpak não instalado (apps do preset: ${plan.flatpakMissing.length})`}
        </h2>
        <NameList items={plan.flatpakMissing} testId="preset-flatpak-item" />
      </div>
      {nothingToInstall && (
        <p data-testid="preset-nada">
          {plan.pacmanUnavailable.length === 0
            ? "Nada a fazer: a máquina já está como o preset."
            : "Nada a instalar: só restam itens indisponíveis nos repositórios."}
        </p>
      )}
      {canInstall && <PresetAction onRefresh={onRefresh} />}
      <p data-testid="preset-nota" className="detail">
        Esta janela não instala nada: o botão abre um terminal, e lá o `nodusctl preset apply` mostra o comando e pede a sua confirmação.
      </p>
    </section>
  );
}

function SuggestAction({ onRefresh }: { onRefresh: () => void }) {
  return (
    <TerminalAction
      prefix="suggest"
      buttonId="suggest-adotar"
      label="Adotar no terminal"
      confirmWhat="a adoção"
      run={() => runAction("preset_adopt")}
      onRefresh={onRefresh}
    />
  );
}

function SuggestScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("preset_suggest", parsePresetSuggest);

  if (state.status === "loading") return <p>Procurando o que está instalado e fora do preset…</p>;
  if (state.status === "error") return <ErrorView {...state} what="as sugestões do preset" />;

  const s = state.data;
  const nothing = s.pacmanExtra.length === 0 && s.foreignExtra.length === 0 && s.flatpakExtra.length === 0;
  // O `adopt` só pergunta pacman e Flatpak; os de fora dos repositórios ele só informa.
  const canAdopt = s.pacmanExtra.length > 0 || s.flatpakExtra.length > 0;
  return (
    <section>
      <h1>Sugestões</h1>
      <div data-testid="suggest-pacman">
        <h2>{`Pacman (${s.pacmanExtra.length})`}</h2>
        <NameList items={s.pacmanExtra} testId="suggest-pacman-item" />
      </div>
      {s.foreignExtra.length > 0 && (
        <div data-testid="suggest-foreign">
          <h2>{`De fora dos repositórios (AUR ou locais), o \`apply\` não instala (${s.foreignExtra.length})`}</h2>
          <NameList items={s.foreignExtra} testId="suggest-foreign-item" />
        </div>
      )}
      <div data-testid="suggest-flatpak">
        <h2>{s.flatpakInstalled ? `Flatpak (${s.flatpakExtra.length})` : "Flatpak não instalado"}</h2>
        {!s.flatpakInstalled && <p>Os apps Flatpak não foram conferidos.</p>}
        <NameList items={s.flatpakExtra} testId="suggest-flatpak-item" />
      </div>
      {nothing && (
        <p data-testid="suggest-nada">Nada fora do preset: tudo o que foi instalado de propósito já está nele.</p>
      )}
      {s.ignored.length > 0 && (
        <>
          <p data-testid="suggest-ignorados" className="detail">
            {`${s.ignored.length} ${s.ignored.length === 1 ? "ignorado" : "ignorados"} pelo config. Para ver todos, use \`nodusctl preset suggest --all\` no terminal.`}
          </p>
          <ul className="repos">
            {s.ignored.map((name, i) => (
              <li key={i} data-testid="suggest-ignorado">
                <strong>{name}</strong>
                {/* O nome é o que a CLI acabou de listar em `ignored`; o Rust o confere de novo antes de abrir o terminal (ADR 0028). */}
                <TerminalAction
                  prefix="suggest-voltar"
                  buttonId="suggest-voltar"
                  label="Voltar a sugerir no terminal"
                  run={() => runAction("preset_unignore", name)}
                  onRefresh={onRefresh}
                />
              </li>
            ))}
          </ul>
        </>
      )}
      {canAdopt && <SuggestAction onRefresh={onRefresh} />}
      <p data-testid="suggest-nota" className="detail">
        Esta janela não adota nada e nada foi alterado: o botão abre um terminal, e lá o `nodusctl preset adopt` pergunta item a item.
      </p>
    </section>
  );
}

function MachineStatusView({ m }: { m: MachineStatus }) {
  const lists = [
    { label: "Pacman", list: m.pacman },
    { label: "Flatpak", list: m.flatpak },
  ];
  // "Não comparável" não é diferença: a máquina não tem a capacidade, então a lista não conta nem contra nem a favor.
  const inSync = lists.every(({ list }) => list.kind === "not_comparable" || (list.missing.length === 0 && list.extra.length === 0));
  const notComparable = lists.some(({ list }) => list.kind === "not_comparable");
  const snippet = exceptionSnippet(m.machine, m.exceptions);
  return (
    <div data-testid="status-maquina">
      <h2>{`${m.machine} (${m.os.name}${m.os.version ? ` ${m.os.version}` : ""})`}</h2>
      {inSync && <p data-testid="status-em-dia">{notComparable ? "em dia nas listas comparadas" : "em dia com o preset"}</p>}
      {lists.map(({ label, list }) =>
        list.kind === "not_comparable" ? (
          <p key={label} data-testid="status-nao-comparavel">{`${label}: não comparável, ${list.lacks.join(", ")} não tem ${label}`}</p>
        ) : (
          <div key={label}>
            <h3>{`${label}: ${list.inSync} em dia`}</h3>
            {list.missing.length > 0 && (
              <div data-testid="status-faltam">
                <h4>{`No preset e não instalado de propósito (${list.missing.length})`}</h4>
                <NameList items={list.missing} testId="status-faltam-item" />
              </div>
            )}
            {list.extra.length > 0 && (
              <div data-testid="status-sobram">
                <h4>{`Instalado de propósito e fora do preset (${list.extra.length})`}</h4>
                <NameList items={list.extra} testId="status-sobram-item" />
              </div>
            )}
          </div>
        ),
      )}
      {snippet && (
        <div data-testid="status-excecao">
          <p data-testid="status-excecao-intro">{snippet.intro}</p>
          <pre data-testid="status-excecao-trecho">{snippet.body}</pre>
        </div>
      )}
    </div>
  );
}

function StatusScreen() {
  const state = useLoad("preset_status", parsePresetStatus);

  if (state.status === "loading") return <p>Lendo o preset e os snapshots…</p>;
  if (state.status === "error") return <ErrorView {...state} what="o status do preset" />;

  const { machines, unreadable } = state.data;
  return (
    <section>
      <h1>Status do preset</h1>
      {machines.length === 0 && unreadable.length === 0 && (
        <p data-testid="status-vazio">Nenhum snapshot encontrado. Rode `nodusctl snapshot` em cada máquina e traga os arquivos pelo git.</p>
      )}
      {machines.map((m, i) => (
        <MachineStatusView key={i} m={m} />
      ))}
      {unreadable.map((u, i) => (
        <p key={i} data-testid="status-ilegivel" className="detail">{`Aviso: não consegui ler o snapshot ${u.label}: ${u.reason}`}</p>
      ))}
      <p data-testid="status-nota" className="detail">
        Só leitura: nada foi alterado. "Não instalado de propósito" inclui o que veio só como dependência, porque o snapshot guarda `pacman -Qe`.
      </p>
    </section>
  );
}

const DOTFILE_STATE_LABEL: Record<DotfileState, string> = { linked: "ligado", file: "arquivo", missing: "ausente", other: "outro" };

/** `null` = o caminho não está na lista daquela máquina (diferente de "ausente": está na lista e não existe). */
function dotfileStateLabel(state: DotfileState | null): string {
  return state === null ? "fora da lista" : DOTFILE_STATE_LABEL[state];
}

function osLabel(os: OsInfo): string {
  return os.version ? `${os.name} ${os.version}` : os.name;
}

/** "Não comparável" não é diferença: cita quem não tem a capacidade (uma ou duas máquinas). */
function lacksText(lacks: string[], one: string, many: string): string {
  return `${lacks.join(" e ")} ${lacks.length === 1 ? one : many}`;
}

function ListCompareView({ label, a, b, list }: { label: string; a: string; b: string; list: ListComparison }) {
  if (list.kind === "not_comparable") {
    return (
      <p data-testid="compare-nao-comparavel">{`${label}: não comparável, ${lacksText(list.lacks, `não tem ${label}`, `não têm ${label}`)}`}</p>
    );
  }
  return (
    <div data-testid={`compare-${label.toLowerCase()}`}>
      <h3>{`${label}: ${list.common} em comum`}</h3>
      {[
        { who: a, items: list.onlyA },
        { who: b, items: list.onlyB },
      ].map(({ who, items }, i) =>
        items.length === 0 ? null : (
          // Dobrado: a lista pode ter 150 itens.
          <details key={i} data-testid="compare-so-em">
            <summary>{`só em ${who} (${items.length})`}</summary>
            <NameList items={items} testId="compare-so-em-item" />
          </details>
        ),
      )}
    </div>
  );
}

function DotfilesCompareView({ a, b, dotfiles }: { a: string; b: string; dotfiles: DotfilesComparison }) {
  if (dotfiles.kind === "not_comparable") {
    return (
      <p data-testid="compare-nao-comparavel">{`Dotfiles: não comparável, ${lacksText(dotfiles.lacks, "não registrou", "não registraram")} dotfiles (snapshot v1; rode \`nodusctl snapshot\` de novo)`}</p>
    );
  }
  // Como na CLI: duas listas vazias não dão seção.
  if (dotfiles.differ.length === 0 && dotfiles.same === 0) return null;
  return (
    <div data-testid="compare-dotfiles">
      <h3>{`Dotfiles: ${dotfiles.same} em comum`}</h3>
      {dotfiles.differ.length > 0 && (
        <>
          <h4>{`Diferem (${dotfiles.differ.length})`}</h4>
          <ul className="repos">
            {dotfiles.differ.map((d, i) => (
              <li key={i} data-testid="compare-dotfile-difere">{`${d.path}: ${a} ${dotfileStateLabel(d.a)}, ${b} ${dotfileStateLabel(d.b)}`}</li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

function hasDifferences(c: Comparison): boolean {
  const listDiffers = (l: ListComparison) => l.kind === "compared" && (l.onlyA.length > 0 || l.onlyB.length > 0);
  return c.os !== null || listDiffers(c.pacman) || listDiffers(c.flatpak) || (c.dotfiles.kind === "compared" && c.dotfiles.differ.length > 0);
}

function ComparisonView({ c }: { c: Comparison }) {
  const notComparable = [c.pacman, c.flatpak, c.dotfiles].some((l) => l.kind === "not_comparable");
  return (
    <div data-testid="compare-par">
      <h2>{`${c.a} × ${c.b}`}</h2>
      {c.os && (
        <p data-testid="compare-so-diferente" className="detail">{`Aviso: sistemas diferentes: ${c.a} é ${osLabel(c.os.a)}, ${c.b} é ${osLabel(c.os.b)}`}</p>
      )}
      <ListCompareView label="Pacman" a={c.a} b={c.b} list={c.pacman} />
      <ListCompareView label="Flatpak" a={c.a} b={c.b} list={c.flatpak} />
      <DotfilesCompareView a={c.a} b={c.b} dotfiles={c.dotfiles} />
      {!hasDifferences(c) && (
        <p data-testid="compare-sem-divergencias">{notComparable ? "Sem divergências nas listas comparadas." : "Sem divergências."}</p>
      )}
    </div>
  );
}

function CompareScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("compare_all", parseCompare);

  if (state.status === "loading") return <p>Lendo os snapshots…</p>;
  if (state.status === "error") return <ErrorView {...state} what="a comparação dos snapshots" />;

  const { comparisons, unreadable } = state.data;
  return (
    <section>
      <h1>Comparar máquinas</h1>
      {/* Sem argumento da tela: o rótulo é o hostname, decidido pela CLI. O `snapshot` não pergunta nada (sem `confirmWhat`), e o
          botão fica à vista também sem pares: é justamente quando falta gravar. */}
      <TerminalAction
        prefix="compare-gravar"
        buttonId="compare-gravar"
        label="Gravar snapshot no terminal"
        run={() => runAction("snapshot")}
        onRefresh={onRefresh}
      />
      {comparisons.length === 0 && (
        <p data-testid="compare-vazio">
          Nenhum par para comparar: são precisos pelo menos dois snapshots legíveis. Rode `nodusctl snapshot` em cada máquina e traga os arquivos pelo git.
        </p>
      )}
      {comparisons.map((c, i) => (
        <ComparisonView key={i} c={c} />
      ))}
      {unreadable.map((u, i) => (
        <p key={i} data-testid="compare-ilegivel" className="detail">{`Aviso: não consegui ler o snapshot ${u.label}: ${u.reason}`}</p>
      ))}
      <p data-testid="compare-nota" className="detail">
        Só leitura: nada foi alterado. O snapshot guarda `pacman -Qe`, então "só em" inclui o que veio só como dependência.
      </p>
    </section>
  );
}

/**
 * A aba Saúde (ADR 0035 e 0036): só leitura, carrega ao abrir (o `health` é local, sem rede). Cada achado diz o que o faz sumir;
 * a interface não executa nenhum desses comandos (ADR 0027 não ganha ação nova). Nomes e caminhos vêm do sistema: só texto.
 */
function HealthScreen({ onRefresh }: { onRefresh: () => void }) {
  const state = useLoad("health", parseHealth);
  if (state.status === "loading") return <p>Lendo a saúde…</p>;
  if (state.status === "error") return <ErrorView {...state} what="a saúde" />;
  return <HealthResult health={state.data} onRefresh={onRefresh} />;
}

function HealthResult({ health, onRefresh }: { health: Health; onRefresh: () => void }) {
  const { failedUnits, kernel, orphans, config } = health;
  return (
    <section data-testid="health-resultado">
      <h1>Saúde</h1>
      <p data-testid="health-nota" className="detail">
        Só leitura: nada foi alterado, e esta tela não executa nenhum dos comandos citados: eles são para você rodar no terminal.
      </p>
      <button type="button" data-testid="health-verificar-de-novo" onClick={onRefresh}>
        Verificar de novo
      </button>

      <h2>Reinicialização</h2>
      <div data-testid="health-kernel">
        {kernel.status === "needed" ? (
          <>
            <p>{`Pendente: kernel em uso ${kernel.running}; instalado: ${kernel.installed.join(", ")}.`}</p>
            <p className="detail">O pacote do kernel foi atualizado e o antigo ainda está em uso: reinicie para carregar o novo.</p>
          </>
        ) : kernel.status === "not-needed" ? (
          <p>Não é preciso reiniciar.</p>
        ) : (
          <p>Não deu para decidir (sem pasta de módulos legível em /usr/lib/modules ou nome de kernel fora do padrão).</p>
        )}
      </div>

      <h2>{failedUnits === null || failedUnits.length === 0 ? "Serviços" : `Serviços falhos (${failedUnits.length})`}</h2>
      <div data-testid="health-servicos">
        {failedUnits === null ? (
          <p>{"`systemctl` não encontrado neste sistema (sem systemd)."}</p>
        ) : failedUnits.length === 0 ? (
          <p>Nenhum serviço falho.</p>
        ) : (
          <>
            <ul className="repos">
              {failedUnits.map((unit, i) => (
                <li key={i} data-testid="health-unidade">
                  <strong>{unit.name}</strong>
                  {` (${unit.sub})`}
                </li>
              ))}
            </ul>
            <p className="detail">
              {
                "Veja o motivo com `systemctl status <unidade>`; depois de corrigir, `systemctl reset-failed <unidade>` limpa a marca."
              }
            </p>
          </>
        )}
      </div>

      <h2>{orphans.length === 0 ? "Pacotes órfãos" : `Pacotes órfãos (${orphans.length})`}</h2>
      <div data-testid="health-orfaos">
        {orphans.length === 0 ? (
          <p>Nenhum pacote órfão.</p>
        ) : (
          <>
            <ul className="repos">
              {orphans.map((name, i) => (
                <li key={i} data-testid="health-orfao">
                  <strong>{name}</strong>
                </li>
              ))}
            </ul>
            <p className="detail">
              {
                "Dependências que nenhum pacote exige mais; talvez você ainda as queira. Veja com `pacman -Qi <pacote>`. Esta tela não remove nada."
              }
            </p>
          </>
        )}
      </div>

      <h2>{config.files.length === 0 ? "Arquivos .pacnew/.pacsave" : `Arquivos .pacnew/.pacsave (${config.files.length})`}</h2>
      <div data-testid="health-config">
        {config.files.length === 0 ? (
          <p>{config.unreadableDirs === 0 ? "Nenhum .pacnew/.pacsave." : "Nenhum .pacnew/.pacsave encontrado."}</p>
        ) : (
          <>
            <ul className="repos">
              {config.files.map((file, i) => (
                <li key={i} data-testid="health-config-arquivo">
                  <strong>{file.path}</strong>
                  {` (.${file.kind})`}
                </li>
              ))}
            </ul>
            {config.files.some((f) => f.kind === "pacnew") && (
              <p className="detail" data-testid="health-dica-pacnew">
                {
                  ".pacnew: o pacote trouxe uma versão nova de um arquivo que você alterou; compare com o seu (`pacdiff`, do pacman-contrib, se instalado, ou `diff`) e apague o .pacnew ao terminar."
                }
              </p>
            )}
            {config.files.some((f) => f.kind === "pacsave") && (
              <p className="detail" data-testid="health-dica-pacsave">
                .pacsave: sobra da configuração de um pacote removido; apague se não precisar mais.
              </p>
            )}
          </>
        )}
        {config.unreadableDirs > 0 && (
          <p className="detail" data-testid="health-config-puladas">
            {`${config.unreadableDirs} local(is) não foram varridos (pasta de /etc sem permissão de leitura ou funda demais; banco do pacman ou pasta de backup que não deu para ler); só o root lê o que não tem permissão: \`sudo nodusctl health\` os inclui.`}
          </p>
        )}
      </div>
    </section>
  );
}

type Tab = "inventory" | "repos" | "dotfiles" | "updates" | "health" | "workspace" | "history" | "preset" | "suggest" | "status" | "compare";

const TABS: { id: Tab; label: string }[] = [
  { id: "inventory", label: "Inventário" },
  { id: "repos", label: "Repositórios" },
  { id: "dotfiles", label: "Dotfiles" },
  { id: "updates", label: "Atualizações" },
  { id: "health", label: "Saúde" },
  { id: "workspace", label: "Workspace" },
  { id: "history", label: "Histórico" },
  { id: "preset", label: "Preset" },
  { id: "suggest", label: "Sugestões" },
  { id: "status", label: "Status" },
  { id: "compare", label: "Compare" },
];

export default function App() {
  const [tab, setTab] = useState<Tab>("inventory");
  // Muda para remontar a aba Preset e reler o plano (depois de a CLI instalar algo no terminal).
  const [presetKey, setPresetKey] = useState(0);
  // O mesmo para o Histórico (depois de a CLI desfazer algo no terminal).
  const [historyKey, setHistoryKey] = useState(0);
  // E para as Sugestões (depois de a CLI adotar algo no terminal).
  const [suggestKey, setSuggestKey] = useState(0);
  // E para o Workspace (depois de a CLI esquecer a escolha no terminal).
  const [workspaceKey, setWorkspaceKey] = useState(0);
  // E para os Dotfiles (depois de a CLI adotar um arquivo no terminal).
  const [dotfilesKey, setDotfilesKey] = useState(0);
  // E para os Repositórios (depois de a CLI sincronizar no terminal).
  const [reposKey, setReposKey] = useState(0);
  // E para o Compare (depois de a CLI gravar o snapshot no terminal).
  const [compareKey, setCompareKey] = useState(0);
  // E para a Saúde ("Verificar de novo": o `health` é de leitura, então só relê).
  const [healthKey, setHealthKey] = useState(0);
  return (
    <main>
      <nav className="tabs">
        {TABS.map(({ id, label }) => (
          <button key={id} type="button" data-testid={`tab-${id}`} aria-current={tab === id} onClick={() => setTab(id)}>
            {label}
          </button>
        ))}
      </nav>
      {tab === "inventory" && <InventoryScreen />}
      {tab === "repos" && <ReposScreen key={reposKey} onRefresh={() => setReposKey((k) => k + 1)} />}
      {tab === "dotfiles" && <DotfilesScreen key={dotfilesKey} onRefresh={() => setDotfilesKey((k) => k + 1)} />}
      {/* Montada o tempo todo e só escondida fora da aba: a trava do 2º terminal vive no estado dela, e desmontar (como as outras abas) a
          zeraria com o `-Syu` ainda rodando. É inofensivo porque a tela é sob demanda: montar não lê nada. Custo: a lista fica como estava
          ao voltar à aba (o "Lido às HH:MM" do resultado diz de quando ela é), e trocar de aba deixou de destravar o botão (há o "liberar"). */}
      <div hidden={tab !== "updates"}>
        <UpdatesScreen />
      </div>
      {tab === "health" && <HealthScreen key={healthKey} onRefresh={() => setHealthKey((k) => k + 1)} />}
      {tab === "workspace" && <WorkspaceScreen key={workspaceKey} onRefresh={() => setWorkspaceKey((k) => k + 1)} />}
      {tab === "history" && <HistoryScreen key={historyKey} onRefresh={() => setHistoryKey((k) => k + 1)} />}
      {tab === "preset" && <PresetScreen key={presetKey} onRefresh={() => setPresetKey((k) => k + 1)} />}
      {tab === "suggest" && <SuggestScreen key={suggestKey} onRefresh={() => setSuggestKey((k) => k + 1)} />}
      {tab === "status" && <StatusScreen />}
      {tab === "compare" && <CompareScreen key={compareKey} onRefresh={() => setCompareKey((k) => k + 1)} />}
    </main>
  );
}
