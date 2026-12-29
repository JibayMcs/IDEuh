// Façade typée sur les commandes Rust (src-tauri/src/commands/*.rs).
import { Channel } from "@tauri-apps/api/core";
import { recordEvent, timedInvoke as invoke } from "./perf";

/** Onglets de projets de la fenêtre. */
export interface TabsInfo {
  tabs: { label: string; root: string | null; loaded: boolean }[];
  active: string;
  /** Onglets globaux (pages web de la fenêtre), dans l'ordre de la barre. */
  web?: { id: string; url: string; title?: string | null }[];
  /** Onglet global affiché par-dessus le projet actif. */
  activeWeb?: string | null;
}

/** Détenteur du bail d'un projet, quand ce n'est pas cette instance. */
export interface LeaseHolder {
  pid: number;
  app: string;
}

export interface ProjectInfo {
  root: string;
  name: string;
}

export interface DirEntry {
  name: string;
  path: string;
  isDir: boolean;
  ignored: boolean;
}

export type FileContent = { kind: "text"; content: string } | { kind: "binary" } | { kind: "tooLarge"; size: number };

export type ChangeKind = "modified" | "added" | "deleted" | "renamed" | "untracked" | "conflicted";

export interface FileChange {
  path: string;
  relPath: string;
  kind: ChangeKind;
  staged: boolean;
  /** Ancien chemin d'un fichier renommé dans l'index. */
  oldPath?: string | null;
}

export interface GitStatus {
  isRepo: boolean;
  branch: string | null;
  /** HEAD détachée : `branch` est alors un hash court. */
  detached?: boolean;
  changes: FileChange[];
  upstream?: string | null;
  ahead?: number;
  behind?: number;
  /** Opération en cours : merge, rebase, cherry-pick, revert, bisect. */
  operation?: string | null;
  stashes?: number;
  hasCommits?: boolean;
}

export interface BranchInfo {
  name: string;
  remote: boolean;
  current: boolean;
  upstream: string | null;
  ahead: number;
  behind: number;
  summary: string;
  time: number;
}

/** Versions d'un fichier en conflit : ancêtre commun, la nôtre (HEAD), la leur (entrante). */
export interface ConflictSides {
  base: string | null;
  ours: string | null;
  theirs: string | null;
}

/** Bloc modifié d'un fichier (`git diff -U0`) : lignes de HEAD remplacées par celles du disque. */
export interface Hunk {
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
}

/** Auteur de chaque ligne d'un fichier (`lines[i]` : commit de la ligne i + 1). */
export interface Blame {
  lines: string[];
  commits: Record<string, { short: string; author: string; time: number; summary: string }>;
}

export interface CommitInfo {
  id: string;
  short: string;
  summary: string;
  message: string;
  author: string;
  email: string;
  time: number;
  parents: string[];
  refs: string[];
  /** Parmi `refs`, les tags. */
  tags: string[];
  unpushed: boolean;
}

export interface CommitFile {
  path: string;
  relPath: string;
  oldPath: string | null;
  kind: ChangeKind;
}

export interface StashInfo {
  index: number;
  message: string;
  time: number;
}

export interface Conversation {
  id: string;
  title: string;
  createdAt: string;
  branch: string | null;
  lastActivity: string;
  hasTranscript: boolean;
  tracked: boolean;
  empty: boolean;
  /** Assistant de la conversation. */
  engine: Executor;
  /** Contexte au dernier tour (null si le transcript ne le donne pas). */
  context: ContextUsage | null;
  /** Poids sur le disque : transcript plus dossier compagnon, en octets. */
  diskBytes: number;
}

/** Taille du contexte au dernier tour, par rapport à la fenêtre du modèle. */
export interface ContextUsage {
  tokens: number;
  window: number;
  /** Le contexte dépasse la fenêtre : celle-ci est mal déduite (réglage dans Préférences). */
  overflow: boolean;
}

export interface TouchedFile {
  path: string;
  created: boolean;
  exists: boolean;
  inProject: boolean;
}

export interface LaunchSpec {
  program: string;
  args: string[];
  bypass: boolean;
  /** Plugin intégré d'IDEuh chargé au lancement (commandes /ideuh:handoff et /ideuh:reprise). */
  plugin: boolean;
  /** Variables du terminal (une tâche a les siennes, avec son dossier). */
  env: [string, string][];
}

export type McpState = "connected" | "failed" | "needs-auth" | "unknown";

export interface McpServer {
  name: string;
  /** Commande ou URL du serveur. */
  target: string;
  state: McpState;
  /** Texte d'état de Claude (« Connected », « Failed to connect — … »). */
  detail: string;
}

/** Commande slash de l'utilisateur, du projet ou d'un plugin. */
export interface CustomCommand {
  name: string;
  description: string;
  argumentHint: string | null;
  source: string;
  kind: "skill" | "command";
}

export interface UsageLimit {
  label: string;
  percent: number;
  resets: string | null;
}

export interface Usage {
  plan: string;
  limits: UsageLimit[];
  details: string;
}

export type PtyEvent = { event: "output"; data: string } | { event: "exit"; data: { code: number | null } };

export interface SpawnRequest {
  program?: string;
  args?: string[];
  cwd: string;
  /** Variables ajoutées à l'environnement du processus. */
  env?: [string, string][];
  /** Ligne de commande lancée par le shell interactif de l'utilisateur (configurations d'exécution). */
  shellCommand?: string;
  cols: number;
  rows: number;
}

