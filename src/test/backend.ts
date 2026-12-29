// Backend simulé pour les tests des stores : chaque commande Tauri répond par son gestionnaire,
// les appels sont enregistrés, et les écouteurs d'événements peuvent être déclenchés à la main.
import { vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";

type Handler = (args: Record<string, unknown>) => unknown;

export interface Backend {
  /** Commandes appelées, dans l'ordre. */
  calls: { cmd: string; args: Record<string, unknown> }[];
  /** Arguments des appels d'une commande. */
  argsOf(cmd: string): Record<string, unknown>[];
}

/** Demandes envoyées d'office par les stores, sans réponse attendue (l'état revient par un
 *  événement) : ouvrir une session demande son état de passation. */
const passive: Record<string, Handler> = { handoff_refresh: () => undefined };

/** Remplace `invoke` : une commande sans gestionnaire échoue, comme sans backend. */
export function mockBackend(handlers: Record<string, Handler>): Backend {
  const calls: Backend["calls"] = [];
  vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
    const a = (args ?? {}) as Record<string, unknown>;
    calls.push({ cmd, args: a });
    const h = handlers[cmd] ?? passive[cmd];
    if (!h) throw new Error(`commande non simulée : ${cmd}`);
    return h(a);
  });
  return { calls, argsOf: (cmd) => calls.filter((c) => c.cmd === cmd).map((c) => c.args) };
}

/** Déclenche un événement du backend auprès des écouteurs enregistrés par les modules. */
export function emit(event: string, payload: unknown) {
  const listeners = (globalThis as { __tauriListeners?: Map<string, ((e: { payload: unknown }) => unknown)[]> })
    .__tauriListeners;
  for (const handler of listeners?.get(event) ?? []) void handler({ payload });
}
