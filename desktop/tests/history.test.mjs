// O contrato do `nodusctl history --json` visto pela GUI (ADR 0026): array na raiz, parsing estrito, `action`, `manager` e
// `result.status` só os valores conhecidos (outro valor quer dizer que o contrato mudou). A fixture é inventada. Formato:
// `crates/nodus-core/src/history.rs` (`HistoryEntry`). O número da entrada (a partir de 1) é a posição no array.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { canUndo, formatCommand, formatUtc, hasPackageEntry, hasUpdateEntry, MAX_UPDATE_NAMES, parseHistory } from "../src/lib/history.ts";

const fixture = () => JSON.parse(readFileSync(new URL("./fixtures/history.json", import.meta.url), "utf8"));
const parse = (value) => parseHistory(typeof value === "string" ? value : JSON.stringify(value));
const rejects = (value) => assert.throws(() => parse(value), { name: "HistoryError" });

test("histórico válido: ação, gerenciador, resultado, reversão e pasta-fonte", () => {
  const h = parse(fixture());
  assert.deepEqual(h.map((e) => e.action), ["install", "install", "remove", "adopt", "link"]);
  assert.deepEqual(h.map((e) => e.manager), ["pacman", "flatpak", "pacman", "dotfiles", "dotfiles"]);
  assert.deepEqual(h[0].requested, ["sl", "tree"]);
  assert.deepEqual(h[0].command.slice(0, 2), ["sudo", "pacman"]);
  assert.deepEqual(h[0].result, { status: "ok" });
  assert.deepEqual(h[1].result, { status: "failed", code: 1 });
  assert.deepEqual(h[3].result, { status: "ok" });
  assert.equal(h[2].undoes, 1);
  assert.equal(h[0].undoes, null, "ausente é null");
  assert.equal(h[3].dir, "/home/exemplo/dotfiles");
  assert.equal(h[0].dir, null);
  assert.equal(h[0].atUnix, 1700000000);
});

test("lista vazia é válida", () => {
  assert.deepEqual(parse([]), []);
});

test("campos desconhecidos são ignorados", () => {
  const data = fixture();
  data[0].novo = 1;
  assert.equal(parse(data)[0].action, "install");
});

test("`action`, `manager` e `result.status` desconhecidos são erro (o contrato mudou)", () => {
  for (const [campo, valor] of [["action", "purge"], ["action", null], ["manager", "aur"], ["manager", ""]]) {
    const data = fixture();
    data[0][campo] = valor;
    assert.throws(() => parse(data), (e) => e.name === "HistoryError" && e.message.includes(campo), `${campo}=${valor}`);
  }
  const data = fixture();
  data[0].result = { status: "pending" };
  assert.throws(() => parse(data), (e) => e.name === "HistoryError" && e.message.includes("status"));
});

test("`failed` exige `code` (número inteiro ou null)", () => {
  const data = fixture();
  data[1].result = { status: "failed", code: null };
  assert.deepEqual(parse(data)[1].result, { status: "failed", code: null });
  for (const valor of ["1", 1.5, undefined]) {
    const data = fixture();
    data[1].result = valor === undefined ? { status: "failed" } : { status: "failed", code: valor };
    rejects(data);
  }
});

test("`at_unix` e `undoes` precisam ser contagens (inteiro, não negativo)", () => {
  for (const valor of [-1, 1.5, "1", null]) {
    const data = fixture();
    data[0].at_unix = valor;
    rejects(data);
  }
  for (const valor of [-1, 1.5, "1"]) {
    const data = fixture();
    data[2].undoes = valor;
    rejects(data);
  }
});

test("campo ausente ou de tipo errado é erro", () => {
  for (const campo of ["version", "at_unix", "command", "requested", "installed", "still_missing", "result", "action", "manager"]) {
    const data = fixture();
    delete data[0][campo];
    rejects(data);
  }
  const comandoComNumero = fixture();
  comandoComNumero[0].command = ["sudo", 1];
  rejects(comandoComNumero);
  const dirNumero = fixture();
  dirNumero[3].dir = 7;
  rejects(dirNumero);
});

