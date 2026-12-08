// A ação "Atualizar no terminal" na aba Atualizações num navegador, com o backend de mentira (ADR 0027, ADR 0037). Prova que o botão
// só existe depois de "Verificar" e só com algo a atualizar (pacman ou Flatpak), que há UM botão, que o clique manda só o NOME da
// ação (sem caminho e sem número: o `sudo pacman -Syu` e as confirmações são da CLI, no terminal), que o texto manda confirmar lá, que
// não abre duas janelas por clique duplo, que "Verificar de novo" refaz a verificação sem destravar o botão, o fallback, o erro e que comando hostil vira texto.
// Dados inventados.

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

const COMANDO = "/usr/bin/nodusctl updates apply";
const BOTAO = "updates-aplicar";

/**
 * `reads`: o que cada chamada sucessiva de `updates` devolve (a última se repete). `action`: o que `run_action` devolve. `readDelay`:
 * milissegundos que cada leitura de `updates` demora (para observar a tela durante o "Verificando…").
 */
const handlers = ({ reads = [updatesText], action = { launched: true, command: COMANDO }, readDelay = 0 } = {}) => {
  let n = 0;
  return {
    read_nodusctl: async ({ command }) => {
      if (command === "inventory") return inventoryText;
      if (command === "updates") {
        if (readDelay > 0) await new Promise((resolve) => setTimeout(resolve, readDelay));
        return reads[Math.min(n++, reads.length - 1)];
      }
      return { __error: { kind: "not_allowed", message: command } };
    },
    run_action: typeof action === "function" ? action : () => action,
  };
};
const leituras = (calls) => calls.filter((c) => c.cmd === "read_nodusctl").map((c) => c.args.command);
const acoes = (calls) => calls.filter((c) => c.cmd === "run_action");

async function verificar(page) {
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
}

const semAtualizacao = (flatpak) => JSON.stringify({ ...updatesFixture(), pacman: [], flatpak });
const soFlatpak = JSON.stringify({ ...updatesFixture(), pacman: [] });
const soPacman = JSON.stringify({ ...updatesFixture(), flatpak: null });

test("antes de verificar não há botão: a lista ainda não existe", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
  await page.getByTestId("updates-verificar").waitFor();
  assert.equal(await page.getByTestId(BOTAO).count(), 0);
  assert.equal(acoes(calls).length, 0);
  await close();
});

test("com atualizações há um botão só, e ainda nada foi lançado", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  assert.equal(await page.getByTestId(BOTAO).count(), 1);
  assert.equal(acoes(calls).length, 0, "só o clique lança");
  await close();
});

test("sem nada a atualizar (pacman vazio e Flatpak vazio ou ausente): sem botão", async () => {
  for (const flatpak of [[], null]) {
    const { page, close } = await openApp(browser, app, { handlers: handlers({ reads: [semAtualizacao(flatpak)] }) });
    await verificar(page);
    assert.equal(await page.getByTestId(BOTAO).count(), 0, `flatpak=${JSON.stringify(flatpak)}`);
    await close();
  }
});

test("só o pacman ou só o Flatpak com item já mostram o botão", async () => {
  for (const lista of [soPacman, soFlatpak]) {
    const { page, close } = await openApp(browser, app, { handlers: handlers({ reads: [lista] }) });
    await verificar(page);
    assert.equal(await page.getByTestId(BOTAO).count(), 1);
    await close();
  }
});

