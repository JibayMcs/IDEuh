/* @refresh reload */
// Conversations Claude du projet et sessions ouvertes dans le panneau Claude.
import { createEffect, createRoot, on } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { listen } from "./events";
import { api, type Conversation, type Executor, type HandoffFailure, type HandoffStatus } from "./api";
import { sendToClaude } from "./claude";
import { t } from "./i18n";
import { showView } from "./layout";
import { reportError, setState, state } from "./store";
import { isMainWindow } from "./windowRole";

export async function refreshConversations() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const list = await api.conversationsList(root);
    if (state.project?.root === root) setState("conversations", reconcile(list, { key: "id" }));
  } catch (e) {
    reportError(e);
  }
}

/**
 * Sessions réveillées (leur terminal tourne). Celles restaurées à la réouverture d'un projet
 * restent en sommeil : un aperçu de leurs derniers messages, et le vrai terminal (et
 * `claude --resume`, qui redessine toute la conversation) seulement à la demande.
 */
export const [awake, setAwake] = createRoot(() => createStore<Record<string, true | undefined>>({}));
export const wakeClaude = (id: string) => setAwake(id, true);

export function openClaude(id: string) {
  wakeClaude(id);
  if (!state.claudeTabs.includes(id)) setState("claudeTabs", (t) => [...t, id]);
  setState("activeClaude", id);
  showView("claude");
}

export function closeClaude(id: string) {
  const idx = state.claudeTabs.indexOf(id);
  const remaining = state.claudeTabs.filter((t) => t !== id);
  setState("claudeTabs", remaining);
  if (state.activeClaude === id) setState("activeClaude", remaining[Math.min(idx, remaining.length - 1)] ?? null);
}

/** Nouvelle conversation ; `engine` : Claude ou Codex (sinon celui des préférences). */
export async function newConversation(engine?: Executor): Promise<string | undefined> {
  const root = state.project?.root;
  if (!root) return;
  try {
    const id = await api.conversationCreate(root, undefined, engine);
    await refreshConversations();
    openClaude(id);
    return id;
  } catch (e) {
    reportError(e);
  }
}

/**
 * Mentionne un fichier (et éventuellement des lignes) dans la session Claude active,
 * au format `@chemin#L10-20`. Sans session ouverte, on en crée une.
 */
export async function mentionInClaude(path: string, lines?: { start: number; end: number }) {
  const root = state.project?.root;
  if (!root) return;
  const rel = path.startsWith(root + "/") ? path.slice(root.length + 1) : path;
  const range = lines ? (lines.start === lines.end ? `#L${lines.start}` : `#L${lines.start}-${lines.end}`) : "";
  const text = `@${rel}${range} `;
  let id = state.activeClaude && state.claudeTabs.includes(state.activeClaude) ? state.activeClaude : undefined;
  if (!id) id = await newConversation();
  if (!id) return;
  openClaude(id);
  sendToClaude(id, text);
}

export async function renameConversation(id: string, title: string) {
  const root = state.project?.root;
  if (!root) return;
  try {
    await api.conversationRename(root, id, title);
    await refreshConversations();
  } catch (e) {
    reportError(e);
  }
}

export async function hideConversation(id: string) {
  const root = state.project?.root;
  if (!root) return;
  try {
    closeClaude(id);
    await api.conversationHide(root, id);
    await refreshConversations();
  } catch (e) {
    reportError(e);
  }
}

/** Conversations affichées : on masque celles jamais utilisées, sauf si leur terminal est ouvert. */
export function visibleConversations(): Conversation[] {
  return state.conversations.filter((c) => !c.empty || state.claudeTabs.includes(c.id));
}

/** Session Claude de ce projet (onglet ouvert, conversation connue ou tâche) : les autres
 *  onglets de projets reçoivent aussi ses événements et les ignorent. */
export const ownsSession = (id: string) =>
  state.claudeTabs.includes(id) ||
  state.conversations.some((c) => c.id === id) ||
  state.tasks.some((x) => x.sessionId === id);

/** Session d'une tâche parallèle (onglet marqué d'une icône de branche). */
export const isTaskSession = (id: string) => state.tasks.some((x) => x.sessionId === id);

export function conversationTitle(id: string): string {
  const task = state.tasks.find((x) => x.sessionId === id);
  if (task) return task.title;
  return state.conversations.find((c) => c.id === id)?.title ?? t("app.newConversation");
}

let convTimer: number | undefined;
listen("conversations:changed", () => {
  clearTimeout(convTimer);
  convTimer = window.setTimeout(refreshConversations, 200);
});

// --- Passation : menée par le cœur (crates/ideuh-core/src/handoff/), affichée ici ---

/** État de passation de chaque session, tel que le cœur l'annonce. */
export const [handoffs, setHandoffs] = createRoot(() => createStore<Record<string, HandoffStatus | undefined>>({}));

/** Raison (texte) pour laquelle la passation est indisponible sur cette conversation, ou null. */
export function handoffDisabledReason(id: string | null | undefined): string | null {
  const status = id ? handoffs[id] : undefined;
  const key = status ? status.blocker : "notReady";
  return key ? t(`claude.handoff.blocked.${key}`) : null;
}

export function startHandoff(id: string) {
  api.handoffStart(id).catch(reportError);
}

/** Annule la passation en attente, et interrompt le tour de Claude en cours. */
export function cancelHandoff(id: string) {
  api.handoffCancel(id).catch(reportError);
}

// La session affichée n'a pas forcément été lancée : son état se demande au cœur, à nouveau
// quand la liste des conversations ou des tâches la précise.
createRoot(() =>
  createEffect(
    on(
      () => {
        const id = state.activeClaude;
        const engine = state.conversations.find((c) => c.id === id)?.engine;
        return [state.project?.root, id, engine, !!id && isTaskSession(id)] as const;
      },
      ([root, id]) => {
        if (root && id) api.handoffRefresh(root, id)?.catch(reportError);
      },
    ),
  ),
);

listen<HandoffStatus>("handoff:changed", ({ payload }) => setHandoffs(payload.sessionId, payload));

// Fenêtre détachée d'un nœud : la fenêtre principale s'en charge.
listen<{ sessionId: string }>("handoff:resume", async ({ payload }) => {
  if (!isMainWindow) return;
  await refreshConversations();
  openClaude(payload.sessionId);
});

listen<HandoffFailure>("handoff:failed", ({ payload }) => {
  if (!isMainWindow) return;
  if (payload.reason === "error") reportError(payload.message);
  else reportError(t(`claude.handoff.${payload.reason}`, { min: payload.minutes }));
});