test("raiz que não é lista, ou texto que não é JSON, é erro", () => {
  rejects({});
  rejects("null");
  rejects("isto não é json");
});

test("formatUtc: mesma forma do `nodusctl history` (UTC, sem fuso local)", () => {
  assert.equal(formatUtc(1700000000), "2023-11-14 22:13:20 UTC");
  assert.equal(formatUtc(0), "1970-01-01 00:00:00 UTC");
});

// `canUndo` só decide mostrar o botão; quem recusa de verdade é a CLI. Entradas mínimas inventadas.
const entry = (over) => ({
  version: 3,
  atUnix: 1700000000,
  command: ["flatpak", "install", "--user", "--", "flathub", "org.exemplo.App"],
  requested: ["org.exemplo.App"],
  installed: ["org.exemplo.App"],
  stillMissing: [],
  result: { status: "ok" },
  action: "install",
  undoes: null,
  manager: "flatpak",
  dir: null,
  ...over,
});
const flatpakRemove = (undoes, result = { status: "ok" }) =>
  entry({ action: "remove", undoes, result, installed: [], command: ["flatpak", "uninstall", "--user", "--", "org.exemplo.App"] });

test("canUndo: instalação Flatpak ainda não desfeita tem o botão", () => {
  assert.equal(canUndo([entry({})], 1), true);
  assert.equal(canUndo([entry({ result: { status: "failed", code: 1 } })], 1), true, "como no pacman: a CLI é quem recusa");
});

test("canUndo: Flatpak já desfeito com sucesso perde o botão; reversão que falhou deixa tentar de novo", () => {
  assert.equal(canUndo([entry({}), flatpakRemove(1)], 1), false);
  assert.equal(canUndo([entry({}), flatpakRemove(1, { status: "failed", code: 1 })], 1), true);
});

// `repos sync` (ADR 0034, v5): `action = sync`, `manager = repos`, `dir` é o repositório, `requested` o commit de antes e `installed` o de depois.
const syncJson = (over = {}) => ({
  version: 5,
  at_unix: 1700000200,
  command: ["git", "-C", "/home/exemplo/ws/repo", "-c", "submodule.recurse=false", "-c", "merge.verifySignatures=false", "merge", "--ff-only", "--no-edit", "--no-verify-signatures", "@{u}"],
  requested: ["1a2b3c4"],
  installed: ["def5678"],
  still_missing: [],
  result: { status: "ok" },
  action: "sync",
  manager: "repos",
  dir: "/home/exemplo/ws/repo",
  ...over,
});

test("linha v5 de `repos sync`: ação, gerenciador e repositório são lidos", () => {
  const data = fixture();
  data.push(syncJson());
  const e = parse(data)[5];
  assert.equal(e.action, "sync");
  assert.equal(e.manager, "repos");
  assert.equal(e.version, 5);
  assert.equal(e.dir, "/home/exemplo/ws/repo");
  assert.deepEqual(e.requested, ["1a2b3c4"]);
  assert.deepEqual(e.installed, ["def5678"]);
  assert.equal(e.undoes, null);
});

test("`sync` e `repos` isolados continuam sendo valores desconhecidos de outro campo", () => {
  // O parser aceita os valores novos, mas não vira permissivo: o resto segue estrito.
  for (const [campo, valor] of [["action", "syncs"], ["manager", "repo"], ["manager", "Repos"], ["action", "SYNC"]]) {
    const data = fixture();
    data.push(syncJson({ [campo]: valor }));
    assert.throws(() => parse(data), (e) => e.name === "HistoryError" && e.message.includes(campo), `${campo}=${valor}`);
  }
});

test("canUndo: o avanço de repositório nunca tem o botão (a CLI recusa: não há desfazer)", () => {
  const entries = parse([syncJson()]);
  assert.equal(canUndo(entries, 1), false);
  assert.equal(canUndo(parse([syncJson({ result: { status: "failed", code: 1 } })]), 1), false);
});

