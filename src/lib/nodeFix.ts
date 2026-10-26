// Correction d'un nœud arrêté (panneau du nœud) : choix par point de relecture, puis
// demande envoyée au backend. Fonctions pures (testées).
import type { Finding, FixRequest } from "./api";

/** Pour chaque point : le corriger, l'écarter (avec une raison) ou le laisser. */
export type FindingChoice = "fix" | "dismiss" | "leave";

/** Bloquants et majeurs à corriger d'office ; mineurs et points à vérifier hors du dépôt laissés. */
export const defaultChoice = (f: Finding): FindingChoice =>
  f.severity === "minor" || f.severity === "external" ? "leave" : "fix";

export function fixRequest(choices: FindingChoice[], reasons: string[], instruction: string): FixRequest {
  return {
    findings: choices.flatMap((c, i) => (c === "fix" ? [i] : [])),
    dismiss: choices.flatMap((c, i): [number, string][] => (c === "dismiss" ? [[i, reasons[i]?.trim() ?? ""]] : [])),
    instruction: instruction.trim(),
  };
}

/** Ce que fera le bouton : corriger (nœud de correction), seulement relancer, ou rien. */
export function fixMode(request: FixRequest, hasReport: boolean): "fix" | "rerun" | "none" {
  if (request.findings.length || request.instruction || hasReport) return "fix";
  return request.dismiss.length ? "rerun" : "none";
}
