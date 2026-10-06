/* @refresh reload */
// Session de débogage : lancement d'une configuration sous son adaptateur, points d'arrêt,
// arrêts (pile d'appels, variables), pas à pas, console. Une seule session à la fois.
// js-debug ouvre une session enfant (`startDebugging`) qui porte le programme : c'est elle
// qui reçoit points d'arrêt, arrêts et commandes.
import { Channel, invoke } from "@tauri-apps/api/core";
import { createStore, produce, reconcile } from "solid-js/store";
import { ask } from "@tauri-apps/plugin-dialog";
import type { RunConfig } from "../api";
import { t } from "../i18n";
import { showView } from "../layout";
import { notify, reportError, state } from "../store";
import { openAt } from "../tabs";
import { breakpoints, onBreakpointsChange } from "./breakpoints";
import { DapConnection } from "./connection";
import { adapterFor, cargoPlan, dotnetPlan, launchArgs, pickAssembly, type Adapter } from "./launch";

export type DebugStatus = "idle" | "starting" | "running" | "stopped";

export interface Frame {
  id: number;
  name: string;
  path: string | null;
  line: number;
  column: number;
}

export interface Variable {
  name: string;
  value: string;
  type?: string;
  variablesReference: number;
}

export interface ConsoleLine {
  kind: "out" | "err" | "info" | "input" | "result" | "error";
  text: string;
}

interface DebugState {
  status: DebugStatus;
  name: string;
  configId: string | null;
  /** Étape du lancement (installation, compilation…), affichée pendant `starting`. */
  phase: string;
  threadId: number | null;
  threads: { id: number; name: string }[];
  frames: Frame[];
  frameId: number | null;
  scopes: { name: string; variablesReference: number }[];
  /** Enfants de chaque variable dépliée (par `variablesReference`). */
  children: Record<number, Variable[] | undefined>;
  console: ConsoleLine[];
  /** Ligne où le programme est arrêté (cadre choisi). */
  current: { path: string; line: number } | null;
}

const initial = (): DebugState => ({
  status: "idle",
  name: "",
  configId: null,
  phase: "",
  threadId: null,
  threads: [],
  frames: [],
  frameId: null,
  scopes: [],
  children: {},
  console: [],
  current: null,
});

export const [debug, setDebug] = createStore<DebugState>(initial());

/** Connexions ouvertes (parent puis enfants), et celle qui porte le programme. */
let connections: DapConnection[] = [];
let target: DapConnection | null = null;
let lastConfig: RunConfig | null = null;
let currentAdapter: Adapter | null = null;
let stopping = false;

const MAX_CONSOLE = 5000;
function print(kind: ConsoleLine["kind"], text: string) {
  setDebug(
    "console",
    produce((lines) => {
      lines.push({ kind, text });
      if (lines.length > MAX_CONSOLE) lines.splice(0, lines.length - MAX_CONSOLE);
    }),
  );
}

export const isDebugging = () => debug.status !== "idle";
export const canDebug = (config: RunConfig | null) => !!config && adapterFor(config) !== null;

// ---------------------------------------------------------------------------
// Adaptateurs (installés par la boîte à outils)
// ---------------------------------------------------------------------------

interface InstallEvent {
  phase: "download" | "extract" | "setup" | "done";
  component: string;
  received?: number;
  total?: number;
}