// `updates apply` (ADR 0037, v6): `action = update`, `manager` pacman ou flatpak, `requested` o plano de antes, sem `dir` nem `undoes`.
const updateJson = (over = {}) => ({
  version: 6,
  at_unix: 1700000300,
  command: ["sudo", "pacman", "-Syu"],
  requested: ["bash", "linux"],
  installed: [],
  still_missing: [],
  result: { status: "ok" },
  action: "update",
  manager: "pacman",
  ...over,
});

test("linha v6 de `updates apply`: ação, gerenciador e plano são lidos", () => {
  const data = fixture();
  data.push(updateJson());
  const e = parse(data)[5];
  assert.equal(e.action, "update");
  assert.equal(e.manager, "pacman");
  assert.equal(e.version, 6);
  assert.deepEqual(e.requested, ["bash", "linux"]);
  assert.deepEqual(e.installed, []);
  assert.equal(e.dir, null);
  assert.equal(e.undoes, null);
  const flatpak = parse([updateJson({ manager: "flatpak", command: ["flatpak", "update"], requested: ["org.example.App"] })])[0];
  assert.equal(flatpak.manager, "flatpak");
  assert.equal(parse([updateJson({ result: { status: "failed", code: 1 } })])[0].result.code, 1);
});

test("`update` isolado não vira permissivo: variações do valor continuam erro de `action`", () => {
  for (const valor of ["updates", "UPDATE", "upgrade", "Update"]) {
    const data = fixture();
    data.push(updateJson({ action: valor }));
    assert.throws(() => parse(data), (e) => e.name === "HistoryError" && e.message.includes("action"), `action=${valor}`);
  }
});

test("canUndo: a atualização do sistema nunca tem o botão (pacman nem Flatpak; ok ou falha)", () => {
  assert.equal(parse([updateJson()]).length, 1, "premissa: a linha v6 é aceita");
  for (const over of [
    {},
    { result: { status: "failed", code: 1 } },
    { manager: "flatpak", command: ["flatpak", "update"], requested: ["org.example.App"] },
  ]) {
    assert.equal(canUndo(parse([updateJson(over)]), 1), false, JSON.stringify(over));
  }
});

test("hasPackageEntry ignora a atualização (o plano não é 'pedido'); hasUpdateEntry a acha em qualquer posição", () => {
  // O teto vive no núcleo Rust; a GUI repete o valor. Lê o `.rs` para não divergirem.
  const rust = readFileSync(new URL("../../crates/nodus-core/src/history.rs", import.meta.url), "utf8");
  const teto = /pub const MAX_UPDATE_NAMES: usize = (\d+);/.exec(rust);
  assert.notEqual(teto, null, "a constante do núcleo existe com esse formato");
  assert.equal(MAX_UPDATE_NAMES, Number(teto[1]), "o mesmo teto do núcleo (`MAX_UPDATE_NAMES`)");
  assert.equal(hasPackageEntry(parse([updateJson()])), false);
  assert.equal(hasPackageEntry(parse([updateJson({ manager: "flatpak" })])), false);
  assert.equal(hasUpdateEntry(parse([updateJson()])), true);
  const instalacao = JSON.parse(JSON.stringify(fixture()[0]));
  assert.equal(hasPackageEntry(parse([updateJson(), instalacao])), true, "com instalação junto a nota de pedidos vale");
  assert.equal(hasUpdateEntry(parse([instalacao, updateJson(), instalacao])), true);
  assert.equal(hasUpdateEntry(parse([instalacao])), false);
});

test("canUndo: a atualização não afeta o botão das outras entradas", () => {
  const entries = parse([JSON.parse(JSON.stringify(fixture()[0])), updateJson()]);
  assert.equal(canUndo(entries, 1), true);
  assert.equal(canUndo(entries, 2), false);
});

test("canUndo: o avanço não afeta o botão das outras entradas", () => {
  const entries = parse([JSON.parse(JSON.stringify(fixture()[0])), syncJson()]);
  assert.equal(canUndo(entries, 1), true);
  assert.equal(canUndo(entries, 2), false);
});

