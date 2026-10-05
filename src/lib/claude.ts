/* @refresh reload */
// État des sessions Claude ouvertes dans IDEuh, alimenté par les hooks (src-tauri/src/hooks.rs),
// et canal pour leur envoyer du texte (mentions de fichiers).
import { createStore } from "solid-js/store";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";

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

const activityFor: Record<string, ClaudeActivity | undefined> = {
  SessionStart: "idle",
  UserPromptSubmit: "working",
  PreToolUse: "working",
  Notification: "waiting",
  Stop: "idle",
};

const appWindow = getCurrentWindow();

listen<{ sessionId: string; event: string; message?: string }>("claude:hook", async ({ payload }) => {
  const { sessionId: id, event, message } = payload;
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

  // Claude a besoin de nous (ou a fini) alors que la fenêtre est en arrière-plan : on la signale.
  const needsUser = activity === "waiting" || (activity === "idle" && previous === "working");
  if (needsUser && !(await appWindow.isFocused())) {
    void appWindow.requestUserAttention(UserAttentionType.Informational);
  }
});
