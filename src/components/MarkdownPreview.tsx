import { convertFileSrc } from "@tauri-apps/api/core";
import { createEffect, createSignal, For, on, onCleanup } from "solid-js";
import { api } from "../lib/api";
import { monaco } from "../lib/monaco";
import { isExternal, type PreviewBlock, previewBlocks, resolveRelative } from "../lib/markdownPreview";
import { reportError } from "../lib/store";
import { openFile } from "../lib/tabs";

/** Délai de regroupement des frappes avant de refaire l'aperçu. */
const RENDER_DELAY = 120;

/**
 * Aperçu d'un fichier Markdown ouvert dans l'éditeur : mis à jour pendant la frappe, défilement
 * synchronisé avec l'éditeur dans les deux sens (chaque bloc connaît sa ligne de départ).
 * Images relatives servies par le protocole de fichiers du projet ; liens web ouverts dans le
 * navigateur, liens vers un fichier du projet ouverts dans IDEuh.
 */
export default function MarkdownPreview(props: { path: string; editor: monaco.editor.IStandaloneCodeEditor }) {
  const [blocks, setBlocks] = createSignal<PreviewBlock[]>([]);
  let box!: HTMLDivElement;
  let timer: number | undefined;

  createEffect(
    on(
      () => props.path,
      () => {
        const model = props.editor.getModel();
        if (!model) return;
        const render = () => setBlocks(previewBlocks(model.getValue()));
        render();
        const sub = model.onDidChangeContent(() => {
          clearTimeout(timer);
          timer = window.setTimeout(render, RENDER_DELAY);
        });
        onCleanup(() => {
          sub.dispose();
          clearTimeout(timer);
        });
      },
    ),
  );

  // Images relatives au document : servies depuis le disque.
  createEffect(
    on(blocks, () => {
      queueMicrotask(() => {
        for (const img of box.querySelectorAll<HTMLImageElement>("img[src]")) {
          const src = img.getAttribute("src")!;
          if (/^(https?:|data:|asset:|blob:)/i.test(src) || img.dataset.local) continue;
          img.dataset.local = "1";
          img.src = convertFileSrc(src.startsWith("/") ? src : resolveRelative(props.path, src));
        }
      });
    }),
  );

  // Défilement synchronisé : l'un des deux mène, l'autre suit (sans renvoyer l'événement).
  let leader: "editor" | "preview" | null = null;
  let release: number | undefined;
  const lead = (who: "editor" | "preview") => {
    leader = who;
    clearTimeout(release);
    release = window.setTimeout(() => (leader = null), 120);
  };
  const elements = () => [...box.querySelectorAll<HTMLElement>(".md-block")];

  const followEditor = () => {
    if (leader === "preview") return;
    lead("editor");
    const top = props.editor.getScrollTop();
    // Ligne (fractionnaire) en haut de l'éditeur.
    const lineHeight = props.editor.getOption(monaco.editor.EditorOption.lineHeight);
    const line = 1 + top / lineHeight;
    const els = elements();
    let i = els.findIndex(
      (el, k) => Number(el.dataset.line) <= line && (k === els.length - 1 || Number(els[k + 1].dataset.line) > line),
    );
    if (i < 0) i = 0;
    const el = els[i];
    if (!el) return;
    const start = Number(el.dataset.line);
    const end = i + 1 < els.length ? Number(els[i + 1].dataset.line) : props.editor.getModel()!.getLineCount() + 1;
    const frac = Math.min(1, Math.max(0, (line - start) / Math.max(1, end - start)));
    box.scrollTop = el.offsetTop - box.offsetTop + frac * el.offsetHeight;
  };

  const followPreview = () => {
    if (leader === "editor") return;
    lead("preview");
    const y = box.scrollTop + box.offsetTop;
    const els = elements();
    const i = Math.max(
      0,
      els.findIndex((el) => el.offsetTop + el.offsetHeight > y),
    );
    const el = els[i];
    if (!el) return;
    const start = Number(el.dataset.line);
    const end = i + 1 < els.length ? Number(els[i + 1].dataset.line) : props.editor.getModel()!.getLineCount() + 1;
    const frac = Math.min(1, Math.max(0, (y - el.offsetTop) / Math.max(1, el.offsetHeight)));
    const line = start + frac * (end - start);
    const lineHeight = props.editor.getOption(monaco.editor.EditorOption.lineHeight);
    props.editor.setScrollTop(props.editor.getTopForLineNumber(Math.floor(line)) + (line % 1) * lineHeight);
  };

  createEffect(() => {
    const sub = props.editor.onDidScrollChange((e) => e.scrollTopChanged && followEditor());
    onCleanup(() => sub.dispose());
  });

  const onClick = (e: MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    const href = a?.getAttribute("href");
    if (!href) return;
    e.preventDefault();
    if (isExternal(href)) void api.openUrl(href).catch(reportError);
    else if (!href.startsWith("#")) openFile(resolveRelative(props.path, href));
  };

  return (
    <div class="md-preview" ref={box} onScroll={followPreview} onClick={onClick}>
      <For each={blocks()}>{(b) => <div class="md-block" data-line={b.line} innerHTML={b.html} />}</For>
    </div>
  );
}
