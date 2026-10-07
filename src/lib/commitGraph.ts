// Graphe des branches de l'Historique : chaque commit reçoit une colonne (« voie »), et
// chaque ligne sait quelles voies la traversent, lesquelles convergent vers son commit et
// vers quelles voies partent ses parents. Fonction pure (testée) ; dessin : History.tsx.
// Les commits arrivent dans l'ordre topologique (enfants avant parents).

export interface GraphRow {
  /** Voie du commit. */
  col: number;
  /** Voies au-dessus de la ligne : commit attendu dans chacune (null : libre). */
  top: (string | null)[];
  /** Voies en dessous, après ce commit. */
  bottom: (string | null)[];
  /** Voies du dessus qui aboutissent à ce commit (ses enfants). */
  incoming: number[];
  /** Voie (en dessous) de chacun des parents, dans l'ordre. */
  parents: number[];
}

export function commitGraph(commits: { id: string; parents: string[] }[]): GraphRow[] {
  let lanes: (string | null)[] = [];
  const rows: GraphRow[] = [];
  for (const c of commits) {
    const incoming = lanes.flatMap((id, k) => (id === c.id ? [k] : []));
    let col = incoming.length ? incoming[0] : lanes.indexOf(null);
    if (col < 0) col = lanes.length;
    const next = [...lanes];
    while (next.length <= col) next.push(null);
    for (const k of incoming) next[k] = null;
    const parents = c.parents.map((p, i) => {
      // Parent déjà attendu par une autre voie : on la rejoint, sauf pour le premier parent
      // attendu plus à droite, qui revient sur la voie du commit (le tronc reste à gauche).
      let j = next.indexOf(p);
      if (i === 0 && j > col) {
        next[j] = null;
        next[col] = p;
        j = col;
      } else if (j < 0) {
        j = i === 0 ? col : next.indexOf(null);
        if (j < 0) j = next.length;
        next[j] = p;
      }
      return j;
    });
    while (next.length && next[next.length - 1] === null) next.pop();
    rows.push({ col, top: lanes, bottom: next, incoming, parents });
    lanes = next;
  }
  return rows;
}

/** Nombre de voies à prévoir (largeur du dessin). */
export const graphWidth = (rows: GraphRow[]) =>
  rows.reduce((w, r) => Math.max(w, r.top.length, r.bottom.length, r.col + 1), 0);