test("o clique manda só o nome da ação: sem caminho e sem número", async () => {
  const { page, calls, errors, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.deepEqual(acoes(calls).map((c) => c.args), [{ command: "updates_apply" }]);
  assert.deepEqual(errors, []);
  await close();
});

test("terminal aberto: manda confirmar lá (o `updates apply` mostra o plano e pergunta), e o botão fica desabilitado até a lista esvaziar", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  const texto = await page.getByTestId(`${BOTAO}-acao-ok`).innerText();
  assert.match(texto, /terminal/i);
  assert.match(texto, /confirme a atualização/i);
  assert.match(texto, /sudo/i, "avisa que o terminal pode pedir a senha do sudo");
  assert.match(texto, /clique em verificar de novo/i, "o refresh se chama 'Verificar de novo', não 'Atualizar' (que é o botão que aplica)");
  assert.equal(await page.getByTestId("updates-verificar").innerText(), "Verificar de novo");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true);
  await close();
});

// O botão do topo é o único que relê a lista; o aviso de "terminal aberto" só manda clicar nele (antes, o aviso trazia um 2º botão igual).
test("terminal aberto: há um só botão 'Verificar de novo' na tela, o do topo", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.equal(await page.getByRole("button", { name: "Verificar de novo" }).count(), 1, "um só botão com esse nome");
  assert.equal(await page.getByTestId(`${BOTAO}-atualizar`).count(), 0, "o aviso não traz botão de reler");
  await close();
});

// A GUI não sabe quando o terminal termina. Reler a lista com o `-Syu` ainda rodando devolve os mesmos itens; o botão não pode voltar
// habilitado (um segundo clique abriria outro `sudo pacman -Syu`), e a mensagem de "terminal aberto" tem de sobreviver à releitura.
test("terminal aberto e a lista relida igual: o botão continua desabilitado e o aviso continua na tela", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ readDelay: 400 }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId("updates-verificar").click();
  // Durante a releitura (lenta de propósito): o resultado velho já saiu, o botão e o aviso continuam, e o refresh não aceita 2º clique.
  await page.getByTestId("updates-carregando").waitFor();
  assert.equal(await page.getByTestId("updates-resultado").count(), 0, "a releitura em andamento tirou o resultado velho");
  assert.equal(await page.getByTestId(BOTAO).count(), 1, "o botão não some durante a releitura");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true);
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).count(), 1, "o aviso de terminal aberto sobrevive à releitura");
  assert.equal(await page.getByTestId("updates-verificar").isDisabled(), true, "o 'Verificar de novo' fica desabilitado enquanto lê");
  await page.getByTestId("updates-verificar").click({ force: true });
  await page.getByTestId("updates-resultado").waitFor();
  assert.deepEqual(leituras(calls), ["inventory", "updates", "updates"], "o clique no refresh desabilitado não fez uma 3ª leitura");
  assert.equal(await page.getByTestId(BOTAO).count(), 1);
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true, "o terminal pode ainda estar rodando");
  assert.equal(await page.getByTestId(`${BOTAO}-liberar`).count(), 1, "depois de Verificar de novo com a mesma lista, a saída continua lá");
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true, "reler de novo pelo botão do topo também não destrava");
  assert.equal(acoes(calls).length, 1, "nenhuma segunda janela");
  await close();
});

test("a releitura falha com o terminal aberto: o erro aparece e o botão continua desabilitado (a trava não cai no erro)", async () => {
  const erro = { __error: { kind: "timeout", message: "a verificação demorou demais" } };
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ reads: [updatesText, erro] }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-erro").waitFor();
  assert.match(await page.getByTestId("updates-erro").innerText(), /demorou demais/);
  assert.equal(await page.getByTestId(BOTAO).count(), 1);
  assert.equal(await page.getByTestId(BOTAO).isVisible(), true, "erro comum não esconde o botão: a trava fica à vista");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true);
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).count(), 1);
  assert.equal(acoes(calls).length, 1);
  await close();
});

// Só o `version_mismatch` esconde o botão (o nodusctl incompatível não deve rodar o `updates apply`), e esconde sem desmontar: o
// terminal pode ainda estar aberto, e a trava e o aviso voltam com a próxima leitura boa.
const incompativel = { __error: { kind: "version_mismatch", message: "nodusctl 0.2.0 não é compatível com esta interface (0.1.x)" } };

