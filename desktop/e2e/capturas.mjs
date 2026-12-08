// Fotos das abas da GUI no CI (modelo: `polis/.github/workflows/ponta-a-ponta.yml`, passo "Screenshot das páginas"). Roda a página
// compilada (`dist`) com o backend de mentira e as fixtures de `tests/fixtures/` (dados inventados, nada do `nodusctl` real) e grava
// um PNG por aba mais três da aba Atualizações (antes de verificar, lida, erro), para quem revisa VER a tela.
//
// Não é teste (não compara imagem): só falha se uma aba não abre, mostra erro com a fixture ou a página lança exceção. Prova que o HTML
// e o CSS renderizam no Chrome do runner, em UTC; não prova o WebKitGTK do Tauri, o fuso nem o `nodusctl` real.
//
// Uso: `npm run build` e `CAPTURAS_DIR=<pasta> node e2e/capturas.mjs` (sem a variável, grava em `capturas/`).

import fs from "node:fs";
import { launchBrowser, openApp, serveDist } from "./harness.mjs";

const out = process.env.CAPTURAS_DIR ?? "capturas";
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

/** A tela terminou de carregar: nenhuma linha visível termina em "…" ("Lendo o inventário…", "Verificando…"). */
async function esperarCarregar(page, aba) {
  await page.waitForFunction(
    () => !document.querySelector("main").innerText.split("\n").some((linha) => linha.trim().endsWith("…")),
    undefined,
    { timeout: 10_000 },
  );
  // `erro` e `versao-incompativel` são das outras telas; os da aba Atualizações (escondida, mas no DOM) têm o prefixo `updates-`.
  for (const erro of ["erro", "versao-incompativel"]) {
    if ((await page.getByTestId(erro).count()) > 0) throw new Error(`a aba ${aba} mostrou "${erro}" com a fixture`);
  }
}

const app = await serveDist();
const browser = await launchBrowser();
let errors = [];
try {
  const aberta = await openApp(browser, app, { handlers });
  const { page } = aberta;
  errors = aberta.errors;
  await page.clock.setFixedTime(new Date(2026, 11, 8, 9, 5)); // a hora do "Lido às" não depende do dia do CI
  await page.getByTestId("tab-inventory").waitFor();
  for (const [aba] of ABAS) {
    await page.getByTestId(`tab-${aba}`).click();
    if (aba === "updates") {
      await page.getByTestId("updates-verificar").waitFor();
      await foto(page, "updates-antes-de-verificar");
      await page.getByTestId("updates-verificar").click();
      await page.getByTestId("updates-resultado").waitFor();
      await esperarCarregar(page, aba);
      await foto(page, "updates-lido");
      falhar = true;
      await page.getByTestId("updates-verificar").click();
      await page.getByTestId("updates-erro").waitFor();
      await foto(page, "updates-erro");
      falhar = false;
      continue;
    }
    await esperarCarregar(page, aba);
    await foto(page, aba);
  }
  if (errors.length > 0) throw new Error(`a página lançou exceção: ${errors.join(" | ")}`);
  await aberta.close();
} finally {
  await browser.close();
  await app.stop();
}
