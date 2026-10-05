// Recherche floue de chemins, façon « Go to file » : les lettres de la requête doivent
// apparaître dans l'ordre ; on favorise le nom de fichier, les débuts de mots et les suites.

export interface FuzzyMatch {
  path: string;
  score: number;
  /** Positions des caractères trouvés dans `path` (pour le surlignage). */
  positions: number[];
}

function isBoundary(text: string, i: number): boolean {
  if (i === 0) return true;
  const prev = text[i - 1];
  const cur = text[i];
  return "/._- ".includes(prev) || (prev === prev.toLowerCase() && cur !== cur.toLowerCase());
}

/** Score d'une correspondance de `query` (déjà en minuscules) dans `text` à partir de `offset`, ou null. */
function matchFrom(
  text: string,
  lower: string,
  query: string,
  offset: number,
): { score: number; positions: number[] } | null {
  const positions: number[] = [];
  let score = 0;
  let from = offset;
  let prev = -2;
  for (const ch of query) {
    if (ch === " ") continue;
    // Préférence pour une occurrence en début de mot si elle existe plus loin.
    let idx = lower.indexOf(ch, from);
    if (idx < 0) return null;
    if (!isBoundary(text, idx) && idx !== prev + 1) {
      let j = lower.indexOf(ch, idx + 1);
      while (j >= 0 && !isBoundary(text, j)) j = lower.indexOf(ch, j + 1);
      if (j >= 0) idx = j;
    }
    score += 1;
    if (idx === prev + 1) score += 5; // suite de caractères
    if (isBoundary(text, idx)) score += 8; // début de mot
    positions.push(idx);
    prev = idx;
    from = idx + 1;
  }
  return { score, positions };
}

export function fuzzyMatch(path: string, query: string): FuzzyMatch | null {
  const q = query.toLowerCase().trim();
  if (!q) return { path, score: 0, positions: [] };
  const lower = path.toLowerCase();
  const nameStart = path.lastIndexOf("/") + 1;

  // D'abord dans le nom de fichier seul (beaucoup plus pertinent), sinon dans tout le chemin.
  const inName = q.includes("/") ? null : matchFrom(path, lower, q, nameStart);
  const best = inName ? { ...inName, score: inName.score + 100 } : matchFrom(path, lower, q, 0);
  if (!best) return null;
  // À score égal, les chemins courts d'abord.
  return { path, score: best.score * 10 - path.length / 10, positions: best.positions };
}

export function fuzzySearch(paths: string[], query: string, limit = 50): FuzzyMatch[] {
  const out: FuzzyMatch[] = [];
  for (const p of paths) {
    const m = fuzzyMatch(p, query);
    if (m) out.push(m);
  }
  out.sort((a, b) => b.score - a.score);
  return out.slice(0, limit);
}
