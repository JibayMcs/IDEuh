/* @refresh reload */
// État central de l'interface et utilitaires partagés. Les actions vivent dans des modules
// dédiés : layout.ts (panneaux), tabs.ts (onglets, navigation), explorer.ts (arbre),
// conversations.ts (Claude), project.ts (projet, session, Git, terminaux).
import { createMemo, createRoot } from "solid-js";
import { createStore } from "solid-js/store";
import type { ChangeKind, Conversation, GitStatus, GraphSummary, ProjectInfo, RepoRef, RunInfo, TaskInfo } from "./api";
import { t } from "./i18n";
import { loadLayout, type Layout } from "./layoutModel";

export { VIEWS, type Layout, type ViewId, type ZoneId } from "./layoutModel";

export interface Tab {
  id: string;
  /** file : éditeur ; diff : HEAD / copie de travail ; review : avant la conversation / maintenant ;
   *  commit : changements d'un commit (lecture seule) ; task : base de la tâche / son worktree ;
   *  graph : graphe de tâches de l'orchestrateur (`path` = `graph:<id>`) ;
   *  merge : résolution d'un conflit à trois volets ;
   *  web : page web native (`path` = `web:<id>`, voir browser.ts). */
  kind: "file" | "diff" | "review" | "commit" | "task" | "graph" | "merge" | "web";
  path: string;
  /** Conversation Claude dont on revoit les modifications (onglets « review »). */
  conv?: string;
  /** Commit affiché (onglets « commit »), base d'une tâche (onglets « task »), et ancien
   *  chemin d'un fichier renommé. */
  rev?: string;
  /** Tâche parallèle dont on revoit un fichier (onglets « task »). */
  task?: string;
  /** Worktree dont `rev` est lue (onglets « task » d'un run d'intégration). */
  wt?: string;
  oldPath?: string;
}

export function tabId(kind: Tab["kind"], path: string, extra?: string): string {
  return kind === "review" || kind === "commit" ? `${kind}:${extra}:${path}` : `${kind}:${path}`;
}

export type TreeEdit = { kind: "create"; dir: string; isDir: boolean } | { kind: "rename"; path: string };

interface State {
  project: ProjectInfo | null;
  git: GitStatus;
  /** Incrémenté à chaque rafraîchissement Git (les diffs ouverts rechargent le contenu HEAD). */
  gitRevision: number;
  tabs: Tab[];
  activeTab: string | null;
  conversations: Conversation[];
  /** Conversations dont le terminal Claude est vivant (onglets du panneau droit). */
  claudeTabs: string[];
  activeClaude: string | null;
  /** Terminaux du panneau bas (identifiants locaux, un PTY chacun). */
  terminals: number[];
  /** Terminaux ouverts ailleurs qu'à la racine du projet (worktree d'une tâche). */
  /** Terminal ouvert ailleurs qu'à la racine (tâche), ou lancé par une configuration
   *  d'exécution (`run` : son identifiant ; `shellCommand` : sa ligne de commande). */
  terminalInfo: Record<
    number,
    { cwd: string; title: string; run?: string; shellCommand?: string; env?: [string, string][] }
  >;
  /** Tâches parallèles du projet (panneau Tâches). */
  tasks: TaskInfo[];
  /** Tâche suivie : Git (branche, Modifications, commit, historique) porte sur son worktree. */
  focusTask: string | null;
  /** Runs d'intégration ouverts, un par dépôt au plus (branche `ideuh/run-N` et sa file). */
  runs: RunInfo[];
  /** Dépôts Git du projet : la racine et/ou ses sous-dossiers. */
  repos: RepoRef[];
  /** Dépôt affiché par le panneau Git hors tâche suivie (`""` : le dépôt racine). */
  activeRepo: string;
  /** Graphes de l'orchestrateur du projet. */
  graphs: GraphSummary[];
  activeTerminal: number | null;
  expanded: Record<string, boolean>;
  /** Fichiers récemment ouverts, du plus récent au plus ancien (Ctrl+P sans requête). */
  recentFiles: string[];
  /** Saisie de nom en cours dans l'arbre (création ou renommage). */
  treeEdit: TreeEdit | null;
  /** Incrémenté quand le contenu d'un dossier change : les nœuds de l'arbre rechargent. */
  dirVersion: Record<string, number>;
  layout: Layout;
  toast: string | null;
  /** Les erreurs restent en rouge ; les confirmations (commit, push…) sont neutres. */
  toastKind: "error" | "info";
  /** Bouton de la notification (ex. « Annuler » après un refactoring). */
  toastAction: { label: string; run: () => void } | null;
}

