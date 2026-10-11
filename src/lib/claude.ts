/* @refresh reload */
// État des sessions Claude ouvertes dans IDEuh, alimenté par les hooks (src-tauri/src/hooks.rs),
// et canal pour leur envoyer du texte (mentions de fichiers).
import { createStore } from "solid-js/store";
import { listen } from "./events";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
import { isMainWindow } from "./windowRole";
import { ownsSession } from "./conversations";

export type ClaudeActivity = "idle" | "working" | "waiting";

export interface ClaudeStatus {
  activity: ClaudeActivity;
  /** Dernier message de notification (« Claude needs your permission to use Bash »…). */
  message?: string;
}

export const [claudeStatus, setClaudeStatus] = createStore<Record<string, ClaudeStatus>>({});

/** Accès aux terminaux Claude vivants, par conversation. */
interface ClaudeTerminal {
  write: (text: string) => void;
  focus: () => void;
}
const terminals = new Map<string, ClaudeTerminal>();
/** Texte à envoyer dès que la session sera prête (conversation tout juste créée). */
const pending = new Map<string, string>();
/** Messages à soumettre (Entrée) dès que la session sera prête. */
const pendingSubmit = new Map<string, string[]>();

export function registerClaudeTerminal(id: string, terminal: ClaudeTerminal | null) {
  if (terminal) {
    terminals.set(id, terminal);
    // Repli si les hooks n'arrivent jamais (socket indisponible) : on envoie quand même.
    setTimeout(() => {
      if (claudeStatus[id] === undefined && pending.has(id) && terminals.get(id) === terminal) {
        const text = pending.get(id)!;
        pending.delete(id);
        terminal.write(text);
        terminal.focus();
      }
    }, 6000);
  } else {
    terminals.delete(id);
    setClaudeStatus(id, undefined!);
  }
}

/** Écrit dans la session (sans valider) et lui donne le focus ; mis en attente si elle démarre encore. */
export function sendToClaude(id: string, text: string) {
  const t = terminals.get(id);
  const ready = claudeStatus[id] !== undefined;
  if (t && ready) {
    t.write(text);
    t.focus();
  } else {
    pending.set(id, (pending.get(id) ?? "") + text);
  }
}

/**
 * Envoie un message à la session et le valide, sans lui donner le focus (réparation
 * automatique d'une tâche). Le texte doit tenir sur une ligne : un saut de ligne validerait
 * avant la fin. Entrée part un peu après le texte, sinon Claude la prendrait pour une
 * partie d'un collage.
 */
export function submitToClaude(id: string, text: string) {
  const term = terminals.get(id);
  if (!term || claudeStatus[id] === undefined) {
    pendingSubmit.set(id, [...(pendingSubmit.get(id) ?? []), text]);
    return;
  }
  term.write(text.replace(/\s*\n\s*/g, " "));
  setTimeout(() => terminals.get(id)?.write("\r"), 250);
}

const activityFor: Record<string, ClaudeActivity | undefined> = {
  SessionStart: "idle",
  UserPromptSubmit: "working",
  PreToolUse: "working",
  Notification: "waiting",
  Stop: "idle",
};

const appWindow = getCurrentWindow();

/**
 * Rappel envoyé par Claude Code une minute après la fin d'un tour (« Claude is waiting for
 * your input ») : la session est au repos, ce n'est pas une demande de permission. Pris pour
 * une attente, il laissait la pastille clignoter jusqu'au prompt suivant, parfois des heures.
 */
export const isIdleReminder = (p: { notificationType?: string; message?: string }) =>
  p.notificationType === "idle_prompt" || /waiting for your input/i.test(p.message ?? "");

listen<{ sessionId: string; event: string; message?: string; notificationType?: string }>(
  "claude:hook",
  async ({ payload }) => {
    if (!isMainWindow || !ownsSession(payload.sessionId)) return;
    const { sessionId: id, event, message } = payload;
    if (event === "Notification" && isIdleReminder(payload)) {
      if (claudeStatus[id]) setClaudeStatus(id, { activity: "idle", message: undefined });
      return;
    }
    if (event === "SessionEnd") {
      setClaudeStatus(id, undefined!);
      return;
    }
    const activity = activityFor[event];
    if (!activity) return;
    const previous = claudeStatus[id]?.activity;
    setClaudeStatus(id, { activity, message: activity === "waiting" ? message : undefined });

    if (event === "SessionStart" && pending.has(id)) {
      const text = pending.get(id)!;
      pending.delete(id);
      // Laisse l'interface de Claude finir de s'afficher avant de taper.
      setTimeout(() => sendToClaude(id, text), 400);
    }
    if (event === "SessionStart" && pendingSubmit.has(id)) {
      const messages = pendingSubmit.get(id)!;
      pendingSubmit.delete(id);
      setTimeout(() => messages.forEach((m) => submitToClaude(id, m)), 400);
    }

    // Claude a besoin de nous (ou a fini) alors que la fenêtre est en arrière-plan : on la signale.
    const needsUser = activity === "waiting" || (activity === "idle" && previous === "working");
    if (needsUser && !(await appWindow.isFocused())) {
      void appWindow.requestUserAttention(UserAttentionType.Informational);
    }
  },
);
