// Actions possibles sur un nœud selon son kind et son état (panneau du nœud, NodeActions).
// Fonctions pures (testées) ; ce que fait chaque action reste dans orchestrator.ts.
import { ACTIVE_STATES, type NodeKind, type NodeState } from "./api";

export type NodeActionId =
  /** Correction (nœud Correction) ou, s'il n'y a qu'à écarter, relance. */
  | "fix"
  /** Consigne à l'agent arrêté. */
  | "instruct"
  /** « C'est fait » d'une action humaine. */
  | "done"
  | "approve"
  | "seeChanges"
  /** Relancer (« Revérifier » pour un agent). */
  | "retry"
  | "reset"
  /** Valider tel quel. */
  | "markDone"
  | "skip"
  /** Annuler la montée : retire le relais en attente d'accord. */
  | "cancelClimb"
  | "follow"
  | "session"
  | "watch"
  | "takeOver"
  | "stop";

export interface ActionNode {
  kind: NodeKind;
  state: NodeState;
  taskId?: string | null;
  /** Relais d'une montée (greffé après un nœud qui a buté). */
  climb?: unknown;
  message?: string | null;
}

export interface ActionContext {
  /** Un run est en cours (ses changements peuvent être montrés). */
  run?: boolean;
  /** Session Claude de l'agent connue (pour prendre la main). */
  session?: boolean;
  /** Fenêtre principale (prendre la main n'y est possible que là). */
  mainWindow?: boolean;
}

const isActive = (n: ActionNode) => ACTIVE_STATES.includes(n.state);
/** Nœud qui attend une décision de l'utilisateur. */
export const isWaiting = (n: ActionNode) => n.state === "blocked" || n.state === "failed";

/** Le nœud peut être corrigé par un nœud Correction. */
export const canFix = (n: ActionNode) =>
  (n.state === "blocked" && ["review", "check", "test", "shell", "approval"].includes(n.kind)) ||
  (n.state === "failed" && n.kind !== "agent");

/** Vérification arrêtée : son rapport suffit à lancer une correction. */
export const hasReport = (n: ActionNode) => n.state === "blocked" && ["check", "test", "shell"].includes(n.kind);

/** Décisions d'un nœud arrêté ou en échec, dans l'ordre des boutons du panneau. */
export function decisionActions(n: ActionNode, ctx: ActionContext = {}): NodeActionId[] {
  if (!isWaiting(n)) return [];
  const blocked = n.state === "blocked";
  const gate = n.kind === "human" || n.kind === "approval";
  const out: NodeActionId[] = [];
  if (canFix(n)) out.push("fix");
  if (blocked && n.kind === "agent") out.push("instruct");
  if (blocked && n.kind === "human") out.push("done");
  if (blocked && n.kind === "approval") {
    out.push("approve");
    if (ctx.run) out.push("seeChanges");
  }
  if ((blocked && !gate) || n.state === "failed") out.push("retry");
  if (n.kind === "agent" && n.taskId) out.push("reset");
  if (blocked && !gate) out.push("markDone");
  if (n.state === "blocked" && n.climb && n.message?.startsWith("Montée vers")) out.push("cancelClimb");
  out.push("skip");
  return out;
}

/** Actions sur l'exécution (pied du panneau) : suivre la tâche, regarder, prendre la main… */
export function runActions(n: ActionNode, ctx: ActionContext = {}): NodeActionId[] {
  const out: NodeActionId[] = [];
  if (n.taskId) {
    out.push("follow");
    if (!isActive(n)) out.push("session");
    else {
      if (n.kind === "agent") out.push("watch");
      if (ctx.mainWindow && ctx.session) out.push("takeOver");
      if (n.state === "running" || n.state === "repairing") out.push("stop");
    }
  }
  if (n.state === "pending" || n.state === "ready") out.push("skip");
  return out;
}

/** Toutes les actions d'un nœud, sans doublon (décisions d'abord). */
export function nodeActions(n: ActionNode, ctx: ActionContext = {}): NodeActionId[] {
  return [...new Set([...decisionActions(n, ctx), ...runActions(n, ctx)])];
}

/**
 * Ce que devient un message « Parler » : consigne à l'agent arrêté, demande de correction,
 * agent occupé (il faut l'arrêter ou prendre la main d'abord), ou rien à dire à ce nœud.
 */
export function talkMode(n: ActionNode): "instruct" | "fix" | "busy" | "none" {
  if (n.state === "blocked" && n.kind === "agent") return "instruct";
  if (canFix(n)) return "fix";
  if ((n.kind === "agent" || n.kind === "explore") && isActive(n)) return "busy";
  return "none";
}