test("terminal aberto e a releitura dá versão incompatível: o botão some da tela, e na leitura boa seguinte volta travado, com o aviso", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ reads: [updatesText, incompativel, updatesText] }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-versao-incompativel").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isVisible(), false, "ao lado de 'Versão incompatível' não fica o botão de atualizar");
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).isVisible(), false, "nem o aviso dele");
  assert.equal(await page.getByTestId(BOTAO).count(), 1, "escondido, não desmontado: a trava está no estado dele");
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-resultado").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isVisible(), true, "a leitura boa devolve o botão");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true, "o terminal pode ainda estar rodando: a trava sobreviveu");
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).isVisible(), true, "e o aviso de terminal aberto");
  assert.equal(acoes(calls).length, 1, "nenhuma segunda janela");
  await close();
});

// O "Verificando…" (até 2 minutos) que segue um mismatch não pode devolver o botão à tela: ele voltaria habilitado se o terminal nunca
// foi aberto, e sumiria de novo se a leitura desse mismatch outra vez.
test("versão incompatível e uma nova leitura em andamento: o botão continua escondido durante o 'Verificando…' e depois", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers({ reads: [updatesText, incompativel, incompativel], readDelay: 300 }) });
  await verificar(page);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-versao-incompativel").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isVisible(), false);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-carregando").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isVisible(), false, "durante a releitura o botão não volta");
  await page.getByTestId("updates-versao-incompativel").waitFor();
  assert.equal(await page.getByTestId(BOTAO).isVisible(), false, "a 2ª leitura também deu mismatch");
  await close();
});

test("a 1ª leitura já dá versão incompatível: não há botão de atualizar (nada foi lido)", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers({ reads: [incompativel] }) });
  await page.getByTestId("system").waitFor();
  await page.getByTestId("tab-updates").click();
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId("updates-versao-incompativel").waitFor();
  assert.equal(await page.getByTestId(BOTAO).count(), 0);
  await close();
});

test("a lista esvaziou: o botão some; se aparecer atualização de novo, volta habilitado e sem o aviso antigo", async () => {
  const reads = [updatesText, semAtualizacao([]), updatesText];
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ reads }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId("updates-verificar").click();
  await page.waitForFunction(
    () => document.querySelector('[data-testid="updates-resultado"]') !== null && document.querySelectorAll('[data-testid="update-pacman"]').length === 0,
  );
  assert.equal(await page.getByTestId(BOTAO).count(), 0);
  await page.getByTestId("updates-verificar").click();
  await page.getByTestId(BOTAO).waitFor();
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), false);
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).count(), 0, "o aviso do terminal anterior não volta");
  assert.deepEqual(leituras(calls), ["inventory", "updates", "updates", "updates"]);
  await close();
});

// A trava do 2º terminal mora no estado da aba Atualizações. Trocar de aba não pode zerá-la: o `-Syu` pode ainda estar rodando
// (a GUI não sabe quando termina), e um botão habilitado ao voltar abriria outro. A saída é o botão "liberar" (teste abaixo); recarregar a
// janela também zera (ADR 0027, limites da trava; não verificado).
test("terminal aberto e troca de aba: ao voltar o botão continua desabilitado e o aviso continua na tela", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("tab-updates").click();
  assert.equal(await page.getByTestId(BOTAO).count(), 1, "o botão não foi desmontado pela troca de aba");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true, "o terminal pode ainda estar rodando");
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).isVisible(), true, "o aviso de terminal aberto sobrevive à troca de aba");
  await page.getByTestId(BOTAO).click({ force: true });
  await page.getByTestId(BOTAO).dblclick({ force: true });
  assert.equal(acoes(calls).length, 1, "clicar no botão travado depois de voltar não abre outra janela");
  await close();
});

