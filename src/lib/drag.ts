// Glisser-déposer aux événements pointeur. Le drag-and-drop HTML5 est peu fiable dans la
// webview WebKitGTK de Tauri ; ici tout est maîtrisé : seuil de déclenchement, fantôme qui
// suit le curseur et trait indiquant où l'élément sera déposé.

const THRESHOLD = 5;

export interface DragHandlers {
  /** Texte du fantôme affiché sous le curseur. */
  label: string;
  /** Appelé à chaque mouvement ; renvoie la position du trait d'insertion, ou null. */
  onMove: (x: number, y: number) => DOMRect | null;
  onDrop: (x: number, y: number) => void;
  onStart?: () => void;
  onEnd?: () => void;
}

/**
 * À appeler depuis un `pointerdown`. Tant que le pointeur n'a pas bougé de quelques pixels,
 * rien ne se passe : un simple clic reste un clic.
 */
export function startDrag(e: PointerEvent, h: DragHandlers) {
  if (e.button !== 0) return;
  const x0 = e.clientX;
  const y0 = e.clientY;
  let active = false;
  let ghost: HTMLDivElement | null = null;
  let line: HTMLDivElement | null = null;

  const move = (ev: PointerEvent) => {
    if (!active) {
      if (Math.hypot(ev.clientX - x0, ev.clientY - y0) < THRESHOLD) return;
      active = true;
      document.body.classList.add("dragging");
      ghost = document.body.appendChild(
        Object.assign(document.createElement("div"), { className: "drag-ghost", textContent: h.label }),
      );
      line = document.body.appendChild(Object.assign(document.createElement("div"), { className: "drop-line" }));
      h.onStart?.();
    }
    ev.preventDefault();
    ghost!.style.transform = `translate(${ev.clientX + 12}px, ${ev.clientY + 10}px)`;
    const r = h.onMove(ev.clientX, ev.clientY);
    if (r)
      Object.assign(line!.style, {
        display: "block",
        left: `${r.left}px`,
        top: `${r.top}px`,
        width: `${r.width}px`,
        height: `${r.height}px`,
      });
    else line!.style.display = "none";
  };

  const finish = (ev: PointerEvent | null) => {
    window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("keydown", key, true);
    if (!active) return;
    ghost?.remove();
    line?.remove();
    document.body.classList.remove("dragging");
    if (ev) h.onDrop(ev.clientX, ev.clientY);
    h.onEnd?.();
    // Le relâchement peut produire un clic (même tâche que le pointerup) : on l'avale,
    // puis on retire l'écouteur au tour suivant pour ne pas manger un vrai clic plus tard.
    window.addEventListener("click", swallow, true);
    setTimeout(() => window.removeEventListener("click", swallow, true), 0);
  };
  const swallow = (c: Event) => {
    c.stopPropagation();
    c.preventDefault();
  };
  const up = (ev: PointerEvent) => finish(ev);
  const key = (ev: KeyboardEvent) => {
    if (ev.key === "Escape") {
      ev.stopPropagation();
      finish(null);
    }
  };

  window.addEventListener("pointermove", move, true);
  window.addEventListener("pointerup", up, true);
  window.addEventListener("keydown", key, true);
}

/** Trait d'insertion avant (ou après) un élément, sur l'axe horizontal ou vertical. */
export function insertionLine(r: DOMRect, after: boolean, horizontal: boolean): DOMRect {
  return horizontal
    ? new DOMRect((after ? r.right : r.left) - 1, r.top, 2, r.height)
    : new DOMRect(r.left, (after ? r.bottom : r.top) - 1, r.width, 2);
}

/**
 * Position d'insertion parmi des éléments alignés : le premier dont le milieu est après le
 * pointeur. Renvoie l'index (0..n) et le trait à afficher.
 */
export function insertionIndex(
  items: Element[],
  x: number,
  y: number,
  horizontal: boolean,
): { index: number; line: DOMRect | null } {
  for (let i = 0; i < items.length; i++) {
    const r = items[i].getBoundingClientRect();
    const mid = horizontal ? r.left + r.width / 2 : r.top + r.height / 2;
    if ((horizontal ? x : y) < mid) return { index: i, line: insertionLine(r, false, horizontal) };
  }
  const last = items[items.length - 1];
  return { index: items.length, line: last ? insertionLine(last.getBoundingClientRect(), true, horizontal) : null };
}

/** Réordonnancement d'onglets dans leur barre : `onReorder(de, vers)` avec un index d'insertion. */
export function startTabDrag(
  e: PointerEvent,
  opts: { label: string; from: number; onReorder: (from: number, to: number) => void },
) {
  const strip = (e.currentTarget as HTMLElement).parentElement!;
  const tabs = () => [...strip.querySelectorAll(":scope > [data-tab]")];
  let target = opts.from;
  startDrag(e, {
    label: opts.label,
    onMove: (x, y) => {
      const r = strip.getBoundingClientRect();
      if (y < r.top - 30 || y > r.bottom + 30) {
        target = opts.from;
        return null;
      }
      const hit = insertionIndex(tabs(), x, y, true);
      target = hit.index;
      return hit.line;
    },
    onDrop: () => {
      if (target !== opts.from && target !== opts.from + 1) opts.onReorder(opts.from, target);
    },
  });
}
