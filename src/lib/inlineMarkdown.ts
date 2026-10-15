// Mise en forme légère du Markdown (messages d'agent, objectif d'un graphe) : `code`, **gras**
// et *italique* dans une ligne ; titres, puces, listes numérotées et blocs de code. Pas de
// HTML produit : l'interface construit les éléments.

export type Inline = { kind: "text" | "code" | "bold" | "italic"; text: string };
export type Block =
  | { kind: "p" | "li"; parts: Inline[] }
  | { kind: "ol"; num: string; parts: Inline[] }
  | { kind: "h"; level: number; parts: Inline[] }
  | { kind: "pre"; text: string };

/** Morceaux d'une ligne : texte, `code` (``avec ` dedans`` compris), **gras**, *italique*
 *  (non imbriqués). */
export function inlineParts(line: string): Inline[] {
  const out: Inline[] = [];
  const re = /(`+)(.+?)\1(?!`)|\*\*([^*]+)\*\*|(?<![\w*])\*([^*\s][^*]*?)\*(?![\w*])/g;
  let last = 0;
  for (let m = re.exec(line); m; m = re.exec(line)) {
    if (m.index > last) out.push({ kind: "text", text: line.slice(last, m.index) });
    if (m[2] !== undefined) out.push({ kind: "code", text: m[2].trim() || m[2] });
    else if (m[3] !== undefined) out.push({ kind: "bold", text: m[3] });
    else out.push({ kind: "italic", text: m[4] });
    last = re.lastIndex;
  }
  if (last < line.length) out.push({ kind: "text", text: line.slice(last) });
  return out;
}

/** Lignes d'un texte : blocs de code (```), titres (`#`), listes numérotées (`1. `), puces
 *  (`- `, `* `), paragraphes. */
export function blocks(text: string): Block[] {
  const out: Block[] = [];
  let code: string[] | null = null;
  for (const raw of text.split("\n")) {
    if (/^\s*```/.test(raw)) {
      if (code) {
        out.push({ kind: "pre", text: code.join("\n") });
        code = null;
      } else code = [];
      continue;
    }
    if (code) {
      code.push(raw);
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(raw);
    if (heading) {
      out.push({ kind: "h", level: heading[1].length, parts: inlineParts(heading[2]) });
      continue;
    }
    const ordered = /^\s*(\d+)[.)]\s+(.*)$/.exec(raw);
    if (ordered) {
      out.push({ kind: "ol", num: ordered[1], parts: inlineParts(ordered[2]) });
      continue;
    }
    const bullet = /^\s*[-*+]\s+(.*)$/.exec(raw);
    out.push(bullet ? { kind: "li", parts: inlineParts(bullet[1]) } : { kind: "p", parts: inlineParts(raw) });
  }
  // Bloc de code jamais refermé : affiché tel quel.
  if (code) out.push({ kind: "pre", text: code.join("\n") });
  return out;
}

/** Texte sans mise en forme, sur une ligne (carte « Objectif » du graphe) : les blocs de code
 *  sont omis, le reste mis bout à bout. */
export function plainText(text: string): string {
  return blocks(text)
    .map((b) => (b.kind === "pre" ? "" : b.parts.map((p) => p.text).join("")))
    .filter((line) => line.trim())
    .join(" ")
    .replace(/\s+/g, " ")
    .trim();
}
