// Débogage d'une configuration d'exécution : adaptateur à utiliser, et arguments de la
// requête `launch`. Fonctions pures (testées) ; la session est menée par session.ts.
import type { RunConfig } from "../api";

export type Adapter = "codelldb" | "js-debug";

/** Découpage simple d'une ligne de commande (guillemets simples ou doubles). */
export function splitCommand(line: string): string[] {
  const out: string[] = [];
  let cur = "";
  let quote: string | null = null;
  let has = false;
  for (const ch of line.trim()) {
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      has = true;
    } else if (/\s/.test(ch)) {
      if (cur || has) out.push(cur);
      cur = "";
      has = false;
    } else cur += ch;
  }
  if (cur || has) out.push(cur);
  return out;
}

const JS_RUNNERS = ["npm", "pnpm", "yarn", "bun", "node", "npx"];

/** Adaptateur capable de déboguer la configuration, s'il y en a un. */
export function adapterFor(config: RunConfig): Adapter | null {
  const [tool, sub] = splitCommand(config.command);
  if (tool === "cargo" && (sub === "run" || sub === "test")) return "codelldb";
  if (tool && JS_RUNNERS.includes(tool)) return "js-debug";
  return null;
}

/** Programme Rust à compiler : arguments de `cargo` (sans `--message-format`) et du programme. */
export function cargoPlan(command: string): { build: string[]; args: string[] } | null {
  const words = splitCommand(command);
  if (words[0] !== "cargo") return null;
  const dash = words.indexOf("--");
  const own = dash < 0 ? words.slice(1) : words.slice(1, dash);
  const args = dash < 0 ? [] : words.slice(dash + 1);
  const [sub, ...rest] = own;
  if (sub === "run") return { build: ["build", ...rest], args };
  if (sub === "test") {
    // Filtre de tests (premier argument libre) : transmis au binaire de test.
    const filter = rest.filter((r) => !r.startsWith("-"));
    const flags = rest.filter((r) => r.startsWith("-"));
    return { build: ["test", "--no-run", ...flags], args: [...filter, ...args] };
  }
  return null;
}

export interface LaunchContext {
  /** Dossier de travail absolu. */
  cwd: string;
  /** Exécutable compilé (Rust). */
  program?: string;
  /** Node géré par IDEuh : dossier `bin` et PATH à donner au programme. */
  nodeBin?: string;
  path?: string;
}

/** Arguments de la requête `launch` de l'adaptateur. */
export function launchArgs(config: RunConfig, adapter: Adapter, ctx: LaunchContext): Record<string, unknown> {
  if (adapter === "codelldb") {
    const plan = cargoPlan(config.command);
    return {
      type: "lldb",
      request: "launch",
      name: config.name,
      program: ctx.program,
      args: plan?.args ?? [],
      cwd: ctx.cwd,
      env: config.env,
      // Sortie du programme dans la console de débogage.
      terminal: "console",
      sourceLanguages: ["rust"],
    };
  }
  const [runner, ...rest] = splitCommand(config.command);
  // npm et node : ceux du Node géré (celui du système peut manquer à une app lancée du bureau).
  const managed = ctx.nodeBin && (runner === "npm" || runner === "node" || runner === "npx");
  return {
    type: "pwa-node",
    request: "launch",
    name: config.name,
    runtimeExecutable: managed ? `${ctx.nodeBin}/${runner}` : runner,
    runtimeArgs: rest,
    cwd: ctx.cwd,
    env: { ...config.env, ...(ctx.path ? { PATH: ctx.path } : {}) },
    console: "internalConsole",
    outputCapture: "std",
    skipFiles: ["<node_internals>/**"],
    // Cartes de source du projet seulement (pas celles de npm ni des dépendances).
    resolveSourceMapLocations: [`${ctx.cwd}/**`, "!**/node_modules/**"],
  };
}
