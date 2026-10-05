// Les modules de l'interface parlent au backend Tauri dès leur chargement (écouteurs
// d'événements, lecture des réglages) : on remplace ces API par des versions inertes.
import { vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.reject(new Error("pas de backend dans les tests"))),
  Channel: class {
    onmessage: unknown = null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ isFocused: async () => true, requestUserAttention: async () => {} }),
  UserAttentionType: { Informational: 2 },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true), open: vi.fn(async () => null) }));
