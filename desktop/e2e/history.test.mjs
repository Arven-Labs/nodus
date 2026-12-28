// A aba Histórico num navegador, com o backend de mentira (ADR 0026). Prova que a aba pede só `history` (nunca `history undo`),
// só depois de aberta, que lista do mais novo para o mais antigo mantendo o número que o `nodusctl history` usa, como cada ação,
// resultado e reversão aparecem, a nota de que o histórico registra só o pedido, o caso vazio, o erro e que dado hostil vira
// texto. Dados inventados.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { launchBrowser, openApp, serveDist } from "./harness.mjs";

const inventoryText = readFileSync(new URL("../tests/fixtures/inventory.json", import.meta.url), "utf8");
const historyText = readFileSync(new URL("../tests/fixtures/history.json", import.meta.url), "utf8");
const historyFixture = () => JSON.parse(historyText);
// argv que o `nodus-core` grava na linha v5 (`MERGE_ARGS`): os exemplos do e2e usam o argv real, que o `parse_line` aceita.
const comandoSync = ["git", "-C", "/home/exemplo/ws/repo", "-c", "submodule.recurse=false", "-c", "merge.verifySignatures=false", "merge", "--ff-only", "--no-edit", "--no-verify-signatures", "@{u}"];

let app;
let browser;
before(async () => {
  app = await serveDist();
  browser = await launchBrowser();
});
after(async () => {
  await browser?.close();
  await app?.stop();
});

const handlers = (history = historyText) => ({
  read_nodusctl: ({ command }) =>
    command === "inventory" ? inventoryText : command === "history" ? history : { __error: { kind: "not_allowed", message: command } },
});
const comandos = (calls) => calls.filter((c) => c.cmd === "read_nodusctl").map((c) => c.args.command);

async function abrirAba(page) {
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-history").click();
}

test("a aba Histórico só pede `history` depois de aberta, e nada que escreva", async () => {
  const { page, calls, errors, close } = await openApp(browser, app, { handlers: handlers() });
  await page.getByTestId("system").waitFor();
  assert.deepEqual(comandos(calls), ["inventory"]);
  await page.getByTestId("tab-history").click();
  await page.getByTestId("history-list").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "history"]);
  assert.deepEqual([...new Set(calls.map((c) => c.cmd))], ["read_nodusctl"]);
  assert.deepEqual(errors, []);
  await close();
});

