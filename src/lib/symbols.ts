// Symboles du projet : résultats de l'index et des serveurs de langage, réunis pour la
// recherche (Ctrl+T). Fonctions pures (testées).
import type { IndexHit, IndexKind } from "./api";

/** Symbole affiché : position du nom (ou de la déclaration, selon le serveur). */
export interface FoundSymbol {
  name: string;
  /** `SymbolKind` LSP. */
  kind: number;
  container?: string;
  path: string;
  range?: { startLineNumber: number; startColumn: number; endLineNumber: number; endColumn: number };
  language: string;
}

/** `SymbolKind` LSP (et Monaco) de chaque genre de l'index. */
const KINDS: Record<IndexKind, number> = {
  module: 2,
  class: 5,
  method: 6,
  property: 7,
  field: 8,
  constructor: 9,
  enum: 10,
  interface: 11,
  function: 12,
  variable: 13,
  constant: 14,
  enummember: 22,
  struct: 23,
  event: 24,
  type: 26,
  macro: 12,
};
export const symbolKind = (k: IndexKind) => KINDS[k] ?? 13;

export const fromIndex = (h: IndexHit): FoundSymbol => ({
  name: h.name,
  kind: symbolKind(h.kind),
  container: h.container,
  path: h.path,
  range: { startLineNumber: h.line, startColumn: h.col, endLineNumber: h.line, endColumn: h.endCol },
  language: h.language,
});

/**
 * Résultats de l'index (classés par pertinence) puis ceux des serveurs qu'il n'a pas : un
 * serveur situe souvent la déclaration entière (attributs, commentaire), d'où la tolérance.
 */
export function mergeSymbols(indexed: FoundSymbol[], servers: FoundSymbol[]): FoundSymbol[] {
  const near = (a: FoundSymbol, b: FoundSymbol) =>
    a.path === b.path &&
    a.name === b.name &&
    Math.abs((a.range?.startLineNumber ?? 0) - (b.range?.startLineNumber ?? 0)) <= 3;
  return [...indexed, ...servers.filter((s) => !indexed.some((i) => near(i, s)))];
}
