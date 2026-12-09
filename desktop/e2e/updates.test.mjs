// A aba Atualizações num navegador, com o backend de mentira (ADR 0026). Prova que abrir a aba NÃO roda nada (usa a rede), que o
// botão "Verificar" pede só `updates`, que a tela mostra "Verificando…" enquanto espera (até 120 s no Rust), o aviso de lista
// possivelmente desatualizada, o Flatpak ausente, o erro de tempo esgotado e que dado hostil vira texto. Dados inventados.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { launchBrowser, openApp, serveDist } from "./harness.mjs";

const inventoryText = readFileSync(new URL("../tests/fixtures/inventory.json", import.meta.url), "utf8");
const updatesText = readFileSync(new URL("../tests/fixtures/updates.json", import.meta.url), "utf8");
const updatesFixture = () => JSON.parse(updatesText);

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

/** Responde `inventory` e `updates` (ou o que o teste trocar). */
const handlers = (updates = updatesText) => ({
  read_nodusctl: ({ command }) =>
    command === "inventory" ? inventoryText : command === "updates" ? updates : { __error: { kind: "not_allowed", message: command } },
});
const comandos = (calls) => calls.filter((c) => c.cmd === "read_nodusctl").map((c) => c.args.command);

async function abrirAba(page) {
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
}

test("abrir a aba Atualizações não roda nada (usa a rede): só o botão", async () => {
  const { page, calls, errors, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").waitFor();
  await page.waitForTimeout(200);
  assert.deepEqual(comandos(calls), ["inventory"]);
  assert.equal(await page.getByTestId("updates-resultado").count(), 0);
  assert.deepEqual(errors, []);
  await close();
});

test("o botão pede `updates` e lista pacman e Flatpak", async () => {
  const { page, calls, errors, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "updates"]);
  const pacman = await page.getByTestId("updates-pacman").innerText();
  assert.match(pacman, /alpha-lib/);
  assert.match(pacman, /1\.0-1/);
  assert.match(pacman, /1\.1-1/);
  assert.equal(await page.getByTestId("update-pacman").count(), 2);
  const flatpak = await page.getByTestId("updates-flatpak").innerText();
  assert.match(flatpak, /org\.exemplo\.App/);
  assert.match(flatpak, /4\.2/);
  assert.equal(await page.getByTestId("update-flatpak").count(), 2);
  assert.equal(await page.getByTestId("updates-aviso-desatualizado").count(), 0);
  assert.deepEqual(errors, []);
  await close();
});

test("enquanto espera mostra 'Verificando…' e o botão não deixa disparar duas vezes", async () => {
  let liberar;
  const espera = new Promise((resolve) => (liberar = resolve));
  const h = {
    read_nodusctl: async ({ command }) => {
      if (command === "inventory") return inventoryText;
      await espera;
      return updatesText;
    },
  };
  const { page, calls, errors, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-carregando").waitFor();
  assert.equal(await page.getByTestId("updates-verificar").isDisabled(), true);
  await page.getByTestId("updates-verificar").click({ force: true }).catch(() => {});
  liberar();
  await page.getByTestId("updates-resultado").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "updates"], "um só pedido de updates");
  assert.deepEqual(errors, []);
  await close();
});

test("'Verificar de novo' refaz o pedido", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "updates", "updates"]);
  await close();
});

test("`pacman-qu` com lista vazia não afirma que o sistema está em dia", async () => {
  const data = updatesFixture();
  data.pacman_source = "pacman-qu";
  data.pacman = [];
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(data)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-pacman").waitFor();
  const bloco = await page.getByTestId("updates-pacman").innerText();
  assert.match(bloco, /não prova que o sistema está em dia/);
  assert.doesNotMatch(bloco, /^Nenhuma atualização\.$/m);
  await close();
});

