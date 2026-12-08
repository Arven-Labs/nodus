// Fotos das abas da GUI no CI (modelo: `polis/.github/workflows/ponta-a-ponta.yml`, passo "Screenshot das páginas"). Roda a página
// compilada (`dist`) com o backend de mentira e as fixtures de `tests/fixtures/` (dados inventados, nada do `nodusctl` real) e grava
// um PNG por aba mais três da aba Atualizações (antes de verificar, lida, erro), para quem revisa VER a tela.
//
// Não é teste (não compara imagem): falha se uma aba não abre, não pede o comando dela, mostra erro com a fixture ou a página lança
// exceção `pageerror` (um `console.error` ou um 404 de asset passam). Na falha tira uma foto `NN-FALHA.png` da tela como ficou e
// imprime as exceções da página. Prova que o HTML e o CSS renderizam no navegador do runner; não prova o WebKitGTK do Tauri, o
// fuso do PC do dono (o relógio é fixado em hora local, então o texto não depende do fuso) nem o `nodusctl` real.
//
// Uso: `npm run build` e `CAPTURAS_DIR=<pasta> node e2e/capturas.mjs` (sem a variável, grava em `<tmp do sistema>/telas`).

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launchBrowser, openApp, serveDist } from "./harness.mjs";

const out = process.env.CAPTURAS_DIR ?? path.join(os.tmpdir(), "telas");
fs.mkdirSync(out, { recursive: true });
const fixture = (comando) => fs.readFileSync(new URL(`../tests/fixtures/${comando}.json`, import.meta.url), "utf8");

// [id da aba, comando que ela lê]. A aba Atualizações só lê quando o botão é clicado.
const ABAS = [
  ["inventory", "inventory"],
  ["repos", "repos"],
  ["dotfiles", "dotfiles"],
  ["updates", "updates"],
  ["health", "health"],
  ["workspace", "workspace"],
  ["history", "history"],
  ["preset", "preset_plan"],
  ["suggest", "preset_suggest"],
  ["status", "preset_status"],
  ["compare", "compare_all"],
];

let falhar = false; // liga na foto do erro da aba Atualizações
const handlers = {
  read_nodusctl: ({ command }) => {
    if (command === "health" || (command === "updates" && falhar)) {
      return { __error: { kind: "timeout", message: "o nodusctl demorou mais de 120 s e foi interrompido" } };
    }
    return fixture(command);
  },
};

let n = 0;
async function foto(page, nome) {
  n += 1;
  const arquivo = `${out}/${String(n).padStart(2, "0")}-${nome}.png`;
  await page.screenshot({ path: arquivo, fullPage: true });
  console.log(`foto ${arquivo}`);
}

/**
 * A aba carregou: tem título, nenhuma linha visível termina em "…" ("Lendo o inventário…"), ela pediu o comando dela e não mostra erro.
 * O "Verificando… pode levar até 2 minutos." da aba Atualizações não termina em "…": ali quem sincroniza é o `waitFor` do resultado.
 */
async function esperarCarregar(page, calls, aba, comando) {
  // `:visible`: a aba Atualizações (escondida) vem antes das de baixo no DOM, e o 1º `h1` seria o dela.
  await page.locator("main h1:visible").first().waitFor({ timeout: 10_000 });
  await page.waitForFunction(
    () => !document.querySelector("main").innerText.split("\n").some((linha) => linha.trim().endsWith("…")),
    undefined,
    { timeout: 10_000 },
  );
  if (!calls.some((c) => c.cmd === "read_nodusctl" && c.args.command === comando)) {
    throw new Error(`a aba ${aba} não pediu o comando "${comando}"`);
  }
  // `erro` e `versao-incompativel` são das outras telas; os da aba Atualizações (escondida, mas no DOM) têm o prefixo `updates-`.
  for (const erro of ["erro", "versao-incompativel"]) {
    if ((await page.getByTestId(erro).count()) > 0) throw new Error(`a aba ${aba} mostrou "${erro}" com a fixture`);
  }
}

const app = await serveDist();
const browser = await launchBrowser();
console.log(`navegador ${browser.version()}`);
let aberta;
try {
  aberta = await openApp(browser, app, { handlers });
  const { page, calls, errors } = aberta;
  await page.clock.setFixedTime(new Date(2026, 11, 8, 9, 5)); // a hora do "Lido às" não depende do dia do CI
  await page.getByTestId("tab-inventory").waitFor();
  for (const [aba, comando] of ABAS) {
    await page.getByTestId(`tab-${aba}`).click();
    if (aba === "updates") {
      await page.getByTestId("updates-verificar").waitFor();
      await foto(page, "updates-antes-de-verificar");
      await page.getByTestId("updates-verificar").click();
      await page.getByTestId("updates-resultado").waitFor({ timeout: 10_000 });
      await esperarCarregar(page, calls, aba, comando);
      await foto(page, "updates-lido");
      falhar = true;
      await page.getByTestId("updates-verificar").click();
      await page.getByTestId("updates-erro").waitFor({ timeout: 10_000 });
      await foto(page, "updates-erro");
      falhar = false;
      continue;
    }
    await esperarCarregar(page, calls, aba, comando);
    await foto(page, aba);
  }
  if (errors.length > 0) throw new Error(`a página lançou exceção: ${errors.join(" | ")}`);
} catch (erro) {
  // A tela quebrada é justamente a que quem revisa quer ver, e a exceção da página explica o timeout que vem depois dela.
  console.error(`FALHA: ${erro.message}`);
  if (aberta) {
    console.error(`exceções da página: ${JSON.stringify(aberta.errors)}`);
    await foto(aberta.page, "FALHA").catch((e) => console.error(`sem foto da falha: ${e.message}`));
  }
  process.exitCode = 1;
} finally {
  await aberta?.close();
  await browser.close();
  await app.stop();
}
