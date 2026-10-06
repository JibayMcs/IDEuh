// Les modules de l'interface parlent au backend Tauri dès leur chargement (écouteurs
// d'événements, lecture des réglages) : on remplace ces API par des versions inertes.
import { vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.reject(new Error("pas de backend dans les tests"))),
  Channel: class {
    onmessage: unknown = null;
  },
}));
// Écouteurs enregistrés par les modules à leur chargement, pour simuler les événements
// du backend (voir test/backend.ts) ; conservés malgré `vi.clearAllMocks()`.
const listeners = vi.hoisted(() => {
  const map = new Map<string, ((e: { payload: unknown }) => unknown)[]>();
  (globalThis as { __tauriListeners?: typeof map }).__tauriListeners = map;
  return map;
});
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (e: { payload: unknown }) => unknown) => {
    listeners.set(event, [...(listeners.get(event) ?? []), handler]);
    return Promise.resolve(() => {});
  }),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ isFocused: async () => true, requestUserAttention: async () => {} }),
  UserAttentionType: { Informational: 2 },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true), open: vi.fn(async () => null) }));
