// Écoute des événements du cœur. Le `listen` de Tauri reçoit tout, y compris ce qui est
// adressé à un autre onglet (`emit_project`) : celui-ci n'écoute que ce qui vaut pour toute
// l'application ou pour sa propre vue.
import { listen as listenAll, type EventCallback, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";

const label = (() => {
  try {
    return getCurrentWebview().label;
  } catch {
    return null; // hors de Tauri (tests)
  }
})();

export function listen<T>(event: string, handler: EventCallback<T>): Promise<UnlistenFn> {
  return listenAll<T>(event, handler, label ? { target: { kind: "Webview", label } } : undefined);
}