/** Raison pour laquelle la passation est impossible (`Blocker`, handoff/machine.rs). */
export type HandoffBlocker = "taskSession" | "notClaude" | "notReady" | "noPlugin" | "busy" | "inProgress";

/** Ce que le cœur annonce d'une session (`handoff:changed`). */
export interface HandoffStatus {
  sessionId: string;
  blocker: HandoffBlocker | null;
  running: boolean;
}

/** Échec d'une passation (`handoff:failed`). */
export interface HandoffFailure {
  reason: "timeout" | "unrecognized" | "lost" | "resumeNotReady" | "error";
  minutes: number;
  message: string | null;
}

/** Documents de passation du projet (`.ideuh/handoff.toml`), relatifs à la racine. */
export interface HandoffPaths {
  handoff: string;
  decisions: string;
}

/** Plugin Claude Code intégré d'IDEuh : commandes avec leur nom réel (`ideuh:handoff`). */
export interface ClaudePluginInfo {
  name: string;
  description: string;
  enabled: boolean;
  dir: string;
  commands: { name: string; description: string }[];
  paths: HandoffPaths;
}

/** Configuration d'exécution : détectée dans le projet, ou enregistrée dans `.ideuh/run.toml`. */
export interface RunConfig {
  id: string;
  name: string;
  command: string;
  /** Dossier relatif au projet (vide = racine). */
  cwd: string;
  env: Record<string, string>;
  /** `npm`, `cargo`, `make`, `composer`, `go`, `python` ou `saved`. */
  kind: string;
}

export interface RunConfigs {
  saved: RunConfig[];
  detected: RunConfig[];
  error: string | null;
}

export interface FsChanged {
  paths: string[];
  git: boolean;
  /** Le travail d'une tâche parallèle a bougé (fichiers ou Git de son worktree). */
  tasks: boolean;
}

/** Autonomie d'une tâche : auto + bac à sable, modifications seules, ou bypass. */
export type Autonomy = "auto" | "edits" | "bypass";
export const AUTONOMIES: Autonomy[] = ["auto", "edits", "bypass"];
/** Identifiant d'un assistant : « claude », « codex », « local » ou un assistant déclaré
 *  (liste du registre : lib/assistants.ts). */
export type Executor = string;
export { CLAUDE_MODELS, modelSuggestions } from "./assistants";

/** Tâche parallèle : branche `agent/<slug>` + worktree + session Claude (crates/ideuh-core/src/tasks/). */
/** Dépôt Git d'un projet (racine ou sous-dossier). */
export interface RepoRef {
  /** Chemin relatif à la racine du projet, `""` pour le dépôt racine. */
  id: string;
  dir: string;
  branch: string | null;
}

export interface TaskInfo {
  id: string;
  slug: string;
  title: string;
  /** Dépôt de la tâche (`""` : le dépôt racine). */
  repo: string;
  prompt: string;
  branch: string;
  /** Dossier de travail de la session (le worktree, ou le sous-dossier du projet dedans). */
  cwd: string;
  worktree: string;
  baseBranch: string | null;
  baseSha: string;
  model: string | null;
  autonomy: Autonomy;
  sessionId: string;
  createdAt: number;
  exists: boolean;
  uncommitted: number;
  ahead: number;
  merged: boolean;
  started: boolean;
  /** Tentatives de réparation après une vérification en échec. */
  attempts: number;
  /** Tentatives épuisées : la suite revient à l'utilisateur. */
  needsHuman: boolean;
  verification: VerifySummary | null;
  review: ReviewSummary | null;
  /** Graphe de l'orchestrateur qui pilote la tâche (son agent tourne sans interface). */
  graph: { graphId: number; nodeId: string; state: NodeState } | null;
  executor: Executor;
}

export type NodeKind = "agent" | "shell" | "human" | "approval" | "check" | "test" | "review" | "explore" | "notify";
export type NodeAction = "retry" | "done" | "skip" | "reject" | "reset" | "cancel_climb";

export interface PlannedTask {
  id: string;
  title: string;
  goal: string;
  kind: NodeKind;
  /** Dépôt où travaille le nœud (`""` : le dépôt racine). */
  repo: string;
  /** Nœud greffé par l'escalade : palier, nœud relayé, et pourquoi. */
  climb?: { rung: number; from: string; reason: string } | null;
  /** Effort de raisonnement propre au nœud (avec son modèle à lui). */
  effort?: string | null;
  /** Palier de départ quand le graphe escalade (0 = le plus économique). */
  tier?: number | null;
  command?: string | null;
  depends: string[];
  paths: string[];
  locks: { pattern: string; mode: "exclusive" | "shared" }[];
  acceptance: string[];
  checks: string[];
  /** Dossiers en lecture seule pour l'agent, en plus de ceux du graphe (absents : aucun). */
  readOnlyPaths?: string[];
  risk: "low" | "medium" | "high";
}

export type NodeState =
  | "pending"
  | "ready"
  | "running"
  | "verifying"
  | "repairing"
  | "reviewing"
  | "queued"
  | "integrating"
  | "merged"
  | "failed"
  | "blocked"
  | "skipped"
  | "escalated";

/** États où un fil de l'ordonnanceur travaille sur le nœud. */
export const ACTIVE_STATES: NodeState[] = ["running", "verifying", "repairing", "reviewing", "queued", "integrating"];

