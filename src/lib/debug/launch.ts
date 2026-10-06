// Débogage d'une configuration d'exécution : adaptateur à utiliser, et arguments de la
// requête `launch`. Fonctions pures (testées) ; la session est menée par session.ts.
import type { RunConfig } from "../api";

export type Adapter = "codelldb" | "js-debug" | "netcoredbg";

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
  if (dotnetPlan(config.command)) return "netcoredbg";
  if (tool && JS_RUNNERS.includes(tool)) return "js-debug";
  return null;
}

/** Programme .NET à déboguer : jeu Godot en C#, ou `dotnet run`. */
export interface DotnetPlan {
  /** Arguments de `dotnet` pour compiler avant le lancement (`build …`), s'il y a lieu. */
  build: string[] | null;
  /** Programme hôte lancé tel quel (Godot), à chercher dans le PATH. */
  host?: string;
  /** `dotnet run` : projet dont l'assemblage est lancé ("" : celui du dossier). */
  project?: string;
  args: string[];
}

const isGodot = (tool: string) => /^godot/i.test(tool.split("/").pop() ?? "");

/** Arguments de `dotnet build` pour le débogueur : verbosité par défaut (les lignes
 *  `Projet -> chemin.dll` indiquent les assemblages produits). */
function debugBuild(args: string[]): string[] {
  const out: string[] = [];
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "--nologo" || /^-(v|-?verbosity):/.test(a)) continue;
    if (a === "-v" || a === "--verbosity") {
      i++;
      continue;
    }
    out.push(a);
  }
  return out;
}

/**
 * Commande .NET déboguable : `[dotnet build … &&] godot …` (jeu Godot, compilé d'abord
 * car Godot hors éditeur ne compile pas le C#), ou `dotnet run [--project P] [-- args]`.
 */
export function dotnetPlan(command: string): DotnetPlan | null {
  const segments = command
    .split("&&")
    .map(splitCommand)
    .filter((w) => w.length);
  if (segments.length === 0 || segments.length > 2) return null;
  const last = segments[segments.length - 1];
  const pre = segments.length === 2 ? segments[0] : null;
  if (pre && !(pre[0] === "dotnet" && pre[1] === "build")) return null;
  const build = pre ? debugBuild(pre.slice(1)) : null;
  if (isGodot(last[0])) return { build, host: last[0], args: last.slice(1) };
  if (pre || last[0] !== "dotnet" || last[1] !== "run") return null;
  // dotnet run : options de compilation reprises, celles du lancement ignorées.
  const dash = last.indexOf("--");
  const own = dash < 0 ? last.slice(2) : last.slice(2, dash);
  let project = "";
  const flags: string[] = [];
  for (let i = 0; i < own.length; i++) {
    const a = own[i];
    if (a === "--project" || a === "-p") project = own[++i] ?? "";
    else if (["-c", "--configuration", "-f", "--framework", "-r", "--runtime"].includes(a))
      flags.push(a, own[++i] ?? "");
  }
  return {
    build: ["build", ...(project ? [project] : []), ...flags],
    project,
    args: dash < 0 ? [] : last.slice(dash + 1),
  };
}

/** Assemblage à lancer parmi ceux produits par `dotnet build` : celui du projet, sinon le dernier. */
export function pickAssembly(outputs: { project: string; path: string }[], project: string): string | null {
  const name =
    project
      .split("/")
      .pop()
      ?.replace(/\.(cs|fs)proj$/, "") ?? "";
  const own = name ? outputs.filter((o) => o.project === name) : [];
  return (own.length ? own : outputs).at(-1)?.path ?? null;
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
  /** Exécutable compilé (Rust), assemblage ou hôte (Godot) pour .NET. */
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
  if (adapter === "netcoredbg") {
    return {
      type: "coreclr",
      request: "launch",
      name: config.name,
      program: ctx.program,
      args: dotnetPlan(config.command)?.args ?? [],
      cwd: ctx.cwd,
      env: config.env,
      stopAtEntry: false,
      justMyCode: true,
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
