// MEDIÇÃO DESCARTÁVEL (NÃO MESCLAR): capturas da aba Atualizações em Chromium e WebKit, com o backend de mentira e dados inventados.
import fs from "node:fs";
import { chromium, webkit } from "playwright-core";
import { openApp, serveDist } from "./harness.mjs";

const out = process.env.CAPTURAS_DIR ?? "capturas";
fs.mkdirSync(out, { recursive: true });
const inventoryText = fs.readFileSync(new URL("../tests/fixtures/inventory.json", import.meta.url), "utf8");
const updatesText = fs.readFileSync(new URL("../tests/fixtures/updates.json", import.meta.url), "utf8");

const app = await serveDist();
for (const [nome, tipo] of [
  ["chromium", chromium],
  ["webkit", webkit],
]) {
  const browser = await tipo.launch();
  console.log(`[${nome}] versão ${browser.version()}`);
  let falhar = false;
  const handlers = {
    read_nodusctl: ({ command }) => {
      if (command === "inventory") return inventoryText;
      return falhar ? { __error: { kind: "timeout", message: "o nodusctl demorou mais de 120 s e foi interrompido" } } : updatesText;
    },
  };
  const { page, close } = await openApp(browser, app, { handlers });
  await page.getByTestId("system").waitFor();
  console.log(
    `[${nome}] 9:05 formatado pelo navegador:`,
    await page.evaluate(() => new Date(2026, 11, 8, 9, 5).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" })),
  );
  await page.getByTestId("tab-updates").click();
  await page.screenshot({ path: `${out}/${nome}-1-antes-de-verificar.png`, fullPage: true });

  await page.clock.setFixedTime(new Date(2026, 11, 8, 9, 5));
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  console.log(`[${nome}] texto da lista:`, await page.getByTestId("updates-lido-em").innerText());
  await page.screenshot({ path: `${out}/${nome}-2-lido-as-0905.png`, fullPage: true });

  await page.clock.setFixedTime(new Date(2026, 11, 9, 10, 0));
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
  console.log(`[${nome}] no dia seguinte:`, await page.getByTestId("updates-lido-em").innerText());
  await page.screenshot({ path: `${out}/${nome}-3-dia-seguinte.png`, fullPage: true });

  falhar = true;
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-erro").waitFor();
  await page.screenshot({ path: `${out}/${nome}-4-erro.png`, fullPage: true });
  await close();
  await browser.close();
}
await app.stop();