export interface GraphNode extends PlannedTask {
  model: string | null;
  /** Exécuteur propre au nœud (sinon celui du graphe). */
  executor: Executor | null;
  state: NodeState;
  attempts: number;
  message: string | null;
  taskId: string | null;
  /** Résultat : rapport d'exploration, de relecture, de vérification. */
  output: string | null;
  /** Position choisie dans l'éditeur (sinon disposition automatique). */
  x: number | null;
  y: number | null;
  /** Relecture structurée d'un nœud `review` (points à cocher). */
  review: Review | null;
  /** Consigne de l'utilisateur en attente pour l'agent. */
  instruction: string | null;
  /** Le graphe se met en pause à la fin de ce nœud. */
  pauseAfter?: boolean;
  /** L'ordonnanceur l'a lancé : démarré, même si `state` est encore « ready ». */
  launched?: boolean;
  /** Dernier changement d'état (secondes Unix). */
  since?: number | null;
}

/** Média d'un agent (capture d'écran…), copié dans `.ideuh/media`. */
export interface GraphMedia {
  id: number;
  nodeId: string;
  at: number;
  /** Copie dans le projet. */
  path: string;
  /** Fichier d'origine, ou outil qui l'a renvoyé. */
  source: string;
  tool: string;
  size: number;
  read: boolean;
  written: boolean;
  received: boolean;
  seen: boolean;
  /** Miniature JPEG en cache (générée en tâche de fond) ; absente tant qu'elle ne l'est pas, et pour une vidéo, un son ou une image illisible : une tuile s'affiche, jamais l'original. */
  thumb?: string | null;
}

/** Message de la conversation d'un agent. */
export interface ChatEntry {
  /** Rang dans toute la conversation (identifiant stable). */
  seq: number;
  kind: "start" | "assistant" | "tool" | "result" | "error";
  text: string;
  tool?: string;
  input?: string;
  output?: string;
  failed?: boolean;
  costUsd?: number;
}

/** Point de relecture écarté par l'utilisateur. */
export interface Dismissed {
  title: string;
  file: string;
  reason: string;
}

/** Correction d'un nœud arrêté : points cochés, points écartés (indice, raison), consigne. */
export interface FixRequest {
  findings: number[];
  dismiss: [number, string][];
  instruction: string;
}

export interface GraphConfig {
  plannerModel: string;
  agentModel: string;
  parallelism: number;
  autonomy: Autonomy;
  /** Pause automatique à ce pourcentage d'une limite du quota (0 = jamais). */
  pauseAt: number;
  executor: Executor;
  /** Assistant du Planner (replanification). */
  plannerExecutor: Executor;
  /** Escalade des agents (échelle de modèles des préférences). */
  escalate: boolean;
  /** Dossiers en lecture seule pour tous les agents du graphe (absents : aucun). */
  readOnlyPaths?: string[];
}

export interface Graph {
  id: number;
  title: string;
  objective: string;
  summary: string;
  status: "draft" | "running" | "paused" | "done" | "cancelled";
  config: GraphConfig;
  createdAt: number;
  message: string | null;
  nodes: GraphNode[];
  /** Points de relecture écartés (les relectures suivantes ne les relèvent plus). */
  dismissed: Dismissed[];
  /** Dernier run de chaque dépôt où ses tâches ont été intégrées, et ce qu'il est devenu. */
  landings: Landing[];
}

export interface Landing {
  /** Dépôt du run (`""` : le dépôt racine). */
  repo: string;
  run: number;
  status: "open" | "merged" | "abandoned";
  target: string;
}

export interface GraphSummary {
  id: number;
  title: string;
  status: Graph["status"];
  createdAt: number;
  nodes: number;
  merged: number;
  /** Coût des appels aux agents (équivalent API). */
  costUsd: number;
}

export interface NodeStats {
  nodeId: string;
  /** Temps passé dans un état actif (agent, vérifications, relecture, intégration). */
  activeSecs: number;
  calls: number;
  interrupted: number;
  costUsd: number;
  inputTokens: number;
  outputTokens: number;
}

/** Statistiques d'un graphe : temps d'exécution (pauses exclues), coût, jetons, par nœud. */
export interface GraphStats {
  /** Instant du calcul (secondes Unix) : les durées avancent à partir de là. */
  at?: number;
  runningSecs: number;
  costUsd: number;
  plannerCostUsd: number;
  inputTokens: number;
  outputTokens: number;
  calls: number;
  nodes: NodeStats[];
}

export type TemplateScope = "builtin" | "project" | "global";

/** Modèle de workflow : intégré, du projet (.ideuh/templates) ou global. */
export interface TemplateInfo {
  id: string;
  scope: TemplateScope;
  name: string;
  description: string;
  nodes: number;
  kinds: NodeKind[];
}

export interface Planned {
  graph: Graph;
  /** Problèmes du plan : le graphe reste un brouillon non exécutable. */
  errors: string[];
  /** Champs ignorés à l'enregistrement (nœuds déjà démarrés), par nœud. */
  warnings?: { node: string; fields: string[]; reason: string }[];
}

export type RunItemStatus = "queued" | "merging" | "verifying" | "integrated" | "conflict" | "failed" | "blocked";

export interface RunItem {
  taskId: string;
  title: string;
  status: RunItemStatus;
  message: string | null;
  results: GateResult[] | null;
  sha: string | null;
}

