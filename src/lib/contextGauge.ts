import type { ContextUsage } from "./api";

/** Seuil d'avertissement de la jauge (part de la fenêtre de contexte). */
export const CONTEXT_WARN = 0.7;
/** Seuil d'alerte, avant l'auto-compactage de Claude Code. */
export const CONTEXT_ALERT = 0.85;

export type ContextLevel = "ok" | "warn" | "alert";

/** Part de la fenêtre occupée, en pourcentage entier borné à 0-100. */
export function contextPercent(usage: ContextUsage): number {
  if (usage.window <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((usage.tokens / usage.window) * 100)));
}

/** Niveau de la jauge : neutre, avertissement à 70 %, alerte à 85 % (seuils inclus). */
export function contextLevel(usage: ContextUsage | null): ContextLevel {
  if (!usage || usage.window <= 0) return "ok";
  const ratio = usage.tokens / usage.window;
  if (ratio >= CONTEXT_ALERT) return "alert";
  if (ratio >= CONTEXT_WARN) return "warn";
  return "ok";
}
