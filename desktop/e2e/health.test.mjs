// A aba Saúde num navegador, com o backend de mentira (ADR 0026, 0035 e 0036). Prova que abrir a aba pede só `health` (local, sem
// rede, então carrega ao abrir), que a tela é só leitura (nenhum `run_action`), os quatro blocos, a diferença entre "sem systemd" e
// "nenhuma falha", só a dica do tipo de arquivo que apareceu, o aviso de pastas não varridas, o "Verificar de novo", o erro da CLI e
// que dado hostil vira texto. Dados inventados.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { launchBrowser, openApp, serveDist } from "./harness.mjs";

const inventoryText = readFileSync(new URL("../tests/fixtures/inventory.json", import.meta.url), "utf8");
const healthText = readFileSync(new URL("../tests/fixtures/health.json", import.meta.url), "utf8");
const healthFixture = () => JSON.parse(healthText);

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

/** Responde `inventory` (a aba inicial) e `health` (ou o que o teste trocar). */
const handlers = (health = healthText) => ({
  read_nodusctl: ({ command }) =>
    command === "inventory" ? inventoryText : command === "health" ? health : { __error: { kind: "not_allowed", message: command } },
});
const comandos = (calls) => calls.filter((c) => c.cmd === "read_nodusctl").map((c) => c.args.command);

/** Abre o app com a saúde dada e vai para a aba. Prazo curto: uma tela errada falha em segundos, não em 30. */
async function abrir(health = healthText, extra = {}) {
  const aberto = await openApp(browser, app, { handlers: { ...handlers(health), ...extra } });
  aberto.page.setDefaultTimeout(8000);
  await aberto.page.getByTestId("system").waitFor();
  await aberto.page.getByTestId("tab-health").click();
  return aberto;
}
const texto = (page, id) => page.getByTestId(id).innerText();

test("abrir a aba pede só `health`, mostra o resultado e não roda nenhuma ação", async () => {
  const { page, calls, errors, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "health"]);
  assert.equal(calls.filter((c) => c.cmd === "run_action").length, 0, "a aba é só leitura");
  assert.match(await texto(page, "health-nota"), /só leitura/i);
  assert.deepEqual(errors, []);
  await close();
});

