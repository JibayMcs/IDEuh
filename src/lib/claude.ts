/* @refresh reload */
// État des sessions Claude ouvertes dans IDEuh, alimenté par les hooks (crates/ideuh-core/src/hooks.rs),
// et canal pour leur envoyer du texte (mentions de fichiers).
import { createStore } from "solid-js/store";
import { listen } from "./events";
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

/** Session prête : son terminal est enregistré et ses hooks sont arrivés (SessionStart). */
export const isClaudeReady = (id: string) => terminals.has(id) && claudeStatus[id] !== undefined;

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

/** Interrompt le tour en cours de la session, comme Échap dans son terminal. */
export function interruptClaude(id: string) {
  terminals.get(id)?.write("\u001b");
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

/**
 * Rappel envoyé par Claude Code une minute après la fin d'un tour (« Claude is waiting for
 * your input ») : la session est au repos, ce n'est pas une demande de permission. Pris pour
 * une attente, il laissait la pastille clignoter jusqu'au prompt suivant, parfois des heures.
 */
export const isIdleReminder = (p: { notificationType?: string; message?: string }) =>
  p.notificationType === "idle_prompt" || /waiting for your input/i.test(p.message ?? "");

listen<{ sessionId: string; event: string; message?: string; notificationType?: string }>(
  "claude:hook",
  ({ payload }) => {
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

    // Pas de demande d'attention ici : les agents des graphes passent aussi par ces hooks et
    // finissent des tours en continu, l'icône s'agitait sans rien à voir. La fenêtre n'est
    // signalée qu'avec une vraie notification de bureau (crates/ideuh-core/src/alerts.rs).
  },
);