// A troca de aba deixou de destravar. A saída de quem abriu o terminal e respondeu `n` (a lista não esvazia) é o botão "liberar":
// só existe com o terminal aberto, zera a trava da aba e NÃO abre terminal nem lê nada.
test("liberar: só aparece com o terminal aberto, destrava o botão sem abrir janela nem reler, e dá para aplicar de novo", async () => {
  const LIBERAR = `${BOTAO}-liberar`;
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  assert.equal(await page.getByTestId(LIBERAR).count(), 0, "antes de abrir o terminal não há o que liberar");
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.equal(await page.getByTestId(LIBERAR).count(), 1, "com o terminal aberto há a saída");
  assert.match(await page.getByTestId(LIBERAR).innerText(), /terminal já fechou.*liberar o botão atualizar no terminal/i, "diz o que se libera");
  assert.match(
    await page.getByTestId(`${BOTAO}-acao-ok`).innerText(),
    /depois de verificar de novo.*use o botão .O terminal já fechou.*ainda aberto, não o use/is,
    "o aviso diz quando usar a saída e quando não",
  );
  await page.getByTestId(LIBERAR).click();
  assert.equal(await page.getByTestId(BOTAO).count(), 1, "a lista não mudou: o botão continua na tela");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), false, "liberado");
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).count(), 0, "o aviso do terminal anterior some");
  assert.equal(await page.getByTestId(LIBERAR).count(), 0, "sem terminal aberto, sem saída");
  assert.equal(acoes(calls).length, 1, "liberar não abre terminal");
  assert.deepEqual(leituras(calls), ["inventory", "updates"], "liberar não relê nada");
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.equal(acoes(calls).length, 2, "depois de liberar, aplicar de novo abre outra janela");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), true, "e a trava volta");
  await close();
});

test("verificação feita e troca de aba: ao voltar a lista continua e nada é lido de novo", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId("tab-inventory").click();
  await page.getByTestId("tab-updates").click();
  assert.equal(await page.getByTestId("updates-resultado").isVisible(), true, "a lista continua na tela");
  assert.equal(await page.getByTestId(BOTAO).isVisible(), true);
  assert.equal(leituras(calls).filter((c) => c === "updates").length, 1, "voltar à aba não refez a leitura de `updates`");
  await close();
});

// Manter a aba montada (escondida) só é inofensivo porque ela é sob demanda: nada de rede ao abrir o app, e nada dela aparece nas outras abas.
test("fora da aba Atualizações nada dela aparece, e abrir o app não lê `updates`", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await page.getByTestId("system").waitFor();
  assert.equal(await page.getByTestId("updates-verificar").isVisible(), false, "a aba escondida não aparece no Inventário");
  assert.deepEqual(leituras(calls), ["inventory"], "abrir o app não consulta a rede de atualizações");
  await page.getByTestId("tab-updates").click();
  assert.equal(await page.getByTestId("updates-verificar").isVisible(), true);
  await page.getByTestId("tab-inventory").click();
  assert.equal(await page.getByTestId("updates-verificar").isVisible(), false, "ao sair da aba, ela volta a ficar escondida");
  assert.equal(leituras(calls).includes("updates"), false, "entrar e sair da aba não lê `updates`: só o botão Verificar lê");
  await close();
});

