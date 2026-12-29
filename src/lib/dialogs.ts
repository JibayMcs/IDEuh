// Boîtes de dialogue d'IDEuh, dans son style (à la place de celles du système) : même appel que
// `ask` du plugin de dialogue de Tauri, rendues par DialogHost. Une seule à la fois ; les
// suivantes attendent leur tour.
import { createRoot, createSignal } from "solid-js";

export type DialogKind = "info" | "warning" | "error";

export interface AskOptions {
  title?: string;
  /** `warning` et `error` : action risquée, bouton de confirmation rouge. */
  kind?: DialogKind;
  okLabel?: string;
  cancelLabel?: string;
  /**
   * Faux : un clic en dehors ou Échap ne répond rien (la boîte reste ouverte, elle secoue) ;
   * il faut choisir un bouton. Vrai par défaut.
   */
  dismissible?: boolean;
  /** Retire la question, affichée ou en attente, avec un refus pour réponse. */
  signal?: AbortSignal;
}

export interface OpenDialog extends AskOptions {
  message: string;
  resolve: (ok: boolean) => void;
}

/** Geste de l'utilisateur sur une boîte : clic sur le fond, Échap, Entrée. */
export type DialogGesture = "backdrop" | "escape" | "enter";

/**
 * Réponse que vaut un geste, ou `undefined` si le geste ne répond rien (la boîte reste ouverte).
 * `focused` : bouton qui a le focus (`other` si aucun des deux boutons).
 */
export function dialogAnswer(
  gesture: DialogGesture,
  { dismissible = true, focused }: { dismissible?: boolean; focused: "ok" | "cancel" | "other" },
): boolean | undefined {
  if (dismissible) return gesture === "enter" ? true : false;
  if (gesture !== "enter") return undefined;
  // Entrée n'agit que sur le bouton qui a le focus, comme un bouton natif.
  if (focused === "ok") return true;
  if (focused === "cancel") return false;
  return undefined;
}

const queue: OpenDialog[] = [];
export const [dialog, setDialog] = createRoot(() => createSignal<OpenDialog | null>(null));

function next() {
  if (!dialog()) setDialog(queue.shift() ?? null);
}

/** Question à l'utilisateur : vrai s'il confirme (bouton ou Entrée), faux sinon (Échap). */
export function ask(message: string, options: AskOptions | string = {}): Promise<boolean> {
  const opts = typeof options === "string" ? { title: options } : options;
  return new Promise((resolve) => {
    const d: OpenDialog = { ...opts, message, resolve };
    queue.push(d);
    next();
    opts.signal?.addEventListener("abort", () => {
      if (dialog() === d) return answer(false);
      const waiting = queue.indexOf(d);
      if (waiting < 0) return;
      queue.splice(waiting, 1);
      resolve(false);
    });
  });
}

/** Réponse à la boîte affichée, puis la suivante. */
export function answer(ok: boolean) {
  const d = dialog();
  if (!d) return;
  setDialog(null);
  d.resolve(ok);
  next();
}
