// Mise en forme légère des messages d'agent : `code` et **gras** dans une ligne, puces et
// titres en début de ligne. Pas de HTML produit : l'interface construit les éléments.

export type Inline = { kind: "text" | "code" | "bold"; text: string };
export type Block = { kind: "p" | "li" | "h"; parts: Inline[] };

/** Morceaux d'une ligne : texte, `code`, **gras** (non imbriqués). */
export function inlineParts(line: string): Inline[] {
  const out: Inline[] = [];
  const re = /`([^`]+)`|\*\*([^*]+)\*\*/g;
  let last = 0;
  for (let m = re.exec(line); m; m = re.exec(line)) {
    if (m.index > last) out.push({ kind: "text", text: line.slice(last, m.index) });
    out.push(m[1] !== undefined ? { kind: "code", text: m[1] } : { kind: "bold", text: m[2] });
    last = re.lastIndex;
  }
  if (last < line.length) out.push({ kind: "text", text: line.slice(last) });
  return out;
}

/** Lignes d'un message : puces (`- `, `* `, `1. `), titres (`#`), paragraphes. */
export function blocks(text: string): Block[] {
  return text.split("\n").map((raw) => {
    const bullet = /^\s*(?:[-*]|\d+\.)\s+(.*)$/.exec(raw);
    if (bullet) return { kind: "li", parts: inlineParts(bullet[1]) };
    const heading = /^#{1,6}\s+(.*)$/.exec(raw);
    if (heading) return { kind: "h", parts: inlineParts(heading[1]) };
    return { kind: "p", parts: inlineParts(raw) };
  });
}