test("`checkupdates` com lista vazia continua dizendo `Nenhuma atualização.`", async () => {
  const data = updatesFixture();
  data.pacman = [];
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(data)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-pacman").waitFor();
  assert.match(await page.getByTestId("updates-pacman").innerText(), /^Nenhuma atualização\.$/m);
  await close();
});

test("`pacman-qu` mostra o aviso de lista possivelmente desatualizada", async () => {
  const data = updatesFixture();
  data.pacman_source = "pacman-qu";
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(data)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-aviso-desatualizado").waitFor();
  const aviso = await page.getByTestId("updates-aviso-desatualizado").innerText();
  assert.match(aviso, /pode estar desatualizado/i);
  // P-27: o `checkupdates` também cai para o `pacman -Qu` quando existe e falha; a frase vale para as duas causas.
  assert.match(aviso, /`checkupdates` indisponível ou com erro/);
  assert.doesNotMatch(aviso, /não foi encontrado/);
  await close();
});

test("Flatpak não instalado é dito, e não vira lista vazia", async () => {
  const data = updatesFixture();
  data.flatpak = null;
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(data)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.match(await page.getByTestId("updates-flatpak").innerText(), /flatpak não instalado/i);
  assert.equal(await page.getByTestId("update-flatpak").count(), 0);
  await close();
});

test("tudo em dia: mensagem própria nas duas listas", async () => {
  const data = updatesFixture();
  data.pacman = [];
  data.flatpak = [];
  const { page, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(data)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.match(await page.getByTestId("updates-pacman").innerText(), /nenhuma atualização/i);
  assert.match(await page.getByTestId("updates-flatpak").innerText(), /nenhuma atualização/i);
  await close();
});

test("tempo esgotado aparece como erro, e dá para tentar de novo", async () => {
  let tentativas = 0;
  const h = {
    read_nodusctl: ({ command }) => {
      if (command === "inventory") return inventoryText;
      tentativas += 1;
      return tentativas === 1
        ? { __error: { kind: "timeout", message: "o nodusctl demorou mais de 120 s e foi interrompido" } }
        : updatesText;
    },
  };
  const { page, errors, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-erro").waitFor();
  assert.match(await page.getByTestId("updates-erro").innerText(), /120 s/);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.equal(await page.getByTestId("updates-erro").count(), 0);
  assert.deepEqual(errors, []);
  await close();
});

test("nomes e versões hostis viram texto: nada é executado nem vira elemento", async () => {
  const hostil = updatesFixture();
  const payload = '<img src=x onerror="window.__pwned=1">';
  hostil.pacman[0].name = payload;
  hostil.pacman[0].new_version = payload;
  hostil.flatpak[0].application = payload;
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(hostil)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  await page.waitForTimeout(200);
  assert.equal(await page.evaluate(() => window.__pwned), undefined);
  assert.equal(await page.locator("img").count(), 0);
  assert.match(await page.getByTestId("update-pacman").nth(0).innerText(), /<img src=x/);
  assert.deepEqual(errors, []);
  await close();
});

test("JSON inesperado: erro visível com o campo, e as outras abas continuam", async () => {
  const quebrado = updatesFixture();
  delete quebrado.pacman_source;
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers(JSON.stringify(quebrado)) });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-erro").waitFor();
  assert.match(await page.getByTestId("updates-erro").innerText(), /pacman_source/);
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("system").waitFor();
  assert.deepEqual(errors, []);
  await close();
});