/** Étape de la fusion d'un run, annoncée par le cœur (`run:merge`). */
export type MergeStep =
  | { step: "started"; worktree: string; tasks: string[] }
  | { step: "merged" | "conflicts" | "failed"; message: string }
  | { step: "declined" };

/** Run d'intégration ouvert : branche `ideuh/run-N` et sa file. */
export interface RunInfo {
  /** Dépôt du run (`""` : le dépôt racine). */
  repo: string;
  number: number;
  branch: string;
  /** Branche de l'utilisateur où le run sera fusionné. */
  target: string;
  worktree: string;
  cwd: string;
  baseSha: string;
  createdAt: number;
  items: RunItem[];
  processing: boolean;
}

export interface ReviewSummary {
  at: number;
  /** Ni point bloquant ni majeur. */
  approved: boolean;
  blockers: number;
  majors: number;
  minors: number;
  externals: number;
  current: boolean;
}

export type Severity = "blocker" | "major" | "minor" | "external";

export interface Finding {
  severity: Severity;
  file: string;
  line: number | null;
  title: string;
  detail: string;
}

export interface Review {
  verdict: "approve" | "changes";
  summary: string;
  findings: Finding[];
}

export interface VerifySummary {
  at: number;
  passed: boolean;
  failed: string[];
  /** Le worktree n'a pas bougé depuis la vérification. */
  current: boolean;
}

export interface Gate {
  name: string;
  command: string;
  dir: string;
  timeout: number;
  /** Secondes sans aucune sortie avant arrêt. */
  idle_timeout?: number;
  /** Secondes entre SIGTERM et SIGKILL (10 par défaut). */
  kill_grace?: number;
  enabled: boolean;
  /** Ressources de la machine prises pendant la gate. */
  resources?: string[];
  /** Aucune autre gate sur la machine pendant celle-ci. */
  machine_exclusive?: boolean;
}

export interface GatesConfig {
  gates: Gate[];
  /** Tables `[resources.<nom>]`. */
  resources: Record<string, { capacity: number }>;
  path: string;
  /** `.ideuh/gates.toml` existe ; sinon gates détectées. */
  fromFile: boolean;
}

export interface ProcUsage {
  pid: number;
  name: string;
  /** Pourcentage d'un cœur (400 = quatre cœurs pleins). */
  cpu: number;
  mem: number;
}

export interface NodeUsage {
  /** Projet du graphe : les nœuds de tous les projets ouverts sont relevés. */
  root: string;
  graphId: number;
  graphTitle: string;
  nodeId: string;
  nodeTitle: string;
  cpu: number;
  mem: number;
  procs: number;
  main: string;
}

export interface Disk {
  mount: string;
  total: number;
  used: number;
  free: number;
  project: boolean;
}

export interface IdeuhSpace {
  worktrees: number;
  state: number;
}

export interface SystemStats {
  cpu: number;
  cores: number[];
  memTotal: number;
  memUsed: number;
  swapTotal: number;
  swapUsed: number;
  load: [number, number, number];
  top: ProcUsage[];
  nodes: NodeUsage[];
  disks: Disk[];
  ideuh: IdeuhSpace | null;
}

/** Pourquoi une gate s'est arrêtée (crates/ideuh-core/src/gates.rs : GateCause). */
export type GateCause = "passed" | "failed" | "timeout" | "idle" | "cancelled" | "crash" | "cleanup_failed";

export interface GateProcess {
  pid: number;
  /** Scope systemd ; absent : groupe de processus `pid`. */
  scope?: string;
  /** Millisecondes Unix. */
  startedAt: number;
  endedAt: number;
}

export interface GateResult {
  name: string;
  command: string;
  passed: boolean;
  code: number | null;
  durationMs: number;
  output: string;
  /** La commande n'a pas pu tourner (introuvable, non exécutable) : problème d'environnement. */
  envError?: boolean;
  /** Tests en échec d'après le rapport JUnit. */
  failures?: string[];
  /** Échecs tolérés (déjà présents sur la base du run), ou nouveaux échecs. */
  note?: string | null;
  /** Absente des vérifications enregistrées par une version antérieure. */
  cause?: GateCause;
  /** Plus aucun processus de la gate n'est vivant. */
  cleanupConfirmed?: boolean;
  process?: GateProcess;
}

/** Étape franchie par une tâche, annoncée par le cœur (`tasks:step`, voir `Step` dans tasks/auto.rs). */
export type TaskStep = { taskId: string; title: string } & (
  | { step: "verified" | "approved" | "reviewRepairSent" | "reviewChanges"; count: number }
  | { step: "verifyFailed"; gates: string[] }
  | { step: "repairSent"; gates: string[]; attempt: number; max: number }
  | { step: "needsHuman"; max: number }
  | { step: "reviewStarted" | "reviewEnded" }
  | { step: "failed"; message: string }
);

export interface NewTask {
  title: string;
  prompt: string;
  base: string | null;
  model: string | null;
  autonomy: Autonomy;
  /** Dépôt de la tâche (absent : le dépôt racine). */
  repo?: string;
  /** Assistant de la tâche (absent : Claude). */
  executor?: Executor;
}

export interface TaskLaunch extends LaunchSpec {
  cwd: string;
}

