// Édition d'un graphe de tâches, sans effet de bord : chaque fonction rend une nouvelle liste
// de nœuds. Un lien « A → B » signifie que B dépend de A.
import { CLAUDE_MODELS, type Executor, type GraphConfig, type GraphNode, type NodeKind, type PlannedTask } from "./api";

export type EditNode = PlannedTask & {
  model: string | null;
  executor: Executor | null;
  x: number | null;
  y: number | null;
};

/** Exécuteur de l'agent d'un nœud. */
export const agentExecutor = (node: { executor: Executor | null }, config: GraphConfig): Executor =>
  node.executor ?? config.executor;

/** Modèle de l'agent d'un nœud, selon la même règle que le backend : `null` = modèle par défaut
 *  de l'exécuteur (un alias de Claude ne veut rien dire pour Codex ou un modèle local). */
export function agentModel(node: { model: string | null; executor: Executor | null }, config: GraphConfig) {
  const model = (node.model ?? config.agentModel).trim();
  if (!model) return null;
  if (agentExecutor(node, config) !== "claude" && CLAUDE_MODELS.includes(model)) return null;
  return model;
}

/** Identifiant libre le plus court : n1, n2… */
export function newNodeId(nodes: { id: string }[]): string {
  const used = new Set(nodes.map((n) => n.id));
  let k = 1;
  while (used.has(`n${k}`)) k++;
  return `n${k}`;
}

/** Nœud vierge d'un type donné. */
export function blankNode(
  kind: NodeKind,
  id: string,
  title: string,
  at?: { x: number; y: number },
  repo = "",
): EditNode {
  return {
    id,
    title,
    goal: "",
    kind,
    repo,
    command: kind === "shell" ? "" : null,
    depends: [],
    paths: [],
    locks: [],
    acceptance: [],
    checks: [],
    readOnlyPaths: [],
    risk: "low",
    model: null,
    executor: null,
    x: at?.x ?? null,
    y: at?.y ?? null,
  };
}

/** `to` dépend-il déjà, directement ou non, de `from` ? */
function reaches(nodes: EditNode[], from: string, to: string): boolean {
  const deps = new Map(nodes.map((n) => [n.id, n.depends]));
  const stack = [to];
  const seen = new Set<string>();
  while (stack.length) {
    const id = stack.pop()!;
    if (id === from) return true;
    if (seen.has(id)) continue;
    seen.add(id);
    stack.push(...(deps.get(id) ?? []));
  }
  return false;
}

export type LinkRefusal = "self" | "exists" | "cycle";

/** Pourquoi le lien `from → to` est impossible, ou `null` s'il est valide. */
export function linkRefusal(nodes: EditNode[], from: string, to: string): LinkRefusal | null {
  if (from === to) return "self";
  if (nodes.find((n) => n.id === to)?.depends.includes(from)) return "exists";
  // `from` dépend déjà de `to` : le lien fermerait une boucle.
  if (reaches(nodes, to, from)) return "cycle";
  return null;
}

export function addLink(nodes: EditNode[], from: string, to: string): EditNode[] {
  if (linkRefusal(nodes, from, to)) return nodes;
  return nodes.map((n) => (n.id === to ? { ...n, depends: [...n.depends, from] } : n));
}

export function removeLink(nodes: EditNode[], from: string, to: string): EditNode[] {
  return nodes.map((n) => (n.id === to ? { ...n, depends: n.depends.filter((d) => d !== from) } : n));
}

/** Supprime le nœud et les liens qui le concernent. */
export function removeNode(nodes: EditNode[], id: string): EditNode[] {
  return nodes.filter((n) => n.id !== id).map((n) => ({ ...n, depends: n.depends.filter((d) => d !== id) }));
}

/** Copie du nœud (mêmes dépendances), placée juste en dessous. */
export function duplicateNode(nodes: EditNode[], id: string, suffix: string): EditNode[] {
  const src = nodes.find((n) => n.id === id);
  if (!src) return nodes;
  const copy: EditNode = {
    ...structuredClone(src),
    id: newNodeId(nodes),
    title: `${src.title} ${suffix}`,
    y: src.y != null ? src.y + 110 : null,
  };
  return [...nodes, copy];
}

/** Verrous écrits un par ligne : « motif », ou « motif (partagé) » pour un verrou partagé. */
export function parseLocks(text: string, sharedWord: string): PlannedTask["locks"] {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean)
    .map((l) => {
      const shared = l.endsWith(`(${sharedWord})`);
      return {
        pattern: shared ? l.slice(0, -sharedWord.length - 2).trim() : l,
        mode: shared ? ("shared" as const) : ("exclusive" as const),
      };
    });
}

export function formatLocks(locks: PlannedTask["locks"], sharedWord: string): string {
  return locks.map((l) => (l.mode === "shared" ? `${l.pattern} (${sharedWord})` : l.pattern)).join("\n");
}

/** Copie éditable des nœuds d'un graphe. */
export function editable(nodes: GraphNode[]): EditNode[] {
  return nodes.map((n) => ({
    id: n.id,
    title: n.title,
    goal: n.goal,
    kind: n.kind,
    repo: n.repo ?? "",
    climb: n.climb ?? null,
    effort: n.effort ?? null,
    tier: n.tier ?? null,
    command: n.command ?? null,
    depends: [...n.depends],
    paths: [...n.paths],
    locks: n.locks.map((l) => ({ ...l })),
    acceptance: [...n.acceptance],
    checks: [...n.checks],
    readOnlyPaths: [...(n.readOnlyPaths ?? [])],
    risk: n.risk,
    model: n.model,
    executor: n.executor,
    x: n.x,
    y: n.y,
  }));
}

/** Nœuds cités par les problèmes du plan (« t2 dépend… », « … : a → b → a »). */
export function invalidNodes(errors: string[], ids: string[]): Set<string> {
  const out = new Set<string>();
  for (const e of errors) {
    for (const id of ids) {
      const re = new RegExp(`(^|[\\s«→(])${id.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}($|[\\s»→):])`);
      if (re.test(e)) out.add(id);
    }
  }
  return out;
}

/** Composantes d'un chemin absolu, « . » et « .. » résolus (sans les liens symboliques). */
function pathParts(path: string): string[] | null {
  const p = path.trim().replace(/\\/g, "/");
  const drive = /^[a-zA-Z]:/.exec(p)?.[0];
  if (!drive && !p.startsWith("/")) return null;
  const parts: string[] = drive ? [drive.toLowerCase()] : [];
  for (const s of p.slice(drive?.length ?? 0).split("/")) {
    if (s === "" || s === ".") continue;
    if (s === "..") {
      if (parts.length > (drive ? 1 : 0)) parts.pop();
    } else parts.push(s);
  }
  return parts;
}

/**
 * Refus d'un dossier en lecture seule visible dès l'éditeur : caractère de motif des règles
 * d'écriture (* ? [ ] { }), ou dossier qui est, contient ou se trouve dans le projet `root` (son
 * dépôt, les worktrees des tâches et le dossier de build partagé, qui sont dedans). Lecture du
 * texte seulement : `~/…` et les liens symboliques sont laissés au backend, qui revérifie le
 * chemin résolu.
 */
export function readOnlyRefusal(path: string, root: string | undefined): "pattern" | "project" | null {
  if (/[*?[\]{}]/.test(path)) return "pattern";
  const dir = pathParts(path);
  const project = root ? pathParts(root) : null;
  if (!dir || !project) return null;
  const n = Math.min(dir.length, project.length);
  return dir.slice(0, n).every((s, i) => s === project[i]) ? "project" : null;
}
