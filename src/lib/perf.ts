// Sonde de performance, toujours active et peu coûteuse : nombre et durée des événements du
// cœur et des commandes, retard du thread JS, taille du DOM. Un relevé par fenêtre de 30 s est
// écrit dans ~/.cache/ideuh/perf-<onglet>.json (avec les dix précédents) : de quoi voir ce qui
// occupe l'interface quand elle rame, sans outils de développement.
import { invoke } from "@tauri-apps/api/core";

type Stat = { n: number; ms: number; max: number };
type Window = { events: Map<string, Stat>; commands: Map<string, Stat>; lagMs: number; stalls: number };

const PERIOD = 30_000;
const fresh = (): Window => ({ events: new Map(), commands: new Map(), lagMs: 0, stalls: 0 });
let current = fresh();
const history: unknown[] = [];
const listeners = new Map<string, number>();

function add(map: Map<string, Stat>, name: string, ms: number) {
  const s = map.get(name) ?? map.set(name, { n: 0, ms: 0, max: 0 }).get(name)!;
  s.n++;
  s.ms += ms;
  if (ms > s.max) s.max = ms;
}

/** Durée du traitement synchrone d'un événement du cœur. */
export const recordEvent = (name: string, ms: number) => add(current.events, name, ms);
/** Aller-retour d'une commande (attente du cœur comprise). */
export const recordCommand = (name: string, ms: number) => add(current.commands, name, ms);
/** Écoutes en place par événement : une hausse continue trahit une fuite. */
export const countListener = (name: string, delta: number) => listeners.set(name, (listeners.get(name) ?? 0) + delta);

/** `invoke` chronométré. */
export function timedInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const t = performance.now();
  return invoke<T>(cmd, args).finally(() => recordCommand(cmd, performance.now() - t));
}

const top = (map: Map<string, Stat>) =>
  [...map]
    .sort((a, b) => b[1].ms - a[1].ms)
    .slice(0, 25)
    .map(([name, s]) => ({ name, n: s.n, ms: Math.round(s.ms), max: Math.round(s.max) }));

function flush(label: string) {
  const w = current;
  current = fresh();
  history.push({
    at: new Date().toISOString(),
    // Part des 30 s où le thread JS était occupé au point de retarder un minuteur.
    busyPct: Math.round((w.lagMs / PERIOD) * 100),
    // Blocages de plus de 50 ms : saccades visibles.
    stalls: w.stalls,
    focused: document.hasFocus(),
    domNodes: document.getElementsByTagName("*").length,
    events: top(w.events),
    commands: top(w.commands),
    listeners: Object.fromEntries([...listeners].filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1])),
  });
  if (history.length > 10) history.shift();
  void invoke("perf_dump", { label, json: JSON.stringify(history, null, 1) }).catch(() => {});
}

export function startPerfProbe(label: string) {
  // Retard d'un minuteur de 250 ms : le temps où le thread n'a pas pu le servir.
  let expected = performance.now() + 250;
  setInterval(() => {
    const now = performance.now();
    const late = Math.max(0, now - expected);
    current.lagMs += late;
    if (late > 50) current.stalls++;
    expected = now + 250;
  }, 250);
  setInterval(() => flush(label), PERIOD);
}