/** Genre d'une définition de l'index de projet. */
export type IndexKind =
  | "class"
  | "struct"
  | "enum"
  | "enummember"
  | "interface"
  | "function"
  | "method"
  | "constructor"
  | "module"
  | "macro"
  | "type"
  | "constant"
  | "variable"
  | "field"
  | "property"
  | "event";

/** Définition trouvée par l'index (ligne et colonnes à partir de 1, comme Monaco). */
export interface IndexSymbol {
  name: string;
  kind: IndexKind;
  container?: string;
  line: number;
  col: number;
  endCol: number;
}

export interface IndexHit extends IndexSymbol {
  path: string;
  language: string;
}

export interface IndexStatus {
  /** Index désactivé dans les réglages. */
  disabled: boolean;
  /** Plus de fichiers que `maxFiles` : seuls les premiers sont indexés. */
  truncated: boolean;
  maxFiles: number;
  indexing: boolean;
  done: number;
  total: number;
  files: number;
  symbols: number;
}

export type RebaseAction = "pick" | "reword" | "squash" | "fixup" | "drop";

export interface RebaseStep {
  action: RebaseAction;
  id: string;
  /** Nouveau message (reword). */
  message?: string;
}

/** Fin d'un rebase : terminé, ou arrêté sur un conflit. */
export type RebaseOutcome = "done" | { stopped: { message: string } };

/** Nouvelle version d'IDEuh (crates/ideuh-core/src/updater.rs). */
export interface UpdateInfo {
  version: string;
  current: string;
  notes: string;
  date: string | null;
}

/** Scope d'une gate laissé par une instance disparue, arrêt non confirmé : ressources gardées. */
export interface OrphanHold {
  unit: string;
  resources: string;
}

