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
}

export interface OpenDialog extends AskOptions {
  message: string;
  resolve: (ok: boolean) => void;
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
    queue.push({ ...opts, message, resolve });
    next();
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
