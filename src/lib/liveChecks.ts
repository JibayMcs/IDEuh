// Journal des vérifications d'un nœud (crates/ideuh-core/src/gates.rs : live_mark) : la sortie des
// gates au fil de l'eau, entre des lignes de marqueurs (séparateur U+001E puis un objet JSON).
import type { GateCause } from "./api";

const MARK = "\u001e";

export interface LiveGate {
  name: string;
  command: string;
  /** Début, en millisecondes Unix. */
  start: number;
  /** Fin ; absente tant que la gate tourne (ou si elle a été interrompue sans marqueur). */
  end?: number;
  passed?: boolean;
  code?: number | null;
  ms?: number;
  cancelled?: boolean;
  cause?: GateCause;
  cleanupConfirmed?: boolean;
  pid?: number;
  /** Scope systemd ; absent : groupe de processus `pid`. */
  scope?: string;
  /** Lancement impossible (commande introuvable…). */
  error?: string | null;
  output: string;
}

export interface LiveNote {
  kind: string;
  detail?: string;
  /** Attente d'une ressource : la gate qui attend, et les ressources attendues. */
  gate?: string;
  resource?: string;
  at: number;
}

/** Étape : vérifications, réparation, relecture, file d'intégration, intégration… */
export interface LivePhase {
  /** `verify`, `repair`, `review`, `queue`, `shell` ou `integrate:<branche>`. */
  kind: string;
  at: number;
  notes: LiveNote[];
  gates: LiveGate[];
}

export function parseLive(text: string): LivePhase[] {
  const phases: LivePhase[] = [];
  let gate: LiveGate | null = null;
  let lines: string[] = [];
  const phase = () => {
    if (!phases.length) phases.push({ kind: "verify", at: 0, notes: [], gates: [] });
    return phases[phases.length - 1];
  };
  const flush = () => {
    if (gate) gate.output = lines.join("\n").trim();
  };
  for (const line of text.split("\n")) {
    if (!line.startsWith(MARK)) {
      if (gate) lines.push(line);
      continue;
    }
    let m: Record<string, unknown>;
    try {
      m = JSON.parse(line.slice(1));
    } catch {
      continue;
    }
    const at = typeof m.at === "number" ? m.at : 0;
    if (typeof m.phase === "string") {
      flush();
      gate = null;
      phases.push({ kind: m.phase, at, notes: [], gates: [] });
    } else if (typeof m.start === "string") {
      flush();
      lines = [];
      gate = { name: m.start, command: String(m.command ?? ""), start: at, output: "" };
      phase().gates.push(gate);
    } else if (typeof m.process === "string") {
      if (gate && gate.name === m.process) {
        if (typeof m.pid === "number") gate.pid = m.pid;
        if (typeof m.scope === "string") gate.scope = m.scope;
      }
    } else if (typeof m.end === "string") {
      if (gate && gate.name === m.end) {
        flush();
        Object.assign(gate, {
          end: at,
          passed: m.passed === true,
          code: (m.code as number | null | undefined) ?? null,
          ms: typeof m.ms === "number" ? m.ms : at - gate.start,
          cancelled: m.cancelled === true,
          cause: m.cause as GateCause | undefined,
          cleanupConfirmed: typeof m.cleanupConfirmed === "boolean" ? m.cleanupConfirmed : undefined,
          error: (m.error as string | null | undefined) ?? null,
        });
      }
      gate = null;
    } else if (typeof m.note === "string") {
      const text = (v: unknown) => (typeof v === "string" ? v : undefined);
      phase().notes.push({ kind: m.note, detail: text(m.detail), gate: text(m.gate), resource: text(m.resource), at });
    }
  }
  flush();
  return phases;
}