test("canUndo: reversão Flatpak nunca tem o botão; as outras regras seguem", () => {
  assert.equal(canUndo([entry({}), flatpakRemove(1)], 2), false);
  assert.equal(canUndo([entry({ manager: "pacman" })], 1), true);
  assert.equal(canUndo([entry({ manager: "dotfiles", action: "adopt" })], 1), true);
  assert.equal(canUndo([entry({ manager: "dotfiles", action: "remove", undoes: 1 })], 1), false);
  assert.equal(canUndo([entry({})], 2), false, "entrada inexistente");
  assert.equal(canUndo([entry({ action: "remove" })], 1), false, "remoção sem `undoes` não é instalação: sem botão");
  assert.equal(canUndo([entry({ manager: "pacman", action: "remove" })], 1), false);
});

// A nota "só os pacotes pedidos são registrados" só vale com ao menos uma entrada de pacote (pacman ou flatpak), como na CLI
// (`render_history`, PR #284). Procura em qualquer posição: pacote só na primeira, só no meio ou só na última.
const repos = (over) => entry({ manager: "repos", action: "sync", dir: "/home/exemplo/ws/repo", ...over });
const dotfile = (over) => entry({ manager: "dotfiles", action: "adopt", dir: "/home/exemplo/dotfiles", ...over });

test("hasPackageEntry: histórico só de repos sync ou só de dotfile não tem pacote", () => {
  assert.equal(hasPackageEntry([repos({})]), false);
  assert.equal(hasPackageEntry([dotfile({})]), false);
  assert.equal(hasPackageEntry([dotfile({}), repos({}), dotfile({ action: "link" })]), false);
  assert.equal(hasPackageEntry([dotfile({}), dotfile({ action: "remove", undoes: 1 })]), false, "desfazer de dotfile não é pacote");
});

test("hasPackageEntry: uma entrada pacman ou flatpak basta, em qualquer posição", () => {
  assert.equal(hasPackageEntry([entry({ manager: "pacman" })]), true);
  assert.equal(hasPackageEntry([entry({})]), true, "flatpak");
  assert.equal(hasPackageEntry([entry({ manager: "pacman" }), repos({})]), true, "pacote na frente");
  assert.equal(hasPackageEntry([repos({}), entry({ manager: "pacman" }), dotfile({})]), true, "pacote no meio");
  assert.equal(hasPackageEntry([repos({}), dotfile({}), entry({})]), true, "pacote no fim");
});

test("hasPackageEntry: o desfazer de pacote conta pelo manager, e a lista vazia não tem pacote", () => {
  assert.equal(hasPackageEntry([dotfile({}), flatpakRemove(1)]), true);
  assert.equal(hasPackageEntry([]), false);
});

test("formatCommand cita para o shell só quando precisa (mesma fixture do `display_command` do Rust)", () => {
  // O mesmo arquivo que o teste `display_command_confere_a_fixture_compartilhada_com_a_gui` do `actions.rs` lê: assim as duas
  // regras (a do Tauri e a da tela) não divergem sem o CI acusar.
  const casos = JSON.parse(readFileSync(new URL("./fixtures/display-command.json", import.meta.url), "utf8"));
  assert.ok(Array.isArray(casos) && casos.length > 0, "a fixture tem casos");
  const errados = casos
    .map((caso) => {
      assert.ok(Array.isArray(caso.parts) && caso.parts.every((parte) => typeof parte === "string"), `parts inválido: ${JSON.stringify(caso)}`);
      assert.equal(typeof caso.display, "string", `display inválido: ${JSON.stringify(caso)}`);
      return { ...caso, obtido: formatCommand(caso.parts) };
    })
    .filter((caso) => caso.obtido !== caso.display)
    .map((caso) => `${JSON.stringify(caso.parts)} => ${JSON.stringify(caso.obtido)} (esperado ${JSON.stringify(caso.display)})`);
  assert.deepEqual(errados, []);
});
