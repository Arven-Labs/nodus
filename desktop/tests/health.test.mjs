// O contrato do `nodusctl health --json` visto pela GUI (ADR 0026, 0035 e 0036): objeto na raiz, parsing estrito. `kernel.status` só
// um dos três valores conhecidos, `config.files[].kind` só `pacnew` ou `pacsave`, `failed_units` `null` (sem systemd) é diferente
// de `[]` (nenhuma falha) e `unreadable_dirs` é inteiro não negativo. A fixture é inventada; o formato vem de
// `crates/nodus-core/src/health.rs` (`o_json_tem_os_nomes_do_contrato`).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseHealth } from "../src/lib/health.ts";

const fixture = () => JSON.parse(readFileSync(new URL("./fixtures/health.json", import.meta.url), "utf8"));
const parse = (value) => parseHealth(typeof value === "string" ? value : JSON.stringify(value));

/** Erro do parser de saúde que cita o campo (o caminho vai na mensagem, para quem lê saber o que mudou). */
const rejects = (value, campo, rotulo = campo) =>
  assert.throws(() => parse(value), (e) => e.name === "HealthError" && e.message.includes(campo), rotulo);

test("saúde válida: os quatro blocos, cada campo com o nome certo", () => {
  const h = parse(fixture());
  assert.deepEqual(h.failedUnits, [
    { name: "exemplo-a.service", sub: "failed" },
    { name: "exemplo-b.timer", sub: "failed" },
  ]);
  assert.deepEqual(h.kernel, { status: "needed", running: "7.0.1-exemplo", installed: ["6.12.5-lts", "7.0.2-exemplo"] });
  assert.deepEqual(h.orphans, ["pacote-orfao", "outro-orfao"]);
  assert.deepEqual(h.config.files, [
    { path: "/etc/exemplo.conf.pacnew", kind: "pacnew" },
    { path: "/etc/exemplo.d/lista.pacsave", kind: "pacsave" },
  ]);
  assert.equal(h.config.unreadableDirs, 3);
});

test("o kernel tem três estados, cada um no seu formato", () => {
  const sem = fixture();
  sem.kernel = { status: "not-needed" };
  assert.deepEqual(parse(sem).kernel, { status: "not-needed" });
  const incerto = fixture();
  incerto.kernel = { status: "unknown" };
  assert.deepEqual(parse(incerto).kernel, { status: "unknown" });
});

test("`kernel.status` desconhecido é erro (o contrato mudou)", () => {
  for (const valor of ["restart", "", "Needed", "needed ", null, 1, undefined]) {
    const data = fixture();
    data.kernel = { status: valor, running: "1.0", installed: ["2.0"] };
    rejects(data, "kernel.status", String(valor));
  }
});

test("`needed` exige o kernel em uso e a lista dos instalados", () => {
  for (const [campo, valor] of [
    ["running", undefined],
    ["running", 7],
    ["installed", undefined],
    ["installed", "6.12.5-lts"],
    ["installed", [1]],
  ]) {
    const data = fixture();
    data.kernel = { status: "needed", running: "1.0", installed: ["2.0"] };
    if (valor === undefined) delete data.kernel[campo];
    else data.kernel[campo] = valor;
    rejects(data, `kernel.${campo}`, `${campo}=${JSON.stringify(valor)}`);
  }
});

test("`failed_units` `null` (sem systemd) é diferente de `[]` (nenhuma falha)", () => {
  const sem = fixture();
  sem.failed_units = null;
  assert.equal(parse(sem).failedUnits, null);
  const vazio = fixture();
  vazio.failed_units = [];
  assert.deepEqual(parse(vazio).failedUnits, []);
});

test("unidade sem nome ou sem estado, ou `failed_units` que não é lista, é erro", () => {
  const semSub = fixture();
  semSub.failed_units = [{ name: "a.service" }];
  rejects(semSub, "failed_units[0].sub");
  const semNome = fixture();
  semNome.failed_units = [{ sub: "failed" }];
  rejects(semNome, "failed_units[0].name");
  const texto = fixture();
  texto.failed_units = "a.service";
  rejects(texto, "failed_units");
});

test("sem órfãos e sem achados de configuração é válido", () => {
  const data = fixture();
  data.orphans = [];
  data.config = { files: [], unreadable_dirs: 0 };
  const h = parse(data);
  assert.deepEqual(h.orphans, []);
  assert.deepEqual(h.config, { files: [], unreadableDirs: 0 });
});

test("`config.files[].kind` desconhecido é erro", () => {
  for (const valor of ["pacorig", "", "PACNEW", null, 1]) {
    const data = fixture();
    data.config.files[0].kind = valor;
    rejects(data, "kind", String(valor));
  }
});

test("sem o campo `config` (CLI anterior à 4ª verificação) é erro com o nome do campo", () => {
  const data = fixture();
  delete data.config;
  rejects(data, "config");
});

test("`unreadable_dirs` só aceita inteiro não negativo", () => {
  for (const valor of [-1, 1.5, "2", null, true, Number.MAX_SAFE_INTEGER + 2]) {
    const data = fixture();
    data.config.unreadable_dirs = valor;
    rejects(data, "unreadable_dirs", String(valor));
  }
  const zero = fixture();
  zero.config.unreadable_dirs = 0;
  assert.equal(parse(zero).config.unreadableDirs, 0);
});

test("órfão que não é texto é erro", () => {
  const data = fixture();
  data.orphans = ["ok", 7];
  rejects(data, "orphans[1]");
});

test("raiz que não é objeto, e texto que não é JSON, são erro", () => {
  for (const valor of ["[]", "null", "7", '"texto"', "isto não é json", ""]) {
    assert.throws(() => parse(valor), (e) => e.name === "HealthError", String(valor));
  }
});

test("campos desconhecidos são ignorados", () => {
  const data = fixture();
  data.novo = { qualquer: "coisa" };
  data.config.extra = 1;
  data.failed_units[0].extra = true;
  assert.equal(parse(data).failedUnits[0].name, "exemplo-a.service");
});