test("versão incompatível: mesma tela de bloqueio, sem lista", async () => {
  const erro = { kind: "version_mismatch", message: "nodusctl 0.2.0 não é compatível com esta interface (0.1.x)" };
  const h = { read_nodusctl: ({ command }) => (command === "inventory" ? inventoryText : { __error: erro }) };
  const { page, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-versao-incompativel").waitFor();
  assert.equal(await page.getByTestId("updates-resultado").count(), 0);
  await close();
});

// A aba Atualizações fica montada e escondida (`hidden`), mas o erro dela continua no DOM: sem testid próprio, o `erro` (ou o
// `versao-incompativel`) dela se somaria ao de outra aba e o seletor do Playwright daria violação de modo estrito. O Inventário lê bem
// ao abrir e falha ao ser remontado, na volta.
for (const caso of [
  {
    nome: "erro comum",
    updates: { kind: "timeout", message: "o nodusctl demorou mais de 120 s e foi interrompido" },
    inventario: { kind: "invalid_data", message: "inventário ilegível" },
    titulo: "Não foi possível ler as atualizações",
    outra: "erro",
    daAba: "updates-erro",
  },
  {
    nome: "versão incompatível",
    updates: { kind: "version_mismatch", message: "nodusctl 0.2.0 não é compatível com esta interface (0.1.x)" },
    inventario: { kind: "version_mismatch", message: "nodusctl 0.3.0 não é compatível com esta interface (0.1.x)" },
    titulo: "Versão incompatível",
    outra: "versao-incompativel",
    daAba: "updates-versao-incompativel",
  },
]) {
  test(`${caso.nome} em Atualizações (escondida) e em outra aba: cada um com o seu testid, sem colisão`, async () => {
    let leiturasDoInventario = 0;
    const h = {
      read_nodusctl: ({ command }) => {
        if (command === "inventory") return ++leiturasDoInventario === 1 ? inventoryText : { __error: caso.inventario };
        return { __error: caso.updates };
      },
    };
    const { page, close } = await openApp(browser, app, { handlers: h });
    await abrirAba(page);
    await page.getByTestId("updates-verificar").click();
    await page.getByRole("heading", { name: caso.titulo, exact: true }).waitFor();
    await page.getByTestId("tab-inventory").click();
    await page.getByTestId(caso.outra).waitFor();
    assert.ok((await page.getByTestId(caso.outra).innerText()).includes(caso.inventario.message), "é o erro do Inventário, não o de Atualizações");
    assert.equal(await page.getByTestId(caso.outra).count(), 1, "só o da aba aberta");
    assert.equal(await page.getByTestId(caso.daAba).count(), 1, "o de Atualizações segue no DOM, com testid próprio");
    assert.equal(await page.getByTestId(caso.daAba).isVisible(), false, "e escondido");
    await close();
  });
}

test("a aba só pede read_nodusctl: nada que escreva", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.deepEqual([...new Set(calls.map((c) => c.cmd))], ["read_nodusctl"]);
  await close();
});

// A hora da leitura (P-26): a tela diz quando a lista foi lida, porque ela fica montada ao trocar de aba. O relógio da página é fixado
// com `page.clock`, e os textos esperados são literais: as datas são montadas em hora local, então "14:32" vale em qualquer fuso (o
// teste não prova o fuso, só que a hora da leitura aparece). O `as0905` cobre a hora de um dígito ("09:05", não "9:5").
const LIDO_EM = "updates-lido-em";
const as1432 = new Date(2026, 11, 8, 14, 32);
const as1440 = new Date(2026, 11, 8, 14, 40);
const as1505 = new Date(2026, 11, 8, 15, 5);
const as0905 = new Date(2026, 11, 8, 9, 5);
const diaSeguinte = new Date(2026, 11, 9, 10, 0);

test("depois de verificar a tela diz a hora em que a lista foi lida", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  assert.equal(await page.getByTestId(LIDO_EM).count(), 0, "antes de verificar não há lista, nem hora");
  await page.clock.setFixedTime(as1432);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId(LIDO_EM).waitFor();
  assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 14:32");
  await close();
});

test("'Verificar de novo' troca a hora pela da nova leitura", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.clock.setFixedTime(as1432);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId(LIDO_EM).waitFor();
  assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 14:32");
  await page.clock.setFixedTime(as0905);
  await page.getByTestId("updates-verificar").click();
  await page.getByText("Lido às 09:05").waitFor();
  assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 09:05");
  await close();
});