async function ensureAdapter(adapter: Adapter): Promise<boolean> {
  const status = await invoke<{ id: string; name: string; installed: boolean; download: number }[]>("debugger_status");
  const s = status.find((x) => x.id === adapter);
  if (!s || s.installed) return !!s;
  const ok = await ask(t("debug.install.message", { name: s.name, size: Math.ceil(s.download / 1e6) }), {
    title: t("debug.install.title"),
    okLabel: t("debug.install.ok"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return false;
  const channel = new Channel<InstallEvent>();
  channel.onmessage = (e) => {
    if (e.phase === "download" && e.total)
      setDebug(
        "phase",
        t("debug.phase.download", { name: e.component, pct: Math.round((100 * e.received!) / e.total) }),
      );
    else if (e.phase === "extract") setDebug("phase", t("debug.phase.extract", { name: e.component }));
  };
  setDebug("phase", t("debug.phase.install"));
  await invoke("debugger_install", { id: adapter, onEvent: channel });
  return true;
}

// ---------------------------------------------------------------------------
// Lancement
// ---------------------------------------------------------------------------

/** Débogue une configuration d'exécution (la session précédente est arrêtée). */
export async function startDebug(config: RunConfig) {
  const root = state.project?.root;
  const adapter = adapterFor(config);
  if (!root || !adapter) return notify(t("debug.unsupported"));
  if (isDebugging()) await stopDebug();
  lastConfig = config;
  currentAdapter = adapter;
  setDebug(reconcile({ ...initial(), status: "starting", name: config.name, configId: config.id }));
  showView("debug");
  const cwd = config.cwd ? `${root}/${config.cwd}` : root;
  try {
    if (!(await ensureAdapter(adapter))) return reset();
    let program: string | undefined;
    let node: { nodeBin: string; path: string } | undefined;
    if (adapter === "codelldb") {
      const plan = cargoPlan(config.command)!;
      setDebug("phase", t("debug.phase.build"));
      print("info", `$ cargo ${plan.build.join(" ")}`);
      program = await invoke<string>("debug_cargo_build", { root, cwd: config.cwd, args: plan.build });
    } else if (adapter === "netcoredbg") {
      program = await dotnetProgram(root, config);
    } else {
      node = await invoke("debug_node_env");
    }
    setDebug("phase", t("debug.phase.adapter"));
    const parent = await DapConnection.start(root, adapter);
    connections = [parent];
    const args = launchArgs(config, adapter, { cwd, program, nodeBin: node?.nodeBin, path: node?.path });
    await initialize(parent, ADAPTER_IDS[adapter], args, adapter !== "js-debug");
  } catch (e) {
    print("error", String(e));
    reportError(e);
    await stopDebug();
  }
}

const ADAPTER_IDS: Record<Adapter, string> = { codelldb: "lldb", "js-debug": "pwa-node", netcoredbg: "coreclr" };

/** .NET : compile (`dotnet build`), puis renvoie l'hôte (Godot) ou l'assemblage à lancer. */
async function dotnetProgram(root: string, config: RunConfig): Promise<string> {
  const plan = dotnetPlan(config.command)!;
  let outputs: { project: string; path: string }[] = [];
  if (plan.build) {
    setDebug("phase", t("debug.phase.build"));
    print("info", `$ dotnet ${plan.build.join(" ")}`);
    outputs = await invoke("debug_dotnet_build", { root, cwd: config.cwd, args: plan.build });
  }
  if (plan.host) return invoke<string>("debug_find_program", { root, cwd: config.cwd, name: plan.host });
  const assembly = pickAssembly(outputs, plan.project ?? "");
  if (!assembly) throw new Error(t("debug.noAssembly"));
  return assembly;
}

/** Initialise une connexion puis la lance ; `isTarget` : elle porte le programme. */
async function initialize(conn: DapConnection, adapterID: string, args: Record<string, unknown>, isTarget: boolean) {
  wire(conn);
  if (isTarget) target = conn;
  await conn.request("initialize", {
    clientID: "ideuh",
    clientName: "IDEuh",
    adapterID,
    pathFormat: "path",
    linesStartAt1: true,
    columnsStartAt1: true,
    supportsVariableType: true,
    supportsRunInTerminalRequest: false,
    supportsStartDebuggingRequest: true,
    locale: navigator.language,
  });
  // La configuration (points d'arrêt) suit l'événement `initialized` ; la réponse à
  // `launch` n'arrive qu'après `configurationDone`.
  await conn.request("launch", args);
  if (isTarget) setDebug("status", "running");
}

function wire(conn: DapConnection) {
  conn.onEvent = (event, body) => void onEvent(conn, event, body);
  // Journal technique de l'adaptateur : console du navigateur seulement (ses erreurs
  // utiles arrivent aussi en événements `output`).
  conn.onLog = (line) => line.trim() && console.debug("[dap]", line);
  conn.onReverse = async (command, args) => {
    if (command === "startDebugging") {
      // js-debug : le programme vit dans une session enfant, sur une nouvelle connexion.
      const child = await DapConnection.child(conn);
      connections.push(child);
      void initialize(child, "pwa-node", args.configuration, true).catch((e) => print("error", String(e)));
      return {};
    }
    throw new Error(`requête non prise en charge : ${command}`);
  };
  conn.onExit = () => {
    if (conn === connections[0] && !stopping) void stopDebug();
  };
}

async function onEvent(conn: DapConnection, event: string, body: Record<string, any>) {
  switch (event) {
    case "initialized":
      await sendAllBreakpoints(conn);
      await conn.request("setExceptionBreakpoints", { filters: [] }).catch(() => {});
      await conn.request("configurationDone").catch(() => {});
      break;
    case "output": {
      const text = String(body.output ?? "").replace(/\n$/, "");
      if (body.category === "telemetry" || !text) return;
      print(body.category === "stderr" ? "err" : body.category === "console" ? "info" : "out", text);
      break;
    }
    case "stopped":
      if (conn !== target) return;
      await onStopped(body.threadId ?? debug.threadId, body.reason ?? "");
      break;
    case "continued":
      if (conn !== target) return;
      setDebug({ status: "running", frames: [], scopes: [], children: {}, current: null, frameId: null });
      break;
    case "exited":
      if (conn === target) print("info", t("debug.exited", { code: body.exitCode ?? "?" }));
      break;
    case "terminated":
      if (conn === target || conn === connections[0]) await stopDebug();
      break;
  }
}

async function onStopped(threadId: number | null, reason: string) {
  if (!target) return;
  setDebug({ status: "stopped", threadId });
  const { threads } = await target.request("threads").catch(() => ({ threads: [] }));
  setDebug("threads", threads ?? []);
  const thread = threadId ?? threads?.[0]?.id ?? null;
  if (thread === null) return;
  setDebug("threadId", thread);
  const trace = await target.request("stackTrace", { threadId: thread, startFrame: 0, levels: 50 }).catch(() => null);
  const raw: any[] = trace?.stackFrames ?? [];
  // Sources absentes (bibliothèques compilées ailleurs) : cadres externes, non ouvrables.
  const paths = [...new Set(raw.map((f) => f.source?.path).filter(Boolean))] as string[];
  const exist = await invoke<boolean[]>("debug_paths_exist", { paths }).catch(() => paths.map(() => true));
  const present = new Set(paths.filter((_, i) => exist[i]));
  const frames: Frame[] = raw.map((f) => ({
    id: f.id,
    name: f.name,
    path: present.has(f.source?.path) ? f.source.path : null,
    line: f.line,
    column: f.column,
  }));
  setDebug("frames", frames);
  print("info", t("debug.stopped", { reason }));
  const first = frames.find((f) => f.path) ?? frames[0];
  if (first) await selectFrame(first);
}

/** Choisit un cadre de la pile : son fichier s'ouvre à la ligne, ses variables s'affichent. */
export async function selectFrame(frame: Frame) {
  if (!target) return;
  setDebug({ frameId: frame.id, children: {}, current: frame.path ? { path: frame.path, line: frame.line } : null });
  if (frame.path)
    openAt(frame.path, {
      startLineNumber: frame.line,
      startColumn: 1,
      endLineNumber: frame.line,
      endColumn: 1,
    });
  const res = await target.request("scopes", { frameId: frame.id }).catch(() => ({ scopes: [] }));
  const scopes = (res.scopes ?? []).map((s: any) => ({ name: s.name, variablesReference: s.variablesReference }));
  setDebug("scopes", scopes);
  // Premier groupe (variables locales) déplié d'office.
  if (scopes[0]) await expandVariables(scopes[0].variablesReference);
}

/** Charge les enfants d'une variable ou d'un groupe. */
export async function expandVariables(ref: number) {
  if (!target || !ref || debug.children[ref]) return;
  const res = await target.request("variables", { variablesReference: ref }).catch(() => ({ variables: [] }));
  setDebug(
    "children",
    ref,
    (res.variables ?? []).map((v: any) => ({
      name: v.name,
      value: v.value,
      type: v.type,
      variablesReference: v.variablesReference,
    })),
  );
}

export const collapseVariables = (ref: number) => setDebug("children", ref, undefined);

// ---------------------------------------------------------------------------
// Points d'arrêt
// ---------------------------------------------------------------------------

async function sendBreakpoints(conn: DapConnection, path: string) {
  const lines = breakpoints[path] ?? [];
  await conn
    .request("setBreakpoints", { source: { path }, breakpoints: lines.map((line) => ({ line })), lines })
    .catch((e) => print("error", `${path} : ${e}`));
}

async function sendAllBreakpoints(conn: DapConnection) {
  for (const path of Object.keys(breakpoints)) await sendBreakpoints(conn, path);
}

onBreakpointsChange((path) => {
  for (const conn of connections) if (!conn.exited) void sendBreakpoints(conn, path);
});

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

const threadArgs = () => ({ threadId: debug.threadId ?? debug.threads[0]?.id ?? 0 });
const command = (name: string) => () => {
  if (!target) return;
  void target.request(name, threadArgs()).catch((e) => print("error", String(e)));
};

export const continueRun = command("continue");
export const pause = command("pause");
export const stepOver = command("next");
export const stepIn = command("stepIn");
export const stepOut = command("stepOut");

/** Évalue une expression dans le cadre choisi (console). */
export async function evaluate(expression: string) {
  if (!expression.trim()) return;
  print("input", expression);
  if (!target) return print("error", t("debug.noSession"));
  try {
    // CodeLLDB lit la console comme des commandes LLDB : une expression s'évalue en « watch ».
    const context = currentAdapter === "codelldb" ? "watch" : "repl";
    const res = await target.request("evaluate", { expression, frameId: debug.frameId ?? undefined, context });
    print("result", res.result);
  } catch (e) {
    print("error", String(e));
  }
}

function reset() {
  connections = [];
  target = null;
  setDebug({
    status: "idle",
    phase: "",
    threads: [],
    frames: [],
    scopes: [],
    children: {},
    current: null,
    frameId: null,
  });
}

/** Arrête le programme débogué et ferme les adaptateurs. */
export async function stopDebug() {
  if (stopping) return;
  stopping = true;
  const all = connections;
  try {
    for (const conn of [...all].reverse()) {
      if (conn.exited) continue;
      await Promise.race([
        conn.request("disconnect", { terminateDebuggee: true }).catch(() => {}),
        new Promise((r) => setTimeout(r, 1500)),
      ]);
    }
  } finally {
    for (const conn of all) conn.stop();
    if (debug.status !== "idle") print("info", t("debug.ended"));
    reset();
    stopping = false;
  }
}

export async function restartDebug() {
  const config = lastConfig;
  await stopDebug();
  if (config) await startDebug(config);
}
