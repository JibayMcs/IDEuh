/* @refresh reload */
// Réglages (miroir de crates/ideuh-core/src/settings.rs). Le fichier TOML est la source de vérité :
// on le relit à chaque événement `settings:changed` émis par le backend.
import { type AssistantInfo, assistantOf, type Rung, setAssistants } from "./assistants";
import { createEffect, createMemo, createRoot, createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "./events";
import type { Executor } from "./api";
import { DEFAULT_HANDOFF_TIMEOUT_MIN } from "./handoff";

export type { Rung };

export type ThemeSetting = "dark" | "light" | "system";
/** « auto » = langue du système. */
export type LanguageSetting = "auto" | "fr" | "en";

export interface Settings {
  appearance: {
    theme: ThemeSetting;
    uiFontSize: number;
    language: LanguageSetting;
    showCosts: boolean;
    /** Ressources de la machine dans la barre de titre. */
    showSystem: boolean;
  };
  editor: {
    fontFamily: string;
    fontSize: number;
    lineHeight: number;
    tabSize: number;
    wordWrap: boolean;
    minimap: boolean;
  };
  terminal: { fontSize: number; shell: string; webglRenderer: boolean; scrollback: number };
  /** Options de lancement de Claude : une option (et sa valeur) par entrée. */
  claude: {
    binary: string;
    args: string[];
    bypassArgs: string[];
    trustProjects: boolean;
    /** Délai maximal (minutes) de la passation avant abandon. */
    handoffTimeoutMin: number;
    /** Fenêtre de contexte des conversations pour la jauge : déduite, 200k ou 1M. */
    contextWindow: "auto" | "200k" | "1m";
  };
  /** Assistant de chaque rôle : Claude Code, Codex CLI ou un modèle local (Ollama, via Codex). */
  assistants: {
    conversations: Executor;
    tasks: Executor;
    planner: Executor;
    agents: Executor;
    review: Executor;
    commit: Executor;
    /** Modèle de Codex ; vide = celui de ~/.codex/config.toml. */
    codexModel: string;
    /** Escalade des agents des graphes, et réparations sur un palier avant de monter. */
    escalation: boolean;
    repairsPerRung: number;
    /** Palier de départ (indice dans l'échelle) de chaque correction successive d'un même nœud ; la dernière valeur vaut pour les suivantes. */
    correctionRungs: number[];
    claudeLadder: Rung[];
    codexLadder: Rung[];
    /** Assistants déclarés (`[[assistants.custom]]`) : édités dans le fichier, rendus tels quels. */
    custom: unknown[];
  };
  /** Par langage : utiliser le serveur du système plutôt que celui géré par IDEuh. */
  lsp: Record<string, { useSystem: boolean; systemPath: string }>;
  /** Raccourcis personnalisés : identifiant de commande → combinaison(s), "" = désactivé. */
  keys: Record<string, string>;
  /** Extensions désactivées (identifiants) ; plugin Claude Code intégré (nouvelles sessions). */
  plugins: { disabled: string[]; claudeEnabled: boolean };
  security: { bypassPermissions: boolean };
  /** Messages de commit générés par Claude : modèle et consignes. */
  git: { commitModel: string; commitPrompt: string; autoFetchMinutes: number };
  /** Tâches parallèles : vérification automatique et réparation par l'agent. */
  tasks: {
    autoVerify: boolean;
    autoRepair: boolean;
    maxAttempts: number;
    parallelGates: number;
    /** Toutes les vérifications dans une seule file ; les agents des graphes ne lancent pas
     *  eux-mêmes les suites de tests. */
    serialTests: boolean;
    /** Outils MCP permis d'office aux agents des tâches. */
    allowMcp: boolean;
    /** Nouveaux graphes : modèles (alias ou identifiant complet) et autonomie des agents. */
    agentModel: string;
    plannerModel: string;
    autonomy: "auto" | "edits" | "bypass";
    /** Relecture par un second Claude : jamais, à la demande, informative ou bloquante. */
    review: ReviewMode;
    reviewModel: string;
    /** Builds Rust des tâches dans `.ideuh/worktrees/.target`, vidé au-delà de `buildDirMaxGb`. */
    sharedBuildDir: boolean;
    buildDirMaxGb: number;
    /** Chemin de Codex CLI (agents sous Codex ou modèle local) ; vide = détection. */
    codexBinary: string;
    /** Projets Cargo : compilations sans débogage ni incrémental, pour les agents et les gates. */
    slimRustProfile: boolean;
    /** `CARGO_BUILD_JOBS` des agents et des gates (0 = automatique). */
    cargoBuildJobs: number;
    /** Gates Rust qui compilent en même temps sur la machine (0 = sans limite). */
    rustBuilds: number;
    /** Limite par nœud ; vide = automatique pour les agents, « none » = aucune. */
    memoryMax: string;
    memorySwap: boolean;
    /** Tours sans changement du worktree et à réponse identique avant de bloquer le nœud (0 = jamais). */
    loopThreshold: number;
  };
  /** Alertes de bureau : terminé, échec, action attendue ; seulement sans le focus. */
  notifications: {
    desktop: boolean;
    onDone: boolean;
    onError: boolean;
    onAction: boolean;
    onlyUnfocused: boolean;
    sound: boolean;
  };
  files: { watchExclude: string[] };
  /** Quand les serveurs de langage tournent ; arrêt après inactivité (0 = jamais). */
  analysis: { mode: AnalysisMode; idleStopMinutes: number; index: boolean; indexMaxFiles: number };
}

/** Options du mode Bypass par défaut (miroir de `DEFAULT_BYPASS_ARGS`). */
export const DEFAULT_BYPASS_ARGS = ["--permission-mode bypassPermissions", "--allow-dangerously-skip-permissions"];

/** Consignes de génération des messages de commit par défaut (miroir de `DEFAULT_COMMIT_PROMPT`). */
export const DEFAULT_COMMIT_PROMPT = `Rédige le message de commit Git des modifications ci-dessous.
- Première ligne : résumé de 72 caractères au plus, sans point final.
- Si utile, une ligne vide puis une liste à tirets des changements notables (le pourquoi plutôt que le comment).
- Même langue et même style que les commits récents du dépôt.
- Réponds uniquement avec le message, sans bloc de code ni commentaire.`;

/** Options ajoutées au lancement de Claude, telles qu'écrites dans les réglages. */
export const claudeOptions = (bypass = settings.security.bypassPermissions) => [
  ...settings.claude.args,
  ...(bypass ? settings.claude.bypassArgs : []),
];

/**
 * Limite de mémoire au format de systemd (miroir de `platform::memory_max_valid`) : vide
 * (automatique), « none » ou « 0 » (aucune), un nombre suivi de K, M, G ou T, ou un pourcentage de la
 * mémoire (au plus 100 %).
 */
export function validMemoryMax(value: string): boolean {
  const v = value.trim();
  if (v === "" || v === "none" || v === "0") return true;
  const percent = /^(\d+(?:\.\d+)?)%$/.exec(v);
  if (percent) return parseFloat(percent[1]) <= 100;
  return /^\d+(?:\.\d+)?[KMGT]$/.test(v);
}

export type AnalysisMode = "on-demand" | "auto" | "off";
export type ReviewMode = "off" | "manual" | "advisory" | "blocking";

export const [settings, setSettingsStore] = createStore<Settings>({
  appearance: { theme: "dark", uiFontSize: 13, language: "auto", showCosts: true, showSystem: true },
  editor: {
    fontFamily: "JetBrains Mono Variable",
    fontSize: 13,
    lineHeight: 20,
    tabSize: 4,
    wordWrap: false,
    minimap: false,
  },
  terminal: { fontSize: 13, shell: "", webglRenderer: false, scrollback: 10000 },
  claude: {
    binary: "",
    args: [],
    bypassArgs: [...DEFAULT_BYPASS_ARGS],
    trustProjects: true,
    handoffTimeoutMin: DEFAULT_HANDOFF_TIMEOUT_MIN,
    contextWindow: "auto",
  },
  assistants: {
    conversations: "claude",
    tasks: "claude",
    planner: "claude",
    agents: "claude",
    review: "claude",
    commit: "claude",
    codexModel: "",
    escalation: true,
    repairsPerRung: 1,
    correctionRungs: [0, 1, 2],
    claudeLadder: [
      { model: "haiku", effort: "", confirm: false },
      { model: "sonnet", effort: "", confirm: false },
      { model: "opus", effort: "", confirm: false },
      { model: "fable", effort: "", confirm: true },
    ],
    codexLadder: [
      { model: "gpt-6-luna", effort: "low", confirm: false },
      { model: "gpt-6-luna", effort: "medium", confirm: false },
      { model: "gpt-6.1-sol", effort: "medium", confirm: false },
      { model: "gpt-6.1-sol", effort: "high", confirm: false },
      { model: "gpt-6-astra", effort: "high", confirm: true },
    ],
    custom: [],
  },
  lsp: {},
  keys: {},
  plugins: { disabled: [], claudeEnabled: true },
  security: { bypassPermissions: false },
  git: { commitModel: "sonnet", commitPrompt: "", autoFetchMinutes: 10 },
  tasks: {
    autoVerify: true,
    autoRepair: true,
    maxAttempts: 3,
    parallelGates: 2,
    serialTests: true,
    allowMcp: true,
    agentModel: "sonnet",
    plannerModel: "opus",
    autonomy: "auto",
    review: "advisory",
    reviewModel: "sonnet",
    sharedBuildDir: false,
    buildDirMaxGb: 20,
    codexBinary: "",
    slimRustProfile: true,
    cargoBuildJobs: 0,
    rustBuilds: 2,
    memoryMax: "",
    memorySwap: false,
    loopThreshold: 3,
  },
  notifications: { desktop: true, onDone: true, onError: true, onAction: true, onlyUnfocused: true, sound: false },
  files: { watchExclude: [] },
  analysis: { mode: "on-demand", idleStopMinutes: 15, index: true, indexMaxFiles: 20000 },
});

export const [settingsPath, setSettingsPath] = createSignal("");

const systemDark = window.matchMedia("(prefers-color-scheme: dark)");
const [systemPrefersDark, setSystemPrefersDark] = createSignal(systemDark.matches);
systemDark.addEventListener("change", (e) => setSystemPrefersDark(e.matches));

/** Thème réellement appliqué (« system » résolu). */
export const effectiveTheme = createRoot(() =>
  createMemo<"dark" | "light">(() => {
    const t = settings.appearance.theme;
    if (t === "system") return systemPrefersDark() ? "dark" : "light";
    return t;
  }),
);

/** Pile de polices de l'éditeur et des terminaux, avec repli si la police choisie manque. */
export function monoFontStack(): string {
  const preferred = settings.editor.fontFamily.trim();
  const fallback = "'JetBrains Mono Variable', 'JetBrains Mono', 'DejaVu Sans Mono', monospace";
  return preferred ? `'${preferred.replace(/'/g, "")}', ${fallback}` : fallback;
}

export async function loadSettings() {
  const { settings: s, path } = await invoke<{ settings: Settings; path: string }>("settings_get");
  setSettingsStore(reconcile(s));
  setSettingsPath(path);
  await loadAssistants();
}

/** Liste du registre, relue avec les réglages ; en cas d'échec, la précédente reste. */
async function loadAssistants() {
  try {
    const list = await invoke<AssistantInfo[] | undefined>("assistants_list");
    if (list?.length) setAssistants(list);
  } catch (e) {
    console.error(e);
  }
}

/** Échelle d'escalade d'un assistant : celles des préférences, ou celle de sa déclaration. */
export function ladderOf(id: string): Rung[] {
  if (id === "claude") return settings.assistants.claudeLadder;
  if (id === "codex") return settings.assistants.codexLadder;
  return assistantOf(id)?.ladder ?? [];
}

export async function saveSettings(s: Settings) {
  await invoke("settings_save", { settings: s });
}

/** Modifie un réglage et l'enregistre immédiatement. */
export async function updateSettings(mutate: (s: Settings) => void) {
  const copy: Settings = JSON.parse(JSON.stringify(settings));
  mutate(copy);
  await saveSettings(copy);
}

listen<Settings>("settings:changed", ({ payload }) => {
  setSettingsStore(reconcile(payload));
  void loadAssistants();
});

// Thème et taille de l'interface appliqués au document.
createRoot(() => {
  createEffect(() => {
    document.documentElement.dataset.theme = effectiveTheme();
    document.documentElement.style.setProperty("--ui-font-size", `${settings.appearance.uiFontSize}px`);
  });
});