test("lista do mais novo para o mais antigo, com o número da entrada no `nodusctl history`", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  assert.equal(await itens.count(), 5);
  assert.match(await itens.nth(0).innerText(), /#5\b/);
  assert.match(await itens.nth(4).innerText(), /#1\b/);
  await close();
});

test("cada ação tem o seu texto, com o que foi pedido e a data em UTC", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  const link = await itens.nth(0).innerText();
  assert.match(link, /dotfile ligado/i);
  assert.match(link, /\.exemplo/);
  assert.match(link, /\/home\/exemplo\/dotfiles/);
  assert.match(await itens.nth(1).innerText(), /dotfile adotado/i);
  const remocao = await itens.nth(2).innerText();
  assert.match(remocao, /remoção/i);
  assert.match(remocao, /desfez #1/);
  const flatpak = await itens.nth(3).innerText();
  assert.match(flatpak, /instalação/i);
  assert.match(flatpak, /flatpak/i);
  assert.match(flatpak, /org\.exemplo\.App/);
  const pacman = await itens.nth(4).innerText();
  assert.match(pacman, /sl, tree/);
  assert.match(pacman, /2023-11-14 22:13:20 UTC/);
  await close();
});

test("o avanço de repositório (`repos sync`) aparece com os dois commits, o repositório e sem botão de desfazer", async () => {
  const dados = historyFixture();
  dados.push({
    version: 5,
    at_unix: 1700000200,
    command: comandoSync,
    requested: ["1a2b3c4"],
    installed: ["def5678"],
    still_missing: [],
    result: { status: "ok" },
    action: "sync",
    manager: "repos",
    dir: "/home/exemplo/ws/repo",
  });
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  assert.equal(await itens.count(), 6);
  const sync = await itens.nth(0).innerText();
  assert.match(sync, /#6\b/);
  assert.match(sync, /repositório avançado/i);
  assert.match(sync, /1a2b3c4 -> def5678/);
  assert.match(sync, /\/home\/exemplo\/ws\/repo/);
  assert.doesNotMatch(sync, /pasta-fonte/, "o `dir` do sync é um repositório, não a pasta-fonte de dotfiles");
  assert.equal(await itens.nth(0).getByTestId("history-desfazer").count(), 0, "sem desfazer");
  assert.deepEqual(errors, []);
  await close();
});

test("a atualização do sistema (`updates apply`, v6) aparece com o plano, o resultado e o comando, e sem botão de desfazer", async () => {
  const dados = historyFixture();
  dados.push(
    {
      version: 6,
      at_unix: 1700000300,
      command: ["sudo", "pacman", "-Syu"],
      requested: ["bash", "linux"],
      installed: [],
      still_missing: [],
      result: { status: "ok" },
      action: "update",
      manager: "pacman",
    },
    {
      version: 6,
      at_unix: 1700000400,
      command: ["flatpak", "update"],
      requested: ["org.exemplo.App"],
      installed: [],
      still_missing: [],
      result: { status: "failed", code: 1 },
      action: "update",
      manager: "flatpak",
    },
  );
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  assert.equal(await itens.count(), 7);
  // Premissa: a lista tem botão de desfazer onde a CLI desfaz (a instalação Flatpak #2; a #1 já foi desfeita pela #3), senão a
  // ausência abaixo não prova nada.
  assert.equal(await itens.nth(5).getByTestId("history-desfazer").count(), 1, "premissa: a instalação #2 tem o botão");
  const flatpak = await itens.nth(0).innerText();
  assert.match(flatpak, /#7\b/);
  assert.match(flatpak, /atualização do sistema/i);
  assert.match(flatpak, /não concluiu \(código 1\)/);
  assert.match(flatpak, /org\.exemplo\.App/);
  assert.match(flatpak, /flatpak update/);
  const pacman = await itens.nth(1).innerText();
  assert.match(pacman, /#6\b/);
  assert.match(pacman, /atualização do sistema/i);
  assert.match(pacman, /bash, linux/);
  assert.match(pacman, /sudo pacman -Syu/);
  for (const texto of [flatpak, pacman]) {
    assert.doesNotMatch(texto, /pasta-fonte|repositório/i, "não é dotfile nem repositório");
  }
  assert.equal(await itens.nth(0).getByTestId("history-desfazer").count(), 0, "sem desfazer");
  assert.equal(await itens.nth(1).getByTestId("history-desfazer").count(), 0, "sem desfazer");
  assert.match(pacman, /plano \(nomes registrados, até 50\): bash, linux/);
  assert.doesNotMatch(pacman, /pode haver mais/, "2 nomes não chegam ao teto");
  // As duas notas: a dos pacotes pedidos (a fixture tem instalações) e a do plano da atualização.
  assert.match(await page.getByTestId("history-nota").innerText(), /só os pacotes pedidos/i);
  assert.match(await page.getByTestId("history-nota-update").innerText(), /registra o plano de antes \(até 50 nomes\), não o que o pacman instalou/);
  assert.deepEqual(errors, []);
  await close();
});

test("histórico só de atualização: a nota do plano aparece e a dos pacotes pedidos não; no teto o plano diz que pode haver mais", async () => {
  const nomes = (n) => Array.from({ length: n }, (_, i) => `pkg${i}`);
  const update = (requested) => ({
    version: 6,
    at_unix: 1700000300,
    command: ["sudo", "pacman", "-Syu"],
    requested,
    installed: [],
    still_missing: [],
    result: { status: "ok" },
    action: "update",
    manager: "pacman",
  });
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify([update(nomes(50)), update(nomes(49))])) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  assert.equal(await itens.count(), 2);
  assert.equal(await page.getByTestId("history-nota").count(), 0, "o plano de uma atualização não é 'pedido'");
  assert.equal(await page.getByTestId("history-nota-update").count(), 1);
  assert.match(await itens.nth(1).innerText(), /pkg49 \(pode haver mais\)/, "#1 tem 50 nomes");
  assert.doesNotMatch(await itens.nth(0).innerText(), /pode haver mais/, "#2 tem 49 nomes");
  assert.deepEqual(errors, []);
  await close();
});

test("resultado: ok, não concluiu com código e não concluiu sem código", async () => {
  const dados = historyFixture();
  dados.push({
    version: 3,
    at_unix: 1700018000,
    command: ["sudo", "pacman", "-S", "--needed", "--", "sl"],
    requested: ["sl"],
    installed: [],
    still_missing: ["sl"],
    result: { status: "failed", code: null },
    action: "install",
    manager: "pacman",
  });
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const itens = page.getByTestId("history-entry");
  assert.equal(await itens.count(), 6);
  assert.match(await itens.nth(5).innerText(), /\bok\b/);
  assert.match(await itens.nth(4).innerText(), /não concluiu \(código 1\)/);
  const semCodigo = await itens.nth(0).innerText();
  assert.match(semCodigo, /#6\b/);
  assert.match(semCodigo, /não concluiu/);
  assert.doesNotMatch(semCodigo, /código/);
  await close();
});

test("uma reversão que não concluiu diz 'reversão de', e não 'desfez'", async () => {
  const dados = historyFixture();
  dados.push({
    version: 3,
    at_unix: 1700018000,
    command: ["sudo", "pacman", "-Rs", "--", "sl"],
    requested: ["sl"],
    installed: ["sl"],
    still_missing: [],
    result: { status: "failed", code: 1 },
    action: "remove",
    undoes: 1,
    manager: "pacman",
  });
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const reversao = await page.getByTestId("history-entry").nth(0).innerText();
  assert.match(reversao, /#6\b/);
  assert.match(reversao, /reversão de #1\b/);
  assert.doesNotMatch(reversao, /desfez/);
  await close();
});

test("uma reversão que não concluiu e não tem código também diz 'reversão de'", async () => {
  const dados = historyFixture();
  dados.push({
    version: 3,
    at_unix: 1700018000,
    command: ["sudo", "pacman", "-Rs", "--", "sl"],
    requested: ["sl"],
    installed: ["sl"],
    still_missing: [],
    result: { status: "failed", code: null },
    action: "remove",
    undoes: 1,
    manager: "pacman",
  });
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const reversao = await page.getByTestId("history-entry").nth(0).innerText();
  assert.match(reversao, /#6\b/);
  assert.match(reversao, /reversão de #1\b/);
  assert.doesNotMatch(reversao, /desfez|código/);
  await close();
});

test("mostra o comando exato que foi executado, como texto", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  assert.match(await page.getByTestId("history-entry").nth(4).innerText(), /sudo pacman -S --needed -- sl tree/);
  await close();
});

test("a nota diz que o histórico registra só o pedido, não as dependências", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("history-nota").waitFor();
  assert.match(await page.getByTestId("history-nota").innerText(), /só os pacotes pedidos/i);
  await close();
});

// Entradas mínimas (snake_case, como o `nodusctl history --json`): um avanço de repositório, uma adoção de dotfile e um pacote.
const entradaRepos = {
  version: 5,
  at_unix: 1700000200,
  command: comandoSync,
  requested: ["1a2b3c4"],
  installed: ["def5678"],
  still_missing: [],
  result: { status: "ok" },
  action: "sync",
  manager: "repos",
  dir: "/home/exemplo/ws/repo",
};
const entradaDotfile = {
  version: 4,
  at_unix: 1700000100,
  command: ["nodusctl", "dotfiles", "adopt", "--", ".bashrc"],
  requested: [".bashrc"],
  installed: [".bashrc"],
  still_missing: [],
  result: { status: "ok" },
  action: "adopt",
  manager: "dotfiles",
  dir: "/home/exemplo/dotfiles",
};
const entradaPacote = {
  version: 3,
  at_unix: 1700000000,
  command: ["sudo", "pacman", "-S", "--needed", "--", "sl"],
  requested: ["sl"],
  installed: ["sl"],
  still_missing: [],
  result: { status: "ok" },
  action: "install",
  manager: "pacman",
  undoes: null,
  dir: null,
};

test("histórico só de repos sync e dotfile: a lista aparece e a nota de pacotes não", async () => {
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify([entradaDotfile, entradaRepos])) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  assert.equal(await page.getByTestId("history-entry").count(), 2);
  assert.equal(await page.getByTestId("history-nota").count(), 0, "a nota fala de pacotes e não se aplica a esse histórico");
  assert.deepEqual(errors, []);
  await close();
});

test("histórico com um pacote entre repos sync e dotfile: a nota aparece", async () => {
  const dados = [entradaRepos, entradaPacote, entradaDotfile];
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  assert.equal(await page.getByTestId("history-entry").count(), 3);
  assert.match(await page.getByTestId("history-nota").innerText(), /só os pacotes pedidos/i);
  await close();
});

test("histórico vazio: mensagem própria, sem lista", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers("[]") });
  await abrirAba(page);
  await page.getByTestId("history-vazio").waitFor();
  assert.match(await page.getByTestId("history-vazio").innerText(), /nenhuma execução registrada/i);
  assert.equal(await page.getByTestId("history-list").count(), 0);
  await close();
});

test("erro do backend aparece como erro, e as outras abas continuam", async () => {
  const h = {
    read_nodusctl: ({ command }) =>
      command === "inventory" ? inventoryText : { __error: { kind: "failed", message: "linha 3 do histórico: versão não suportada" } },
  };
  const { page, errors, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.getByTestId("erro").waitFor();
  assert.match(await page.getByTestId("erro").innerText(), /versão não suportada/);
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("system").waitFor();
  assert.deepEqual(errors, []);
  await close();
});

test("JSON inesperado: erro visível com o campo", async () => {
  const quebrado = historyFixture();
  quebrado[0].action = "purge";
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(quebrado)) });
  await abrirAba(page);
  await page.getByTestId("erro").waitFor();
  assert.match(await page.getByTestId("erro").innerText(), /action/);
  assert.deepEqual(errors, []);
  await close();
});