export const api = {
  monospaceFonts: () => invoke<string[]>("monospace_fonts"),
  updateStatus: () => invoke<UpdateInfo | null>("update_status"),
  orphanHolds: () => invoke<OrphanHold[]>("orphan_holds"),
  updateCheck: () => invoke<UpdateInfo | null>("update_check"),
  updateInstall: (onProgress: (p: { received: number; total: number | null }) => void) => {
    const channel = new Channel<{ received: number; total: number | null }>();
    channel.onmessage = onProgress;
    return invoke<void>("update_install", { onProgress: channel });
  },
  projectLease: (root: string) => invoke<LeaseHolder | null>("project_lease", { root }),
  projectLeaseWarning: (root: string) => invoke<string | null>("project_lease_warning", { root }),
  projectOpen: (path: string) => invoke<ProjectInfo>("project_open", { path }),
  recentProjects: () => invoke<string[]>("recent_projects"),
  tabsList: () => invoke<TabsInfo>("tabs_list"),
  tabNew: (path: string | null) => invoke<string>("tab_new", { path }),
  tabActivate: (label: string) => invoke<void>("tab_activate", { label }),
  tabClose: (label: string) => invoke<void>("tab_close", { label }),
  tabWebOpen: (id: string, url: string, title?: string) => invoke<void>("tab_web_open", { id, url, title }),
  tabWebClose: (id: string, keep: boolean) => invoke<void>("tab_web_close", { id, keep }),
  tabWebReorder: (ids: string[]) => invoke<void>("tab_web_reorder", { ids }),
  startupProject: () => invoke<string | null>("startup_project"),

  readDir: (path: string) => invoke<DirEntry[]>("read_dir", { path }),
  readFile: (path: string) => invoke<FileContent>("read_file", { path }),
  writeFile: (path: string, content: string) => invoke<void>("write_file", { path, content }),
  writeFileBytes: (path: string, base64: string) => invoke<void>("write_file_bytes", { path, base64 }),
  exportPng: (title: string, fileName: string, base64: string) =>
    invoke<string | null>("export_png", { title, fileName, base64 }),
  pathsExist: (paths: string[]) => invoke<boolean[]>("paths_exist", { paths }),
  indexStatus: (root: string) => invoke<IndexStatus>("index_status", { root }),
  indexSearch: (root: string, query: string, limit?: number) =>
    invoke<IndexHit[]>("index_search", { root, query, limit }),
  indexDefinitions: (root: string, name: string, language?: string) =>
    invoke<IndexHit[]>("index_definitions", { root, name, language }),
  indexOutline: (path: string, text: string) => invoke<IndexSymbol[]>("index_outline", { path, text }),
  fsCreate: (dir: string, name: string, isDir: boolean) => invoke<string>("fs_create", { dir, name, isDir }),
  fsRename: (path: string, newName: string) => invoke<string>("fs_rename", { path, newName }),
  fsTrash: (path: string) => invoke<void>("fs_trash", { path }),
  fsMove: (from: string, to: string) => invoke<string>("fs_move", { from, to }),
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  listFiles: (root: string) => invoke<string[]>("list_files", { root }),

  gitStatus: (root: string) => invoke<GitStatus>("git_status", { root }),
  /** Ce qui tourne encore dans un onglet de projet (graphes, terminaux, sessions…). */
  tabBusy: (label: string) => invoke<string[]>("tab_busy", { label }),
  /** Ressources de la machine ; avec `root`, la part des nœuds en cours de ce projet. */
  systemStats: (root: string | null) => invoke<SystemStats>("system_stats", { root }),
  /** Logo d'un projet (data URL), s'il en a un. */
  projectIcon: (path: string) => invoke<string | null>("project_icon", { path }),
  /** Ignore un chemin : `.gitignore` de la racine du dépôt, ou `.git/info/exclude` (`local`). */
  gitIgnorePath: (path: string, local: boolean) =>
    invoke<{ pattern: string; file: string; tracked: boolean }>("git_ignore_path", { path, local }),
  gitHeadContent: (root: string, path: string) => invoke<FileContent | null>("git_head_content", { root, path }),
  gitBranches: (root: string) => invoke<BranchInfo[]>("git_branches", { root }),
  /** `path` : historique d'un fichier ; `rev` : depuis une autre branche que la courante. */
  gitLog: (root: string, skip: number, limit: number, path: string | null = null, rev: string | null = null) =>
    invoke<CommitInfo[]>("git_log", { root, skip, limit, path, rev }),
  gitCommitFiles: (root: string, id: string) => invoke<CommitFile[]>("git_commit_files", { root, id }),
  runConfigs: (root: string) => invoke<RunConfigs>("run_configs", { root }),
  runConfigsSave: (root: string, configs: RunConfig[]) => invoke<void>("run_configs_save", { root, configs }),
  gitBlame: (root: string, path: string) => invoke<Blame>("git_blame", { root, path }),
  gitFileAt: (root: string, rev: string, path: string) =>
    invoke<FileContent | null>("git_file_at", { root, rev, path }),
  gitStashList: (root: string) => invoke<StashInfo[]>("git_stash_list", { root }),
  /** `partial` : fichiers dont certains blocs restent hors du commit. */
  gitCommit: (
    root: string,
    message: string,
    paths: string[],
    amend: boolean,
    partial: { path: string; excluded: Hunk[] }[] = [],
  ) => invoke<string>("git_commit", { root, message, paths, amend, partial }),
  gitHunks: (root: string, path: string) => invoke<Hunk[]>("git_hunks", { root, path }),
  gitConflictSides: (root: string, path: string) => invoke<ConflictSides>("git_conflict_sides", { root, path }),
  /** `allowDelete` : l'utilisateur a accepté que ce côté, qui a supprimé le fichier, le retire du disque. */
  gitTakeSide: (root: string, path: string, side: "ours" | "theirs", allowDelete = false) =>
    invoke<void>("git_take_side", { root, path, side, allowDelete }),
  gitMarkResolved: (root: string, path: string) => invoke<void>("git_mark_resolved", { root, path }),
  gitRevertHunk: (root: string, path: string, hunk: Hunk) => invoke<void>("git_revert_hunk", { root, path, hunk }),
  gitLastMessage: (root: string) => invoke<string>("git_last_message", { root }),
  gitRollback: (root: string, paths: string[]) => invoke<void>("git_rollback", { root, paths }),
  gitPush: (root: string, force = false) => invoke<string>("git_push", { root, force }),
  gitPull: (root: string) => invoke<string>("git_pull", { root }),
  gitFetch: (root: string) => invoke<void>("git_fetch", { root }),
  gitFetchBackground: (root: string) => invoke<boolean>("git_fetch_background", { root }),
  gitCheckout: (root: string, name: string, remote: boolean) => invoke<void>("git_checkout", { root, name, remote }),
  gitBranchCreate: (root: string, name: string, start: string | null, checkout: boolean) =>
    invoke<void>("git_branch_create", { root, name, start, checkout }),
  gitBranchRename: (root: string, old: string, newName: string) =>
    invoke<void>("git_branch_rename", { root, old, new: newName }),
  gitBranchDelete: (root: string, name: string, force: boolean) =>
    invoke<void>("git_branch_delete", { root, name, force }),
  gitMerge: (root: string, name: string) => invoke<string>("git_merge", { root, name }),
  gitRevert: (root: string, id: string) => invoke<string>("git_revert", { root, id }),
  gitCherryPick: (root: string, id: string) => invoke<string>("git_cherry_pick", { root, id }),
  gitTagCreate: (root: string, name: string, id: string, message: string) =>
    invoke<void>("git_tag_create", { root, name, id, message }),
  gitTagDelete: (root: string, name: string) => invoke<void>("git_tag_delete", { root, name }),
  gitTagPush: (root: string, name: string) => invoke<void>("git_tag_push", { root, name }),
  gitAbort: (root: string, operation: string) => invoke<void>("git_abort", { root, operation }),
  gitContinue: (root: string, operation: string) => invoke<RebaseOutcome>("git_continue", { root, operation }),
  gitRebaseInteractive: (root: string, base: string | null, steps: RebaseStep[]) =>
    invoke<RebaseOutcome>("git_rebase_interactive", { root, base, steps }),
  gitStashPush: (root: string, message: string, includeUntracked: boolean) =>
    invoke<void>("git_stash_push", { root, message, includeUntracked }),
  gitStashAction: (root: string, index: number, action: "apply" | "pop" | "drop") =>
    invoke<void>("git_stash_action", { root, index, action }),
  gitGenerateMessage: (root: string, paths: string[], amend: boolean) =>
    invoke<{ message: string; truncated: boolean }>("git_generate_message", { root, paths, amend }),
  gitGenerateCancel: (root: string) => invoke<void>("git_generate_cancel", { root }),

  ptySpawn: (req: SpawnRequest, onEvent: (e: PtyEvent) => void) => {
    const channel = new Channel<PtyEvent>();
    channel.onmessage = (e) => {
      const t = performance.now();
      onEvent(e);
      recordEvent("pty", performance.now() - t);
    };
    return invoke<number>("pty_spawn", { req, onEvent: channel });
  },
  ptyWrite: (id: number, data: string) => invoke<void>("pty_write", { id, data }),
  ptyResize: (id: number, cols: number, rows: number) => invoke<void>("pty_resize", { id, cols, rows }),
  ptyKill: (id: number) => invoke<void>("pty_kill", { id }),

  conversationsList: (root: string) => invoke<Conversation[]>("conversations_list", { root }),
  conversationTail: (root: string, id: string) =>
    invoke<{ role: "user" | "assistant"; text: string }[]>("conversation_tail", { root, id }),
  conversationCreate: (root: string, title?: string, engine?: Executor) =>
    invoke<string>("conversation_create", { root, title, engine }),
  conversationLaunch: (root: string, id: string) => invoke<LaunchSpec>("conversation_launch", { root, id }),
  assistantUsage: (id: Executor) => invoke<Usage>("assistant_usage", { id }),
  mcpList: (root: string) => invoke<McpServer[]>("mcp_list", { root }),
  customCommands: (root: string) => invoke<CustomCommand[]>("claude_custom_commands", { root }),
  conversationRename: (root: string, id: string, title: string) =>
    invoke<void>("conversation_rename", { root, id, title }),
  conversationHide: (root: string, id: string) => invoke<void>("conversation_hide", { root, id }),
  conversationFiles: (root: string, id: string) => invoke<TouchedFile[]>("conversation_files", { root, id }),
  conversationBaseline: (root: string, id: string, path: string) =>
    invoke<FileContent | null>("conversation_baseline", { root, id, path }),

  taskList: (root: string) => invoke<TaskInfo[]>("task_list", { root }),
  taskCreate: (root: string, task: NewTask) =>
    invoke<{ task: TaskInfo; notes: string[] }>("task_create", { root, task }),
  taskFiles: (root: string, id: string) => invoke<CommitFile[]>("task_files", { root, id }),
  taskLaunch: (root: string, id: string) => invoke<TaskLaunch>("task_launch", { root, id }),
  taskMerge: (root: string, id: string) => invoke<string>("task_merge", { root, id }),
  taskRemove: (root: string, id: string, force: boolean) => invoke<void>("task_remove", { root, id, force }),
  taskVerify: (root: string, id: string, options: { auto: boolean; repair: boolean }) =>
    invoke<void>("task_verify", { root, id, options }),
  taskVerifyCancel: (id: string) => invoke<void>("task_verify_cancel", { id }),
  taskVerification: (root: string, id: string) =>
    invoke<{ at: number; passed: boolean; results: GateResult[] } | null>("task_verification", { root, id }),
  taskRequestRepair: (root: string, id: string) => invoke<void>("task_request_repair", { root, id }),
  taskRetry: (root: string, id: string) => invoke<void>("task_retry", { root, id }),
  taskReview: (root: string, id: string, options: { auto: boolean; repair: boolean }) =>
    invoke<void>("task_review", { root, id, options }),
  taskReviewCancel: (id: string) => invoke<void>("task_review_cancel", { id }),
  taskReviewDetails: (root: string, id: string) =>
    invoke<{ at: number; model: string; review: Review } | null>("task_review_details", { root, id }),
  taskSendReview: (root: string, id: string) => invoke<void>("task_send_review", { root, id }),
  taskEnqueue: (root: string, id: string) => invoke<void>("task_enqueue", { root, id }),
  taskDequeue: (root: string, id: string) => invoke<void>("task_dequeue", { root, id }),
  repoList: (root: string) => invoke<RepoRef[]>("repo_list", { root }),
  runList: (root: string) => invoke<RunInfo[]>("run_list", { root }),
  runFiles: (root: string, repo: string) => invoke<CommitFile[]>("run_files", { root, repo }),
  /** Vrai si la fusion est faite ; son résultat est annoncé par `run:merge`. */
  runMerge: (root: string, repo: string, cleanup: boolean) => invoke<boolean>("run_merge", { root, repo, cleanup }),
  /** Raison qui retient la fusion du run du dépôt (`null` : elle peut se faire). */
  runMergeBlocker: (root: string, repo: string) => invoke<string | null>("run_merge_blocker", { root, repo }),
  runAbandon: (root: string, repo: string) => invoke<void>("run_abandon", { root, repo }),
  runMarkMerged: (root: string, repo: string) => invoke<void>("run_mark_merged", { root, repo }),
  runResume: (root: string) => invoke<void>("run_resume", { root }),
  runCancel: (root: string) => invoke<void>("run_cancel", { root }),
  taskAskIntegration: (root: string, id: string) => invoke<void>("task_ask_integration", { root, id }),
  graphPlan: (
    root: string,
    request: {
      objective: string;
      plannerModel: string | null;
      plannerExecutor: Executor;
      executor: Executor;
      maxTasks: number | null;
    },
  ) => invoke<Planned>("graph_plan", { root, request }),
  graphReplan: (root: string, id: number, feedback: string) => invoke<Planned>("graph_replan", { root, id, feedback }),
  graphPlanCancel: (root: string) => invoke<void>("graph_plan_cancel", { root }),
  graphList: (root: string) => invoke<GraphSummary[]>("graph_list", { root }),
  graphGet: (root: string, id: number) => invoke<Planned>("graph_get", { root, id }),
  graphStats: (root: string, id: number) => invoke<GraphStats>("graph_stats_get", { root, id }),
  graphSetConfig: (root: string, id: number, config: GraphConfig) =>
    invoke<void>("graph_set_config", { root, id, config }),
  graphDelete: (root: string, id: number, cleanup = false) => invoke<void>("graph_delete", { root, id, cleanup }),
  graphRun: (root: string, id: number) => invoke<void>("graph_run", { root, id }),
  templateList: (root: string) => invoke<TemplateInfo[]>("template_list", { root }),
  templateSave: (root: string, graph: number, name: string, description: string, scope: TemplateScope) =>
    invoke<string>("template_save", { root, graph, name, description, scope }),
  templateDelete: (root: string, id: string, scope: TemplateScope) =>
    invoke<void>("template_delete", { root, id, scope }),
  graphFromTemplate: (root: string, id: string, scope: TemplateScope, objective: string) =>
    invoke<Planned>("graph_from_template", { root, id, scope, objective }),
  graphSave: (
    root: string,
    id: number,
    nodes: (PlannedTask & { model: string | null; x: number | null; y: number | null })[],
    /** Nœuds tels qu'ils ont été lus avant modification : seules les différences sont reportées. */
    base: (PlannedTask & { model: string | null; x: number | null; y: number | null })[] | null = null,
    /** Enregistrement automatique : graphe en cours, rien n'est écrit et le résultat est `null`. */
    unlessRunning = false,
  ) => invoke<Planned | null>("graph_save", { root, id, nodes, base, unlessRunning }),
  mcpInstall: () => invoke<string>("mcp_install"),
  mcpReply: (id: number, ok: boolean) => invoke<void>("mcp_reply", { id, ok }),
  graphPositions: (root: string, id: number, positions: [string, number | null, number | null][]) =>
    invoke<void>("graph_positions", { root, id, positions }),
  graphRename: (root: string, id: number, title: string, objective: string) =>
    invoke<void>("graph_rename", { root, id, title, objective }),
  graphCreate: (root: string, title: string, objective: string) =>
    invoke<Planned>("graph_create", { root, title, objective }),
  graphPause: (root: string, id: number) => invoke<void>("graph_pause", { root, id }),
  graphCancel: (root: string, id: number, cleanup = false) => invoke<void>("graph_cancel", { root, id, cleanup }),
  graphNodeLog: (root: string, id: number, node: string) =>
    invoke<{ kind: "tool" | "text" | "result" | "error"; text: string }[]>("graph_node_log", { root, id, node }),
  graphMedia: (root: string, id: number) => invoke<GraphMedia[]>("graph_media", { root, id }),
  graphMediaSeen: (root: string, id: number, node: string | null) =>
    invoke<void>("graph_media_seen", { root, id, node }),
  graphMediaDelete: (root: string, id: number, node: string | null, ids: number[]) =>
    invoke<number>("graph_media_delete", { root, id, node, ids }),
  graphMediaScan: (root: string, id: number) => invoke<number>("graph_media_scan", { root, id }),
  /** Arrête le tour de l'agent et rend sa session, une fois libre. */
  graphNodeTakeover: (root: string, id: number, node: string) =>
    invoke<string>("graph_node_takeover", { root, id, node }),
  graphNodeStop: (root: string, id: number, node: string) => invoke<boolean>("graph_node_stop", { root, id, node }),
  graphNodePauseAfter: (root: string, id: number, node: string, enabled: boolean) =>
    invoke<void>("graph_node_pause_after", { root, id, node, enabled }),
  graphNodeLive: (root: string, id: number, node: string) => invoke<string>("graph_node_live", { root, id, node }),
  graphNodeChat: (root: string, id: number, node: string, since = 0) =>
    invoke<ChatEntry[]>("graph_node_chat", { root, id, node, since }),
  graphNodeFix: (root: string, id: number, node: string, request: FixRequest) =>
    invoke<string | null>("graph_node_fix", { root, id, node, request }),
  graphNodeInstruct: (root: string, id: number, node: string, text: string) =>
    invoke<void>("graph_node_instruct", { root, id, node, text }),
  graphNodeAction: (root: string, id: number, node: string, action: NodeAction) =>
    invoke<void>("graph_node_action", { root, id, node, action }),
  gatesConfig: (root: string) => invoke<GatesConfig>("gates_config", { root }),
  gatesEdit: (root: string) => invoke<string>("gates_edit", { root }),
  claudePluginInfo: (root: string) => invoke<ClaudePluginInfo>("claude_plugin_info", { root }),
  claudePluginReveal: (root: string) => invoke<void>("claude_plugin_reveal", { root }),
  handoffStart: (id: string) => invoke<void>("handoff_start", { id }),
  handoffCancel: (id: string) => invoke<void>("handoff_cancel", { id }),
  /** Demande l'état de la session : il arrive par `handoff:changed`. */
  handoffRefresh: (root: string, id: string) => invoke<void>("handoff_refresh", { root, id }),
  handoffPathsSave: (root: string, paths: HandoffPaths) => invoke<HandoffPaths>("handoff_paths_save", { root, paths }),
};

export function basename(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

export function dirname(path: string): string {
  const i = path.lastIndexOf("/");
  return i <= 0 ? "/" : path.slice(0, i);
}
