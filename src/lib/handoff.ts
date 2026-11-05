// Machine d'état de la passation (bouton « Passation » du panneau Claude) : la commande de
// passation est envoyée, on attend que Claude ait fini son tour, puis une nouvelle
// conversation reçoit la commande de reprise. Logique pure, sans interface, pour les tests.
export type HandoffActivity = "idle" | "working" | "waiting";

export const HANDOFF_COMMAND = "/ideuh:handoff";
export const RESUME_COMMAND = "/ideuh:reprise";

/** Délai maximal par défaut de l'attente de fin de passation (minutes). */
export const DEFAULT_HANDOFF_TIMEOUT_MIN = 15;
/** Bornes du délai (minutes) : mêmes valeurs que HANDOFF_TIMEOUT_MIN / MAX côté Rust (settings.rs). */
export const HANDOFF_TIMEOUT_MIN = 1;
export const HANDOFF_TIMEOUT_MAX = 120;

/** Ramène un délai dans ses bornes (arrondi à la minute) ; une valeur non numérique donne le défaut. */
export function clampHandoffTimeout(minutes: number): number {
  const n = Math.round(minutes);
  if (!Number.isFinite(n)) return DEFAULT_HANDOFF_TIMEOUT_MIN;
  return Math.min(HANDOFF_TIMEOUT_MAX, Math.max(HANDOFF_TIMEOUT_MIN, n));
}

/**
 * Délai (ms) pour qu'un tour démarre après l'envoi ; au-delà, la commande n'est pas reconnue.
 * 45 s : le premier tour d'une session peut démarrer tard (plugin, terminal qui s'ouvre), 20 s
 * donnaient de faux « commande non reconnue ».
 */
export const HANDOFF_START_MS = 45_000;

export type HandoffPhase =
  /** Commande envoyée, Claude n'a pas encore commencé son tour. */
  | "sent"
  /** Claude travaille sur la passation. */
  | "working"
  /** Passation terminée : la nouvelle conversation peut s'ouvrir. */
  | "done"
  | "cancelled"
  | "timeout"
  /** Aucun tour n'a démarré après l'envoi : la session ne reconnaît pas la commande. */
  | "unrecognized"
  /** La session s'est arrêtée avant la fin. */
  | "lost";

export interface HandoffState {
  phase: HandoffPhase;
  /** Horodatage (ms) de l'envoi de la commande. */
  startedAt: number;
}

export type HandoffEvent =
  /** Nouvel état d'activité de la session (undefined = session terminée). */
  { type: "activity"; activity: HandoffActivity | undefined } | { type: "tick"; now: number } | { type: "cancel" };

export const handoffStart = (now: number): HandoffState => ({ phase: "sent", startedAt: now });

/** En cours : on attend encore (ni terminée, ni annulée, ni en échec). */
export const handoffPending = (s: HandoffState) => s.phase === "sent" || s.phase === "working";

/**
 * Annuler une passation en cours interrompt aussi le tour de Claude (Échap dans le terminal) ;
 * une passation déjà terminée n'a plus rien à interrompre.
 */
export const handoffInterrupts = (s: HandoffState | undefined): boolean => !!s && handoffPending(s);

/**
 * Transition. La fin est le retour à `idle` après avoir vu `working` : l'activité est
 * encore `idle` juste après l'envoi, ce n'est pas la fin. `waiting` (demande de permission)
 * garde l'attente ouverte. Sans tour démarré dans les `HANDOFF_START_MS` suivant l'envoi,
 * la commande n'a pas été reconnue.
 */
export function handoffStep(s: HandoffState, ev: HandoffEvent, timeoutMs: number): HandoffState {
  if (!handoffPending(s)) return s;
  switch (ev.type) {
    case "cancel":
      return { ...s, phase: "cancelled" };
    case "tick":
      if (ev.now - s.startedAt >= timeoutMs) return { ...s, phase: "timeout" };
      if (s.phase === "sent" && ev.now - s.startedAt >= HANDOFF_START_MS) return { ...s, phase: "unrecognized" };
      return s;
    case "activity":
      if (ev.activity === undefined) return { ...s, phase: "lost" };
      if (ev.activity === "working") return { ...s, phase: "working" };
      if (ev.activity === "idle" && s.phase === "working") return { ...s, phase: "done" };
      return s;
  }
}

/** Raison pour laquelle la passation est impossible maintenant (clé de traduction), ou null. */
export function handoffBlocker(c: {
  engine?: string;
  /** Session d'une tâche parallèle : le plugin n'y est pas passé, la passation n'a pas de sens. */
  task?: boolean;
  ready: boolean;
  /** Plugin d'IDEuh chargé au lancement de la session (faux : relancer la session). */
  pluginLoaded?: boolean;
  activity?: HandoffActivity;
  inProgress: boolean;
}): "taskSession" | "notClaude" | "notReady" | "noPlugin" | "busy" | "inProgress" | null {
  if (c.task) return "taskSession";
  if (c.engine && c.engine !== "claude") return "notClaude";
  if (c.inProgress) return "inProgress";
  if (!c.ready) return "notReady";
  if (c.pluginLoaded === false) return "noPlugin";
  if (c.activity !== "idle") return "busy";
  return null;
}