test("o comando do histórico cita para o shell caminho com espaço, `;`, `|` e aspas, como texto", async () => {
  const dados = historyFixture();
  dados.push({
    version: 4,
    at_unix: 1700018000,
    command: ["nodusctl", "dotfiles", "adopt", "--", "meus docs/a;b|c'd"],
    requested: ["meus docs/a;b|c'd"],
    installed: ["meus docs/a;b|c'd"],
    still_missing: [],
    result: { status: "ok" },
    action: "adopt",
    manager: "dotfiles",
    dir: "/home/exemplo/dotfiles",
  });
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(dados)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  const texto = await page.getByTestId("history-entry").nth(0).innerText();
  assert.match(texto, /#6\b/, "premissa: a entrada nova é a primeira da lista");
  assert.match(texto, /dotfile adotado/i);
  assert.match(texto, /nodusctl dotfiles adopt -- 'meus docs\/a;b\|c'\\''d'/);
  assert.deepEqual(errors, []);
  await close();
});

test("nomes, comando e pasta hostis viram texto: nada é executado nem vira elemento", async () => {
  const hostil = historyFixture();
  const payload = '<img src=x onerror="window.__pwned=1">';
  hostil[0].requested = [payload];
  hostil[0].command = ["sudo", payload];
  hostil[3].dir = payload;
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(hostil)) });
  await abrirAba(page);
  await page.getByTestId("history-list").waitFor();
  await page.waitForTimeout(200);
  assert.equal(await page.evaluate(() => window.__pwned), undefined);
  assert.equal(await page.locator("img").count(), 0);
  assert.match(await page.getByTestId("history-entry").nth(4).innerText(), /<img src=x/);
  assert.deepEqual(errors, []);
  await close();
});

test("versão incompatível: mesma tela de bloqueio, sem lista", async () => {
  const erro = { kind: "version_mismatch", message: "nodusctl 0.2.0 não é compatível com esta interface (0.1.x)" };
  const h = { read_nodusctl: ({ command }) => (command === "inventory" ? inventoryText : { __error: erro }) };
  const { page, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.getByTestId("versao-incompativel").waitFor();
  assert.equal(await page.getByTestId("history-list").count(), 0);
  await close();
});