test("a hora é a do fim da leitura, não a do clique", async () => {
  // A leitura fica presa numa promessa que o teste solta depois de mudar o relógio: nada depende de tempo real. Este teste pega "a hora do
  // clique"; "a hora de agora no render" é pega pelos testes de voltar à aba (a hora segue 14:32 com o relógio em 15:05).
  let soltar;
  const espera = new Promise((resolve) => (soltar = resolve));
  const h = {
    read_nodusctl: async ({ command }) => {
      if (command === "inventory") return inventoryText;
      await espera;
      return updatesText;
    },
  };
  const { page, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.clock.setFixedTime(as1432);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-carregando").waitFor();
  await page.clock.setFixedTime(as1440);
  soltar();
  await page.getByTestId(LIDO_EM).waitFor();
  assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 14:40");
  await close();
});

test("trocar de aba e voltar mantém a lista e a hora, sem ler de novo", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await abrirAba(page);
  await page.clock.setFixedTime(as1432);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId(LIDO_EM).waitFor();
  await page.clock.setFixedTime(as1505);
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
  assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 14:32", "a hora segue sendo a da leitura, não a de agora");
  // Um `updates` pedido ao voltar chegaria depois do clique: dá um instante para ele aparecer em `calls` antes de conferir.
  await page.waitForTimeout(300);
  // O Inventário relê `inventory` ao voltar a ele; o que não pode acontecer é um 2º `updates` (a leitura usa a rede).
  assert.deepEqual(comandos(calls).filter((c) => c === "updates"), ["updates"], "voltar à aba não pede `updates` de novo");
  await close();
});

// Lida em 08/12/2026 às 14:32 e vista depois: o texto diz o dia, e o ano quando ele difere. O 2º caso tem o mesmo dia do mês (8) e outro
// mês e ano: comparar só o dia do mês, ou só o ano, o deixaria passar como "hoje". Cada volta abre o app de novo (estado limpo).
for (const [nome, agora, esperado] of [
  ["no dia seguinte", diaSeguinte, "Lido em 08/12 às 14:32"],
  ["um mês depois, no mesmo dia do mês e em outro ano", new Date(2027, 0, 8, 10, 0), "Lido em 08/12/2026 às 14:32"],
]) {
  test(`lida num dia e vista depois (${nome}), a tela diz o dia`, async () => {
    const { page, close } = await openApp(browser, app, { handlers: handlers() });
    await abrirAba(page);
    await page.clock.setFixedTime(as1432);
    await page.getByTestId("updates-verificar").click();
    await page.getByTestId(LIDO_EM).waitFor();
    assert.equal(await page.getByTestId(LIDO_EM).innerText(), "Lido às 14:32", "premissa: no mesmo dia o texto não leva a data");
    await page.clock.setFixedTime(agora);
    await page.getByTestId("tab-inventory").click();
    await page.getByTestId("system").waitFor();
    await page.getByTestId("tab-updates").click();
    assert.equal(await page.getByTestId(LIDO_EM).innerText(), esperado);
    await close();
  });
}

test("se a releitura falha a lista some, e a hora com ela", async () => {
  let tentativas = 0;
  const h = {
    read_nodusctl: ({ command }) => {
      if (command === "inventory") return inventoryText;
      tentativas += 1;
      return tentativas === 1 ? updatesText : { __error: { kind: "timeout", message: "o nodusctl demorou mais de 120 s e foi interrompido" } };
    },
  };
  const { page, close } = await openApp(browser, app, { handlers: h });
  await abrirAba(page);
  await page.clock.setFixedTime(as1432);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId(LIDO_EM).waitFor();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-erro").waitFor();
  assert.equal(await page.getByTestId("updates-resultado").count(), 0, "premissa: a lista também sumiu");
  assert.equal(await page.getByTestId(LIDO_EM).count(), 0);
  await close();
});
