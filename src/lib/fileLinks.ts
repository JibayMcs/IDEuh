// Fichiers partagés entre les nœuds d'un graphe : deux nœuds dont les verrous se recouvrent
// (l'un au moins en exclusif) ne tournent jamais en même temps, même sans dépendance. Même
// règle que l'ordonnanceur (scheduler/mod.rs : overlap, conflicts).

export interface LockSpec {
  pattern: string;
  mode: "exclusive" | "shared";
}

export interface FileLink {
  a: string;
  b: string;
  /** Zones communes (le motif le plus précis de chaque recouvrement). */
  patterns: string[];
}

const literalPrefix = (p: string) => p.replace(/^\.\//, "").split(/[*?[{]/)[0];

/** Deux motifs peuvent-ils désigner un même fichier ? L'un des préfixes littéraux prolonge
 *  l'autre (approximation prudente, comme l'ordonnanceur). */
export function overlap(a: string, b: string): boolean {
  const [pa, pb] = [literalPrefix(a), literalPrefix(b)];
  return pa.startsWith(pb) || pb.startsWith(pa);
}

/** Paires de nœuds qui ne peuvent pas tourner ensemble à cause de leurs verrous, hors celles
 *  déjà reliées par une dépendance directe (elles se suivent de toute façon). */
export function fileLinks(nodes: { id: string; depends: string[]; locks: LockSpec[] }[]): FileLink[] {
  const linked = (a: string, b: string) =>
    nodes.some((n) => (n.id === a && n.depends.includes(b)) || (n.id === b && n.depends.includes(a)));
  const out: FileLink[] = [];
  for (let i = 0; i < nodes.length; i++) {
    for (let j = i + 1; j < nodes.length; j++) {
      const [x, y] = [nodes[i], nodes[j]];
      if (linked(x.id, y.id)) continue;
      const patterns = new Set<string>();
      for (const lx of x.locks) {
        for (const ly of y.locks) {
          if ((lx.mode === "exclusive" || ly.mode === "exclusive") && overlap(lx.pattern, ly.pattern)) {
            // Le motif le plus précis dit le mieux ce qui est partagé.
            patterns.add(literalPrefix(lx.pattern).length >= literalPrefix(ly.pattern).length ? lx.pattern : ly.pattern);
          }
        }
      }
      if (patterns.size) out.push({ a: x.id, b: y.id, patterns: [...patterns] });
    }
  }
  return out;
}
