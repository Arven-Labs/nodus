// O contrato do `nodusctl health --json` visto pela GUI (ADR 0026, 0035 e 0036). Formato: `crates/nodus-core/src/health.rs`.
//
// ESQUELETO: só os tipos e um parser que sempre recusa (a implementação vem no commit seguinte, depois da prova de falha).

import { ParseError } from "./parse.ts";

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
  config: { files: ConfigFile[]; unreadableDirs: number };
}

export class HealthError extends ParseError {
  name = "HealthError";
}

export function parseHealth(jsonText: string): Health {
  throw new HealthError(`esqueleto: ${jsonText.length}`);
}
