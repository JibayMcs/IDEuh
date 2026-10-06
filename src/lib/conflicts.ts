// Blocs de conflit d'un fichier en cours de fusion (marqueurs `<<<<<<<`, `|||||||` en
// diff3, `=======`, `>>>>>>>`) et leur résolution : version actuelle, entrante, ou les deux.

/** Lignes (numérotées à partir de 1) des marqueurs d'un bloc. */
export interface ConflictBlock {
  start: number;
  /** Marqueur de la version commune (style diff3), s'il y en a un. */
  base?: number;
  mid: number;
  end: number;
}

export type Choice = "ours" | "theirs" | "both";

const isMarker = (line: string, marker: string) => line === marker || line.startsWith(marker + " ");

/** Blocs de conflit complets du texte (un bloc mal formé est ignoré). */
export function parseConflicts(lines: string[]): ConflictBlock[] {
  const blocks: ConflictBlock[] = [];
  let open: Partial<ConflictBlock> | null = null;
  lines.forEach((raw, i) => {
    const line = raw.replace(/\r$/, "");
    const n = i + 1;
    if (isMarker(line, "<<<<<<<")) open = { start: n };
    else if (open && open.mid === undefined && isMarker(line, "|||||||")) open.base = n;
    else if (open && open.mid === undefined && line === "=======") open.mid = n;
    else if (open && open.mid !== undefined && isMarker(line, ">>>>>>>")) {
      blocks.push({ ...(open as ConflictBlock), end: n });
      open = null;
    }
  });
  return blocks;
}

/** Lignes qui remplacent le bloc (marqueurs compris) pour le choix donné. */
export function resolveBlock(lines: string[], block: ConflictBlock, choice: Choice): string[] {
  const ours = lines.slice(block.start, (block.base ?? block.mid) - 1);
  const theirs = lines.slice(block.mid, block.end - 1);
  return choice === "ours" ? ours : choice === "theirs" ? theirs : [...ours, ...theirs];
}

/** Texte entier avec le bloc `index` résolu. */
export function resolveIn(text: string, index: number, choice: Choice): string {
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const lines = text.split(/\r?\n/);
  const block = parseConflicts(lines)[index];
  if (!block) return text;
  return [...lines.slice(0, block.start - 1), ...resolveBlock(lines, block, choice), ...lines.slice(block.end)].join(
    eol,
  );
}
