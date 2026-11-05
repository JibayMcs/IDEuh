/* @refresh reload */
// Conversations Claude du projet et sessions ouvertes dans le panneau Claude.
import { createEffect, createRoot, on } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { listen } from "./events";
import { api, type Conversation, type Executor } from "./api";
import { claudeStatus, interruptClaude, isClaudeReady, sendToClaude, submitToClaude } from "./claude";
import {
  HANDOFF_COMMAND,
  RESUME_COMMAND,
  clampHandoffTimeout,
  handoffBlocker,
  handoffInterrupts,
  handoffPending,
  handoffStart,
  handoffStep,
  type HandoffEvent,
  type HandoffState,
} from "./handoff";
import { t } from "./i18n";
import { showView } from "./layout";
import { settings } from "./settings";
import { reportError, setState, state } from "./store";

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

// --- Passation : /ideuh:handoff, attente de la fin, puis nouvelle conversation + /ideuh:reprise ---

/** Passations en cours ou récemment terminées, par conversation d'origine. */
export const [handoffs, setHandoffs] = createRoot(() => createStore<Record<string, HandoffState | undefined>>({}));

/** Plugin intégré d'IDEuh chargé au dernier lancement de chaque session (`undefined` : pas lancée). */
export const [pluginLoaded, setPluginLoaded] = createRoot(() => createStore<Record<string, boolean | undefined>>({}));

/** Délai maximal de la passation (minutes), réglé dans Préférences > Claude, dans ses bornes. */
export function handoffTimeoutMin(): number {
  return clampHandoffTimeout(settings.claude.handoffTimeoutMin);
}

/** Attente bornée de la session de reprise avant d'abandonner l'envoi (ms). */
export const RESUME_READY_MS = 30_000;
const RESUME_POLL_MS = 200;

/** Vrai dès que la session est prête ; faux si elle ne l'est pas au bout de `timeoutMs`. */
export function whenClaudeReady(id: string, timeoutMs: number): Promise<boolean> {
  if (isClaudeReady(id)) return Promise.resolve(true);
  return new Promise((resolve) => {
    const deadline = Date.now() + timeoutMs;
    const timer = window.setInterval(() => {
      const ready = isClaudeReady(id);
      if (ready || Date.now() >= deadline) {
        clearInterval(timer);
        resolve(ready);
      }
    }, RESUME_POLL_MS);
  });
}

/**
 * Ouvre la conversation de reprise et lui envoie la commande, une fois son terminal enregistré
 * et la session démarrée (sinon la commande serait tapée dans le vide).
 */
async function startResume() {
  const nid = await newConversation("claude");
  if (!nid) return;
  if (await whenClaudeReady(nid, RESUME_READY_MS)) submitToClaude(nid, RESUME_COMMAND);
  else reportError(t("claude.handoff.resumeNotReady"));
}

const handoffStops = new Map<string, () => void>();

/** Raison (texte) pour laquelle la passation est indisponible sur cette conversation, ou null. */
export function handoffDisabledReason(id: string | null | undefined): string | null {
  if (!id) return t("claude.handoff.blocked.notReady");
  const task = state.tasks.some((x) => x.sessionId === id);
  const conv = state.conversations.find((c) => c.id === id);
  const status = claudeStatus[id];
  const cur = handoffs[id];
  const key = handoffBlocker({
    task,
    engine: task ? "claude" : conv?.engine,
    ready: !!status,
    pluginLoaded: pluginLoaded[id],
    activity: status?.activity,
    inProgress: !!cur && handoffPending(cur),
  });
  return key ? t(`claude.handoff.blocked.${key}`) : null;
}

/** Annule la passation en attente, et interrompt le tour de Claude en cours (Échap). */
export function cancelHandoff(id: string) {
  const s = handoffs[id];
  if (handoffInterrupts(s)) interruptClaude(id);
  if (s) setHandoffs(id, handoffStep(s, { type: "cancel" }, Infinity));
  handoffStops.get(id)?.();
}

/** Lance la passation de la conversation `id` ; la reprise s'ouvre dans une nouvelle conversation. */
export function startHandoff(id: string) {
  if (handoffDisabledReason(id)) return;
  // Délai figé au départ : un changement de réglage pendant l'attente ne le modifie pas.
  const minutes = handoffTimeoutMin();
  const timeoutMs = minutes * 60_000;
  setHandoffs(id, handoffStart(Date.now()));
  submitToClaude(id, HANDOFF_COMMAND);

  let stopped = false;
  const stop = () => {
    stopped = true;
    clearInterval(timer);
    dispose();
    handoffStops.delete(id);
  };
  const finish = (s: HandoffState) => {
    stop();
    if (s.phase === "done") {
      void startResume();
    } else if (s.phase === "timeout") {
      reportError(t("claude.handoff.timeout", { min: minutes }));
    } else if (s.phase === "unrecognized") {
      reportError(t("claude.handoff.unrecognized"));
    } else if (s.phase === "lost") {
      reportError(t("claude.handoff.lost"));
    }
  };
  const feed = (ev: HandoffEvent) => {
    const cur = handoffs[id];
    if (!cur || stopped) return;
    const next = handoffStep(cur, ev, timeoutMs);
    if (next === cur) return;
    setHandoffs(id, next);
    if (!handoffPending(next)) finish(next);
  };
  const timer = window.setInterval(() => feed({ type: "tick", now: Date.now() }), 1000);
  const dispose = createRoot((d) => {
    createEffect(
      on(
        () => claudeStatus[id]?.activity,
        (activity) => feed({ type: "activity", activity }),
        { defer: true },
      ),
    );
    return d;
  });
  handoffStops.set(id, stop);
}