test("sem terminal: o texto manda verificar de novo depois de colar o comando", async () => {
  const { page, close } = await openApp(browser, app, { handlers: handlers({ action: { launched: false, command: "nodusctl updates apply" } }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-sem-terminal`).waitFor();
  assert.match(await page.getByTestId(`${BOTAO}-sem-terminal`).innerText(), /verificar de novo/i);
  assert.equal(await page.getByTestId(`${BOTAO}-liberar`).count(), 0, "sem terminal aberto não há o que liberar (o botão nem está travado)");
  await close();
});

test("clique duplo abre uma janela só", async () => {
  const lento = async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    return { launched: true, command: COMANDO };
  };
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ action: lento }) });
  await verificar(page);
  await page.getByTestId(BOTAO).dblclick();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.equal(acoes(calls).length, 1);
  await close();
});

// Os dois cliques na MESMA tarefa, sem `await` entre eles, antes de qualquer renderização: só a trava do `ref` do
// `useTerminalAction` impede a segunda janela (o `dblclick` do Playwright não a exerce; ver o teste do `repos sync`).
test("dois cliques na mesma tarefa abrem uma janela só", async () => {
  const lento = async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    return { launched: true, command: COMANDO };
  };
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ action: lento }) });
  await verificar(page);
  await page.getByTestId(BOTAO).evaluate((botao) => {
    botao.click();
    botao.click();
  });
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.equal(acoes(calls).length, 1);
  await close();
});

test("'Verificar de novo' com o terminal aberto refaz a verificação e mostra a lista nova (o botão some se não sobrou nada)", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers({ reads: [updatesText, semAtualizacao([])] }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId("updates-verificar").click();
  await page.waitForFunction(
    () => document.querySelector('[data-testid="updates-resultado"]') !== null && document.querySelectorAll('[data-testid="update-pacman"]').length === 0,
  );
  assert.deepEqual(leituras(calls), ["inventory", "updates", "updates"]);
  assert.equal(await page.getByTestId(BOTAO).count(), 0, "sem o que atualizar, sem botão");
  await close();
});

test("sem terminal: mostra o comando exato como texto, com Copiar, e não diz que abriu nada", async () => {
  const comando = "nodusctl updates apply";
  const { page, close } = await openApp(browser, app, { handlers: handlers({ action: { launched: false, command: comando } }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-comando`).waitFor();
  assert.equal(await page.getByTestId(`${BOTAO}-comando`).innerText(), comando);
  assert.match(await page.getByTestId(`${BOTAO}-sem-terminal`).innerText(), /nenhum terminal/i);
  assert.equal(await page.getByTestId(`${BOTAO}-acao-ok`).count(), 0);
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), false, "nada foi aberto: pode tentar de novo");
  await close();
});

test("erro do backend aparece com a mensagem dele, e o botão volta a poder ser usado", async () => {
  const erro = { __error: { kind: "version_mismatch", message: "o nodusctl é de outra versão" } };
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers({ action: erro }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-erro`).waitFor();
  assert.match(await page.getByTestId(`${BOTAO}-acao-erro`).innerText(), /outra versão/);
  assert.equal(await page.getByTestId(`${BOTAO}-liberar`).count(), 0, "depois de um erro o botão não está travado: nada a liberar");
  assert.equal(await page.getByTestId(BOTAO).isDisabled(), false);
  assert.equal(await page.getByTestId("updates-resultado").count(), 1, "a lista continua na tela");
  assert.deepEqual(errors, []);
  await close();
});

test("comando hostil devolvido pelo backend vira texto: nada é executado nem vira elemento", async () => {
  const hostil = '<img src=x onerror="window.__pwned=1">';
  const { page, errors, close } = await openApp(browser, app, { handlers: handlers({ action: { launched: false, command: hostil } }) });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-comando`).waitFor();
  await page.waitForTimeout(200);
  assert.equal(await page.evaluate(() => window.__pwned), undefined);
  assert.equal(await page.locator("img").count(), 0);
  assert.equal(await page.getByTestId(`${BOTAO}-comando`).innerText(), hostil);
  assert.deepEqual(errors, []);
  await close();
});

test("a tela só fala com o backend por `read_nodusctl` e `run_action`", async () => {
  const { page, calls, close } = await openApp(browser, app, { handlers: handlers() });
  await verificar(page);
  await page.getByTestId(BOTAO).click();
  await page.getByTestId(`${BOTAO}-acao-ok`).waitFor();
  assert.deepEqual([...new Set(calls.map((c) => c.cmd))].sort(), ["read_nodusctl", "run_action"]);
  await close();
});
