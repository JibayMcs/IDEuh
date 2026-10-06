/* @refresh reload */
// Points d'arrêt, par fichier (lignes à partir de 1), mémorisés par projet.
import { createEffect, createRoot } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { state } from "../store";

export const [breakpoints, setBreakpoints] = createStore<Record<string, number[] | undefined>>({});
const listeners = new Set<(path: string) => void>();
const key = (root: string) => `ideuh.breakpoints:${root}`;

/** Avertit (session de débogage en cours) qu'un fichier a changé de points d'arrêt. */
export function onBreakpointsChange(listener: (path: string) => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function toggleBreakpoint(path: string, line: number) {
  const lines = breakpoints[path] ?? [];
  const next = lines.includes(line) ? lines.filter((l) => l !== line) : [...lines, line].sort((a, b) => a - b);
  setBreakpoints(path, next.length ? next : undefined);
  for (const l of listeners) l(path);
}

export function clearBreakpoints() {
  const paths = Object.keys(breakpoints);
  setBreakpoints(reconcile({}));
  for (const p of paths) for (const l of listeners) l(p);
}

createRoot(() => {
  let loadedFor: string | undefined;
  createEffect(() => {
    const root = state.project?.root;
    if (root === loadedFor) return;
    loadedFor = root;
    let saved: Record<string, number[]> = {};
    try {
      saved = root ? JSON.parse(localStorage.getItem(key(root)) ?? "{}") : {};
    } catch {
      /* illisible : aucun point d'arrêt */
    }
    setBreakpoints(reconcile(saved));
  });
  createEffect(() => {
    const data = JSON.stringify(breakpoints);
    if (loadedFor) localStorage.setItem(key(loadedFor), data);
  });
});