test("kernel pendente: o em uso, os instalados e o que fazer", async () => {
  const { page, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  const kernel = await texto(page, "health-kernel");
  assert.match(kernel, /pendente/i);
  assert.match(kernel, /7\.0\.1-exemplo/);
  assert.match(kernel, /6\.12\.5-lts, 7\.0\.2-exemplo/);
  assert.match(kernel, /reinicie/i);
  await close();
});

test("kernel sem pendência e kernel indeciso têm texto próprio", async () => {
  const em = healthFixture();
  em.kernel = { status: "not-needed" };
  const a = await abrir(JSON.stringify(em));
  await a.page.getByTestId("health-resultado").waitFor();
  const sem = await texto(a.page, "health-kernel");
  assert.match(sem, /não é preciso reiniciar/i);
  assert.doesNotMatch(sem, /pendente|reinicie/i);
  await a.close();

  const incerto = healthFixture();
  incerto.kernel = { status: "unknown" };
  const b = await abrir(JSON.stringify(incerto));
  await b.page.getByTestId("health-resultado").waitFor();
  const indeciso = await texto(b.page, "health-kernel");
  assert.match(indeciso, /não deu para decidir/i);
  assert.doesNotMatch(indeciso, /não é preciso reiniciar|reinicie/i);
  await b.close();
});

test("serviços falhos: nome, estado e como investigar e limpar a marca", async () => {
  const { page, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  assert.equal(await page.getByTestId("health-unidade").count(), 2);
  const servicos = await texto(page, "health-servicos");
  assert.match(servicos, /exemplo-a\.service/);
  assert.match(servicos, /exemplo-b\.timer/);
  assert.match(servicos, /failed/);
  assert.match(servicos, /systemctl status/);
  assert.match(servicos, /reset-failed/);
  await close();
});

test("sem systemd é dito, e não vira 'nenhum serviço falho'", async () => {
  const data = healthFixture();
  data.failed_units = null;
  const { page, close } = await abrir(JSON.stringify(data));
  await page.getByTestId("health-resultado").waitFor();
  const servicos = await texto(page, "health-servicos");
  assert.match(servicos, /systemctl.* não encontrado/i);
  assert.doesNotMatch(servicos, /nenhum serviço falho/i);
  assert.equal(await page.getByTestId("health-unidade").count(), 0);
  await close();
});

test("systemd sem falhas: mensagem própria", async () => {
  const data = healthFixture();
  data.failed_units = [];
  const { page, close } = await abrir(JSON.stringify(data));
  await page.getByTestId("health-resultado").waitFor();
  const servicos = await texto(page, "health-servicos");
  assert.match(servicos, /nenhum serviço falho/i);
  assert.doesNotMatch(servicos, /não encontrado/i);
  await close();
});

test("órfãos: a lista e o aviso de que talvez você ainda os queira", async () => {
  const { page, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  assert.equal(await page.getByTestId("health-orfao").count(), 2);
  const orfaos = await texto(page, "health-orfaos");
  assert.match(orfaos, /pacote-orfao/);
  assert.match(orfaos, /outro-orfao/);
  assert.match(orfaos, /talvez você ainda as queira/i);
  assert.match(orfaos, /pacman -Qi/);
  await close();
});

test("configuração: cada arquivo com o seu tipo e as duas dicas quando aparecem os dois tipos", async () => {
  const { page, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  assert.equal(await page.getByTestId("health-config-arquivo").count(), 2);
  const arquivos = await page.getByTestId("health-config-arquivo").allInnerTexts();
  assert.match(arquivos[0], /\/etc\/exemplo\.conf\.pacnew/);
  assert.match(arquivos[0], /\.pacnew/);
  assert.match(arquivos[1], /\/etc\/exemplo\.d\/lista\.pacsave/);
  assert.match(arquivos[1], /\.pacsave/);
  assert.match(await texto(page, "health-dica-pacnew"), /pacdiff/);
  assert.match(await texto(page, "health-dica-pacsave"), /apague se não precisar/i);
  await close();
});

test("só a dica do tipo que apareceu", async () => {
  const soNew = healthFixture();
  soNew.config.files = [{ path: "/etc/a.pacnew", kind: "pacnew" }];
  const a = await abrir(JSON.stringify(soNew));
  await a.page.getByTestId("health-resultado").waitFor();
  assert.equal(await a.page.getByTestId("health-dica-pacnew").count(), 1);
  assert.equal(await a.page.getByTestId("health-dica-pacsave").count(), 0);
  await a.close();

  const soSave = healthFixture();
  soSave.config.files = [{ path: "/etc/b.pacsave", kind: "pacsave" }];
  const b = await abrir(JSON.stringify(soSave));
  await b.page.getByTestId("health-resultado").waitFor();
  assert.equal(await b.page.getByTestId("health-dica-pacsave").count(), 1);
  assert.equal(await b.page.getByTestId("health-dica-pacnew").count(), 0);
  await b.close();
});

test("pastas não varridas: o número, o motivo e como incluí-las", async () => {
  const { page, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  const puladas = await texto(page, "health-config-puladas");
  assert.match(puladas, /3 local\(is\) não foram varridos/);
  assert.match(puladas, /pasta de \/etc/);
  assert.match(puladas, /banco do pacman/);
  assert.match(puladas, /só o root lê/i);
  assert.match(puladas, /sudo nodusctl health/);
  await close();
});

test("sem pastas puladas, o aviso não aparece", async () => {
  const data = healthFixture();
  data.config.unreadable_dirs = 0;
  const { page, close } = await abrir(JSON.stringify(data));
  await page.getByTestId("health-resultado").waitFor();
  assert.equal(await page.getByTestId("health-config-puladas").count(), 0);
  await close();
});

test("tudo em ordem: 'nenhum' em cada bloco, e 'encontrado' só quando há pasta não varrida", async () => {
  const limpo = {
    failed_units: [],
    kernel: { status: "not-needed" },
    orphans: [],
    config: { files: [], unreadable_dirs: 0 },
  };
  const a = await abrir(JSON.stringify(limpo));
  await a.page.getByTestId("health-resultado").waitFor();
  assert.match(await texto(a.page, "health-servicos"), /nenhum serviço falho/i);
  assert.match(await texto(a.page, "health-orfaos"), /nenhum pacote órfão/i);
  const config = await texto(a.page, "health-config");
  assert.match(config, /nenhum \.pacnew\/\.pacsave/i);
  assert.doesNotMatch(config, /encontrado/i);
  await a.close();

  limpo.config.unreadable_dirs = 2;
  const b = await abrir(JSON.stringify(limpo));
  await b.page.getByTestId("health-resultado").waitFor();
  assert.match(await texto(b.page, "health-config"), /nenhum \.pacnew\/\.pacsave encontrado/i);
  await b.close();
});

test("'Verificar de novo' refaz o pedido de `health`", async () => {
  const { page, calls, close } = await abrir();
  await page.getByTestId("health-resultado").waitFor();
  await page.getByTestId("health-verificar-de-novo").click();
  await page.getByTestId("health-resultado").waitFor();
  assert.deepEqual(comandos(calls), ["inventory", "health", "health"]);
  await close();
});

test("dado hostil (unidade, pacote, kernel, caminho) aparece como texto, sem criar elemento", async () => {
  const hostil = "<img src=x onerror=\"window.__pwn=1\"><script>window.__pwn=2</script>";
  const data = healthFixture();
  data.failed_units = [{ name: hostil, sub: hostil }];
  data.kernel = { status: "needed", running: hostil, installed: [hostil] };
  data.orphans = [hostil];
  data.config.files = [{ path: `/etc/${hostil}.pacnew`, kind: "pacnew" }];
  const { page, errors, close } = await abrir(JSON.stringify(data));
  await page.getByTestId("health-resultado").waitFor();
  const visivel = await texto(page, "health-resultado");
  assert.ok(visivel.includes("<img src=x onerror="), "o texto hostil aparece como texto");
  assert.equal(await page.getByTestId("health-resultado").locator("img, script").count(), 0);
  assert.equal(await page.evaluate(() => window.__pwn), undefined);
  assert.deepEqual(errors, []);
  await close();
});

test("a CLI que falha (ou é anterior ao `health`) aparece como erro com a mensagem", async () => {
  const falha = { read_nodusctl: ({ command }) =>
    command === "inventory" ? inventoryText : { __error: { kind: "failed", message: "unrecognized subcommand 'health'" } } };
  const { page, close } = await abrir(healthText, falha);
  await page.getByTestId("erro").waitFor();
  assert.match(await texto(page, "erro"), /unrecognized subcommand 'health'/);
  assert.equal(await page.getByTestId("health-resultado").count(), 0);
  await close();
});

test("versão incompatível aparece como tal, e não como tela vazia", async () => {
  const velha = { read_nodusctl: ({ command }) =>
    command === "inventory" ? inventoryText : { __error: { kind: "version_mismatch", message: "nodusctl 0.0.9 não casa com 0.1" } } };
  const { page, close } = await abrir(healthText, velha);
  await page.getByTestId("versao-incompativel").waitFor();
  assert.equal(await page.getByTestId("health-resultado").count(), 0);
  await close();
});
