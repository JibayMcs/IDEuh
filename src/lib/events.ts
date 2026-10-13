// Écoute des événements du cœur. Le `listen` de Tauri reçoit tout, y compris ce qui est
// adressé à un autre onglet (`emit_project`) : celui-ci n'écoute que ce qui vaut pour toute
// l'application ou pour sa propre vue.
import { listen as listenAll, type EventCallback, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { countListener, recordEvent } from "./perf";

const label = (() => {
  try {
    return getCurrentWebview().label;
  } catch {
    return null; // hors de Tauri (tests)
  }
})();

export function listen<T>(event: string, handler: EventCallback<T>): Promise<UnlistenFn> {
  const timed: EventCallback<T> = (e) => {
    const t = performance.now();
    try {
      return handler(e);
    } finally {
      recordEvent(event, performance.now() - t);
    }
  };
  countListener(event, 1);
  return listenAll<T>(event, timed, label ? { target: { kind: "Webview", label } } : undefined).then(
    (unlisten) => () => {
      countListener(event, -1);
      unlisten();
    },
  );
}
