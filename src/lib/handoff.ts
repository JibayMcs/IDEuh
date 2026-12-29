// Bornes du champ « Délai de la passation » des Préférences. La passation elle-même est menée
// par le cœur (crates/ideuh-core/src/handoff/).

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
