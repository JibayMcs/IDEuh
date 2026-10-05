/* @refresh reload */
// Actions Git de l'interface (commit, branches, dépôt distant, stash) et brouillon de commit.
// Les opérations passent par la commande git du système (src-tauri/src/git_cli.rs).
import { createEffect, createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { ask } from "@tauri-apps/plugin-dialog";
import { api, basename } from "./api";
import { notify, refreshGit, reportError, state } from "./store";

// ---------------------------------------------------------------------------
// Opération en cours
// ---------------------------------------------------------------------------

/** Libellé de l'opération Git en cours (« Push… »), affiché dans l'interface. */
export const [gitBusy, setGitBusy] = createSignal<string | null>(null);

/** Lance une opération Git : indicateur, rafraîchissement, message de réussite ou d'erreur. */
async function op<T>(label: string, run: (root: string) => Promise<T>, done?: (result: T) => string | undefined) {
  const root = state.project?.root;
  if (!root) return;
  if (gitBusy()) {
    notify(`Opération Git en cours : ${gitBusy()}`);
    return;
  }
  setGitBusy(label);
  try {
    const result = await run(root);
    const message = done?.(result);
    if (message) notify(message, "info");
    return result;
  } catch (e) {
    reportError(e);
  } finally {
    setGitBusy(null);
    await refreshGit();
  }
}

// ---------------------------------------------------------------------------
// Brouillon de commit (par projet)
// ---------------------------------------------------------------------------

interface Draft {
  message: string;
  amend: boolean;
  /** Fichiers décochés ; tout le reste (y compris ce qui apparaît ensuite) est coché. */
  excluded: Record<string, boolean>;
}

export const [draft, setDraft] = createStore<Draft>({ message: "", amend: false, excluded: {} });
const draftKey = (root: string) => `ideuh.commit:${root}`;

createRoot(() => {
  let loadedFor: string | undefined;
  createEffect(() => {
    const root = state.project?.root;
    if (root === loadedFor) return;
    loadedFor = root;
    let saved: Partial<Draft> = {};
    try {
      saved = JSON.parse(localStorage.getItem(draftKey(root ?? "")) ?? "{}");
    } catch {
      /* brouillon illisible : on repart de zéro */
    }
    setDraft({ message: saved.message ?? "", amend: false, excluded: saved.excluded ?? {} });
  });
  createEffect(() => {
    const root = state.project?.root;
    const data = JSON.stringify({ message: draft.message, excluded: { ...draft.excluded } });
    if (root && root === loadedFor) localStorage.setItem(draftKey(root), data);
  });
});

export const isChecked = (path: string) => !draft.excluded[path];
export const setChecked = (path: string, on: boolean) => setDraft("excluded", path, on ? undefined! : true);

/** Fichiers cochés parmi les modifications actuelles (avec l'ancien chemin des renommés). */
export function checkedPaths(): string[] {
  return state.git.changes.filter((c) => isChecked(c.path)).flatMap((c) => (c.oldPath ? [c.path, c.oldPath] : [c.path]));
}

let lastMessage = "";

/** Amend : reprend le message du dernier commit si le champ est vide. */
export async function setAmend(on: boolean) {
  setDraft("amend", on);
  const root = state.project?.root;
  if (!root) return;
  if (on && !draft.message.trim()) {
    try {
      lastMessage = await api.gitLastMessage(root);
      if (draft.amend && !draft.message.trim()) setDraft("message", lastMessage);
    } catch (e) {
      reportError(e);
    }
  } else if (!on && draft.message === lastMessage) {
    setDraft("message", "");
  }
}

export async function commit(push = false) {
  const paths = checkedPaths();
  if (!draft.message.trim()) return notify("Écrivez (ou générez) d'abord un message de commit.");
  if (!paths.length && !draft.amend) return notify("Cochez au moins un fichier à committer.");
  const amend = draft.amend;
  const summary = await op(amend ? "Amend…" : "Commit…", (root) => api.gitCommit(root, draft.message, paths, amend));
  if (summary === undefined) return;
  // Les fichiers décochés le restent ; on oublie ceux qui n'ont plus de modification.
  const remaining = new Set(state.git.changes.map((c) => c.path));
  setDraft({
    message: "",
    amend: false,
    excluded: Object.fromEntries(Object.keys(draft.excluded).filter((p) => remaining.has(p)).map((p) => [p, true])),
  });
  if (push) await pushBranch(false, `Commit ${summary}`);
  else notify(`${amend ? "Commit modifié" : "Commit créé"} : ${summary}`, "info");
}

// ---------------------------------------------------------------------------
// Génération du message par Claude
// ---------------------------------------------------------------------------

export const [generating, setGenerating] = createSignal(false);

export async function generateMessage() {
  const root = state.project?.root;
  if (!root || generating()) return;
  const paths = checkedPaths();
  if (!paths.length && !draft.amend) return notify("Cochez les fichiers dont Claude doit décrire les modifications.");
  setGenerating(true);
  try {
    const { message, truncated } = await api.gitGenerateMessage(root, paths, draft.amend);
    setDraft("message", message);
    if (truncated) notify("Diff volumineux : Claude n'en a vu que le début (et le résumé de tous les fichiers).", "info");
  } catch (e) {
    if (String(e) !== "annulé") reportError(e);
  } finally {
    setGenerating(false);
  }
}

export const cancelGeneration = () => void api.gitGenerateCancel();

// ---------------------------------------------------------------------------
// Fichiers
// ---------------------------------------------------------------------------

/** Annule les modifications (retour à HEAD ; les nouveaux fichiers vont à la corbeille). */
export async function rollback(paths: string[]) {
  if (!paths.length) return;
  const names = paths.map((p) => basename(p));
  const ok = await ask(
    `${names.slice(0, 8).join("\n")}${names.length > 8 ? `\n… et ${names.length - 8} autre(s)` : ""}\n\n` +
      "Les fichiers suivis reviennent à leur version du dernier commit ; les nouveaux fichiers vont à la corbeille.",
    { title: "Annuler les modifications ?", kind: "warning", okLabel: "Annuler les modifications", cancelLabel: "Garder" },
  );
  if (!ok) return;
  await op("Annulation…", (root) => api.gitRollback(root, paths));
}

// ---------------------------------------------------------------------------
// Dépôt distant
// ---------------------------------------------------------------------------

const lastLine = (s: string) => s.trim().split("\n").filter(Boolean).pop() ?? "";

export async function pushBranch(force = false, prefix?: string) {
  if (force) {
    const ok = await ask(
      "La branche distante sera remplacée par la vôtre (--force-with-lease : refusé si quelqu'un d'autre a poussé entre-temps).",
      { title: "Forcer le push ?", kind: "warning", okLabel: "Forcer", cancelLabel: "Annuler" },
    );
    if (!ok) return;
  }
  await op("Push…", (root) => api.gitPush(root, force), (out) => [prefix, `Push : ${lastLine(out) || "à jour"}`].filter(Boolean).join("\n"));
}

export const pull = () => op("Pull…", (root) => api.gitPull(root), (out) => `Pull : ${lastLine(out) || "à jour"}`);
export const fetchAll = () => op("Fetch…", (root) => api.gitFetch(root), () => "Fetch terminé");

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

export const checkout = (name: string, remote = false) =>
  op(`Bascule sur ${name}…`, (root) => api.gitCheckout(root, name, remote), () => `Branche ${remote ? name.split("/").slice(1).join("/") : name}`);

export const createBranch = (name: string, start: string | null, checkoutAfter = true) =>
  op("Création de la branche…", (root) => api.gitBranchCreate(root, name, start, checkoutAfter), () => `Branche ${name} créée`);

export const renameBranch = (old: string, name: string) =>
  op("Renommage…", (root) => api.gitBranchRename(root, old, name), () => `Branche renommée en ${name}`);

export async function deleteBranch(name: string) {
  const ok = await ask(`Supprimer la branche locale « ${name} » ?`, {
    title: "Supprimer la branche",
    kind: "warning",
    okLabel: "Supprimer",
    cancelLabel: "Annuler",
  });
  if (!ok) return;
  const root = state.project?.root;
  if (!root) return;
  try {
    await api.gitBranchDelete(root, name, false);
    notify(`Branche ${name} supprimée`, "info");
  } catch (e) {
    // Git refuse une branche non fusionnée : on propose de forcer, en le disant clairement.
    const force = await ask(`${e}\n\nSes commits non fusionnés ne seront plus accessibles par cette branche.`, {
      title: "Branche non fusionnée",
      kind: "warning",
      okLabel: "Supprimer quand même",
      cancelLabel: "Annuler",
    });
    if (force) await op("Suppression…", (r) => api.gitBranchDelete(r, name, true), () => `Branche ${name} supprimée`);
  }
  await refreshGit();
}

export async function merge(name: string) {
  const into = state.git.branch;
  const ok = await ask(`Fusionner « ${name} » dans « ${into} » ?`, {
    title: "Fusionner",
    okLabel: "Fusionner",
    cancelLabel: "Annuler",
  });
  if (!ok) return;
  await op(`Fusion de ${name}…`, (root) => api.gitMerge(root, name), (out) => `Fusion : ${lastLine(out) || "terminée"}`);
  if (state.git.operation === "merge") notify("Conflits à résoudre : fichiers marqués C dans Changes, puis Commit.");
}

export async function revertCommit(id: string, summary: string) {
  const ok = await ask(`Créer un commit qui annule « ${summary} » ?`, {
    title: "Annuler ce commit (revert)",
    okLabel: "Créer le commit d'annulation",
    cancelLabel: "Annuler",
  });
  if (!ok) return;
  await op("Revert…", (root) => api.gitRevert(root, id), (s) => `Commit d'annulation : ${s}`);
  if (state.git.operation === "revert") notify("Conflits à résoudre : fichiers marqués C dans Changes, puis Commit.");
}

const OPERATION_LABEL: Record<string, string> = {
  merge: "la fusion",
  rebase: "le rebase",
  "cherry-pick": "le cherry-pick",
  revert: "le revert",
};

export async function abortOperation() {
  const operation = state.git.operation;
  if (!operation || !OPERATION_LABEL[operation]) return;
  const ok = await ask(`Abandonner ${OPERATION_LABEL[operation]} en cours ? Le dépôt revient à l'état d'avant.`, {
    title: "Abandonner",
    kind: "warning",
    okLabel: "Abandonner",
    cancelLabel: "Continuer",
  });
  if (ok) await op("Abandon…", (root) => api.gitAbort(root, operation), () => "Opération abandonnée");
}

export const operationLabel = (op: string) => OPERATION_LABEL[op] ?? op;

// ---------------------------------------------------------------------------
// Stash
// ---------------------------------------------------------------------------

export const stashPush = (message: string, includeUntracked: boolean) =>
  op("Mise de côté…", (root) => api.gitStashPush(root, message, includeUntracked), () => "Modifications mises de côté");

export async function stashAction(index: number, action: "apply" | "pop" | "drop") {
  if (action === "drop") {
    const ok = await ask("Le stash sera supprimé définitivement.", {
      title: "Supprimer le stash ?",
      kind: "warning",
      okLabel: "Supprimer",
      cancelLabel: "Annuler",
    });
    if (!ok) return;
  }
  const label = { apply: "Application…", pop: "Application…", drop: "Suppression…" }[action];
  const done = { apply: "Stash appliqué", pop: "Stash appliqué et retiré", drop: "Stash supprimé" }[action];
  await op(label, (root) => api.gitStashAction(root, index, action), () => done);
}
