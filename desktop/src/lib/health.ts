// O contrato do `nodusctl health --json` visto pela GUI (ADR 0026, 0035 e 0036). Formato: `crates/nodus-core/src/health.rs`.
//
// A raiz é um objeto. `kernel.status` só pode ser um dos três valores conhecidos e `config.files[].kind` só `pacnew` ou `pacsave`:
// outro valor quer dizer que o contrato mudou, e falhar alto é mais seguro que mostrar "tudo certo" por não reconhecer o valor.
// `failed_units` é `null` quando não há `systemctl` (sem systemd), diferente de `[]` (nenhuma falha). `config` ausente quer dizer
// uma CLI anterior à 4ª verificação. Nomes de unidade, pacote, kernel e caminhos vêm do sistema: dado externo, só texto.

import { array, count, field, object, ParseError, text } from "./parse.ts";

export type KernelState =
  | { status: "not-needed" }
  | { status: "needed"; running: string; installed: string[] }
  | { status: "unknown" };

export interface FailedUnit {
  name: string;
  sub: string;
}

export type ConfigFileKind = "pacnew" | "pacsave";

export interface ConfigFile {
  path: string;
  kind: ConfigFileKind;
}

export interface Health {
  /** `null`: sem `systemctl` (sem systemd); `[]` é "nenhuma falha". */
  failedUnits: FailedUnit[] | null;
  kernel: KernelState;
  orphans: string[];
  /** `unreadableDirs`: pastas de `/etc` que a CLI não pôde varrer (sem permissão ou fundas demais). */
  config: { files: ConfigFile[]; unreadableDirs: number };
}

export class HealthError extends ParseError {
  name = "HealthError";
}

export function parseHealth(jsonText: string): Health {
  try {
    return parseHealthFields(jsonText);
  } catch (error) {
    if (error instanceof ParseError && !(error instanceof HealthError)) throw new HealthError(error.message);
    throw error;
  }
}

function kernelState(value: unknown): KernelState {
  const kernel = object(value, "kernel");
  const status = field(kernel, "status", "kernel.");
  if (status === "not-needed" || status === "unknown") return { status };
  if (status === "needed") {
    return {
      status,
      running: text(field(kernel, "running", "kernel."), "kernel.running"),
      installed: array(field(kernel, "installed", "kernel."), "kernel.installed").map((item, i) =>
        text(item, `kernel.installed[${i}]`),
      ),
    };
  }
  throw new HealthError('campo `kernel.status`: esperava "not-needed", "needed" ou "unknown"');
}

function configFileKind(value: unknown, path: string): ConfigFileKind {
  if (value === "pacnew" || value === "pacsave") return value;
  throw new HealthError(`campo \`${path}\`: esperava "pacnew" ou "pacsave"`);
}

function parseHealthFields(jsonText: string): Health {
  let raw: unknown;
  try {
    raw = JSON.parse(jsonText);
  } catch {
    throw new HealthError("a saída do nodusctl não é JSON");
  }
  const root = object(raw, "(raiz)");
  const failedUnits = field(root, "failed_units", "");
  const config = object(field(root, "config", ""), "config");
  return {
    failedUnits:
      failedUnits === null
        ? null
        : array(failedUnits, "failed_units").map((item, i) => {
            const at = `failed_units[${i}].`;
            const unit = object(item, `failed_units[${i}]`);
            return {
              name: text(field(unit, "name", at), `${at}name`),
              sub: text(field(unit, "sub", at), `${at}sub`),
            };
          }),
    kernel: kernelState(field(root, "kernel", "")),
    orphans: array(field(root, "orphans", ""), "orphans").map((item, i) => text(item, `orphans[${i}]`)),
    config: {
      files: array(field(config, "files", "config."), "config.files").map((item, i) => {
        const at = `config.files[${i}].`;
        const file = object(item, `config.files[${i}]`);
        return {
          path: text(field(file, "path", at), `${at}path`),
          kind: configFileKind(field(file, "kind", at), `${at}kind`),
        };
      }),
      unreadableDirs:
        typeof field(config, "unreadable_dirs", "config.") === "number"
          ? (field(config, "unreadable_dirs", "config.") as number)
          : count(field(config, "unreadable_dirs", "config."), "config.unreadable_dirs"),
    },
  };
}
