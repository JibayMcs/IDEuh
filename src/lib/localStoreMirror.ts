// Miroir du localStorage dans `local-storage.json` (dossier de données de l'application), que
// la version native pourra lire : elle n'a pas accès au stockage de la webview. L'interface
// continue de lire et d'écrire le localStorage, qui reste la source. Les clés sont inventoriées
// dans crates/ideuh-core/tests/contracts/README.md, section « Données de l'interface ».
import { invoke } from "@tauri-apps/api/core";

const PREFIX = "ideuh.";
/** Regroupement des écritures : au plus une copie par intervalle. */
const DELAY = 500;
/** Attente maximale avant la fermeture de la fenêtre. */
const CLOSE_TIMEOUT = 500;

let dirty = false;
let timer: number | undefined;
let pending: Promise<void> | undefined;

/** Toutes les clés d'IDEuh, valeurs telles quelles. */
function snapshot(): Record<string, string> {
  const entries: Record<string, string> = {};
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (!key?.startsWith(PREFIX)) continue;
    const value = localStorage.getItem(key);
    if (value !== null) entries[key] = value;
  }
  return entries;
}

function send() {
  dirty = false;
  try {
    const sent: Promise<void> = invoke<void>("local_store_save", { entries: snapshot() })
      .catch((e) => console.warn("[ideuh] copie du localStorage", e))
      .finally(() => {
        if (pending === sent) pending = undefined;
      });
    pending = sent;
  } catch (e) {
    console.warn("[ideuh] copie du localStorage", e);
  }
}

function schedule() {
  dirty = true;
  timer ??= window.setTimeout(() => {
    timer = undefined;
    // Une copie à la fois : deux envois simultanés pourraient s'écrire dans le désordre.
    if (pending) void pending.then(schedule);
    else if (dirty) send();
  }, DELAY);
}

/**
 * Envoie ce qui n'est pas encore copié, une fois l'envoi en cours terminé : jamais deux envois en
 * parallèle, sinon l'ancien snapshot pourrait être écrit après le nouveau.
 */
function sendWhenIdle(): Promise<void> {
  if (pending) return pending.then(sendWhenIdle);
  if (dirty) send();
  return pending ?? Promise.resolve();
}

/** Envoie sans attendre ce qui n'est pas encore copié (fermeture de la fenêtre). */
export function flushLocalStore(): Promise<void> {
  return Promise.race([sendWhenIdle(), new Promise<void>((done) => window.setTimeout(done, CLOSE_TIMEOUT))]);
}

/** Observe les écritures du localStorage et copie l'état de départ. */
export function installLocalStoreMirror() {
  // Sur le prototype : affecter `localStorage.setItem` créerait une clé « setItem ».
  const proto = Storage.prototype;
  const { setItem, removeItem, clear } = proto;
  proto.setItem = function (this: Storage, key: string, value: string) {
    setItem.call(this, key, value);
    if (this === localStorage && String(key).startsWith(PREFIX)) schedule();
  };
  proto.removeItem = function (this: Storage, key: string) {
    removeItem.call(this, key);
    if (this === localStorage && String(key).startsWith(PREFIX)) schedule();
  };
  proto.clear = function (this: Storage) {
    clear.call(this);
    if (this === localStorage) schedule();
  };
  window.addEventListener("pagehide", () => void flushLocalStore());
  window.addEventListener("beforeunload", () => void flushLocalStore());
  schedule();
}
