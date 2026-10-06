/* @refresh reload */
// Configurations d'exécution (barre de titre : sélecteur, ▶, ■) : programmes détectés dans le
// projet et configurations enregistrées dans `.ideuh/run.toml`. Chaque lancement ouvre un
// onglet du terminal ; relancer une configuration déjà ouverte la redémarre dans son onglet.
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { createStore } from "solid-js/store";
import { api, type RunConfig, type RunConfigs } from "./api";
import { showView } from "./layout";
import { addTerminal, closeTerminal } from "./project";
import { reportError, state } from "./store";

export const [runConfigs, setRunConfigs] = createStore<RunConfigs>({ saved: [], detected: [], error: null });
/** Onglets de terminal en cours d'exécution, par configuration. */
export const [running, setRunning] = createStore<Record<string, boolean | undefined>>({});
const handles = new Map<number, { kill: () => void }>();

const selectedKey = (root: string) => `ideuh.run:${root}`;
const [selectedId, setSelectedId] = createSignal<string | null>(null);

export const allConfigs = () => [...runConfigs.saved, ...runConfigs.detected];
export const selectedConfig = () => allConfigs().find((c) => c.id === selectedId()) ?? allConfigs()[0] ?? null;

export function selectConfig(id: string) {
  setSelectedId(id);
  const root = state.project?.root;
  if (root) localStorage.setItem(selectedKey(root), id);
}

let loadedFor: string | null = null;

export async function refreshRunConfigs() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const list = await api.runConfigs(root);
    if (state.project?.root !== root) return;
    // `env` est omis quand il est vide.
    const withEnv = (c: RunConfig) => ({ ...c, env: c.env ?? {} });
    setRunConfigs({ ...list, saved: list.saved.map(withEnv), detected: list.detected.map(withEnv) });
    if (loadedFor !== root) {
      loadedFor = root;
      setSelectedId(localStorage.getItem(selectedKey(root)));
    }
  } catch (e) {
    reportError(e);
  }
}

export async function saveRunConfigs(configs: RunConfig[]) {
  const root = state.project?.root;
  if (!root) return;
  await api.runConfigsSave(root, configs);
  await refreshRunConfigs();
}

/** Terminal d'une configuration, s'il est ouvert. */
const terminalOf = (id: string) => state.terminals.find((t) => state.terminalInfo[t]?.run === id);

/** Lance (ou relance) une configuration dans un onglet du terminal. */
export function runConfig(config: RunConfig) {
  const root = state.project?.root;
  if (!root) return;
  selectConfig(config.id);
  const existing = terminalOf(config.id);
  if (existing !== undefined) closeTerminal(existing);
  addTerminal({
    cwd: config.cwd ? `${root}/${config.cwd}` : root,
    title: config.name,
    run: config.id,
    shellCommand: config.command,
    env: Object.entries(config.env),
  });
  showView("terminal");
}

/** Arrête l'exécution d'une configuration (son onglet reste ouvert, Entrée la relance). */
export function stopConfig(id: string) {
  const term = terminalOf(id);
  if (term !== undefined) handles.get(term)?.kill();
}

/** Suivi d'un terminal d'exécution (appelé par le panneau Terminal). */
export function trackRun(term: number, handle: { kill: () => void } | null) {
  if (handle) handles.set(term, handle);
  else handles.delete(term);
}

export function markRunning(term: number, on: boolean) {
  const id = state.terminalInfo[term]?.run;
  if (id) setRunning(id, on || undefined);
}

/** Les onglets fermés n'exécutent plus rien. */
export function forgetClosedRuns() {
  const open = new Set(state.terminals.map((t) => state.terminalInfo[t]?.run).filter(Boolean));
  for (const id of Object.keys(running)) if (!open.has(id)) setRunning(id, undefined);
}

export const [runEditorOpen, setRunEditorOpen] = createSignal(false);

createRoot(() => createEffect(on(() => state.terminals.length, forgetClosedRuns, { defer: true })));