export const [state, setState] = createStore<State>({
  project: null,
  git: { isRepo: false, branch: null, changes: [] },
  gitRevision: 0,
  tabs: [],
  activeTab: null,
  conversations: [],
  claudeTabs: [],
  activeClaude: null,
  terminals: [],
  terminalInfo: {},
  tasks: [],
  focusTask: null,
  runs: [],
  repos: [],
  activeRepo: "",
  graphs: [],
  activeTerminal: null,
  expanded: {},
  treeEdit: null,
  recentFiles: [],
  dirVersion: {},
  layout: loadLayout(),
  toast: null,
  toastKind: "error",
  toastAction: null,
});

/** Tâche suivie, si son worktree existe encore. */
export function focusedTask(): TaskInfo | undefined {
  const task = state.focusTask ? state.tasks.find((x) => x.id === state.focusTask) : undefined;
  return task?.exists ? task : undefined;
}

/** Dossier d'un dépôt du projet. */
export function repoDir(repo: string): string | undefined {
  const root = state.project?.root;
  return root && repo ? `${root}/${repo}` : root;
}

/** Le projet contient-il au moins un dépôt (à sa racine ou dans ses sous-dossiers) ? */
export const hasRepos = () => state.git.isRepo || state.repos.length > 0;

/** Plusieurs dépôts (ou un seul, dans un sous-dossier) : l'interface les nomme. */
export const multiRepo = () => state.repos.length > 1 || state.repos.some((r) => r.id);

/** Racine des opérations Git de l'interface : le worktree de la tâche suivie, sinon le dépôt
 *  choisi du projet. */
export function gitRoot(): string | undefined {
  return focusedTask()?.cwd ?? repoDir(state.activeRepo);
}

/** Dépôt du projet qui contient un fichier (le plus profond), `""` sinon. */
export function repoOf(path: string): string {
  const root = state.project?.root;
  let best = "";
  for (const r of state.repos)
    if (r.id && r.id.length > best.length && root && path.startsWith(`${root}/${r.id}/`)) best = r.id;
  return best;
}

/** Racine Git d'un fichier : le worktree de la tâche qui le contient, sinon son dépôt. */
export function gitRootFor(path: string): string | undefined {
  return state.tasks.find((x) => path.startsWith(x.worktree + "/"))?.cwd ?? repoDir(repoOf(path));
}

export const changeByPath = createRoot(() =>
  createMemo(() => {
    const map = new Map<string, ChangeKind>();
    for (const c of state.git.changes) map.set(c.path, c.kind);
    return map;
  }),
);

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

let toastTimer: number | undefined;
export function notify(
  message: string,
  kind: "error" | "info" = "error",
  action: { label: string; run: () => void } | null = null,
) {
  setState({ toast: message, toastKind: kind, toastAction: action });
  clearTimeout(toastTimer);
  // Un bouton laisse le temps de s'en servir.
  toastTimer = window.setTimeout(() => setState("toast", null), action ? 10000 : 5000);
}

/** Extrait du refus d'une base au schéma plus récent (`schema_version`, crates/ideuh-core/src/tasks). */
const NEWER_DATABASE = "version plus récente d'IDEuh";

export function reportError(e: unknown) {
  console.error(e);
  const message = String(e);
  notify(message.includes(NEWER_DATABASE) ? t("app.newerDatabase") : message);
}

const KEY_NAMES: Record<string, string> = { ctrl: "ctrl", shift: "shift", alt: "alt", enter: "enter" };

/** Raccourci à afficher (« Ctrl+Shift+F » → « Ctrl+Maj+F » en français). */
export function shortcutLabel(combo: string): string {
  return combo
    .split(/\+(?=.)/)
    .map((k) => (KEY_NAMES[k.toLowerCase()] ? t(`app.keys.${KEY_NAMES[k.toLowerCase()]}`) : k))
    .join("+");
}

/** Déplace l'élément `from` d'une liste à la position d'insertion `to` (calculée avant retrait). */
export function moveItem<T>(list: readonly T[], from: number, to: number): T[] {
  const out = [...list];
  const [item] = out.splice(from, 1);
  out.splice(from < to ? to - 1 : to, 0, item);
  return out;
}
