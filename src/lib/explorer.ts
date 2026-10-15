/* @refresh reload */
// Arbre des fichiers : dossiers dépliés, création, renommage, corbeille ; liste pour Ctrl+P.
import { createSignal } from "solid-js";
import { ask } from "@tauri-apps/plugin-dialog";
import { api, basename, type DirEntry, dirname } from "./api";
import { startDrag } from "./drag";
import { closeDocument, docState, openPaths } from "./documents";
import { t } from "./i18n";
import { notify, reportError, setState, state, tabId } from "./store";
import { openFile } from "./tabs";
import { movePath } from "./refactor/commands";
import { targetPath } from "./refactor/plan";

/** Ligne courante de l'arbre des fichiers (clic, flèches) : cible de F2, Suppr et Entrée. */
export const [treeCursor, setCursor] = createSignal<string | null>(null);

export function toggleDir(path: string) {
  setState("expanded", path, (v) => !v);
}

const isUnder = (path: string, base: string) => path === base || path.startsWith(base + "/");

export function startCreate(dir: string, isDir: boolean) {
  setState("expanded", dir, true);
  setState("treeEdit", { kind: "create", dir, isDir });
}

export function startRename(path: string) {
  setState("treeEdit", { kind: "rename", path });
}

export function cancelTreeEdit() {
  setState("treeEdit", null);
}

/** Valide la saisie de l'arbre : crée le fichier/dossier ou renomme. */
export async function commitTreeEdit(name: string) {
  const edit = state.treeEdit;
  setState("treeEdit", null);
  name = name.trim();
  if (!edit || !name) return;
  try {
    if (edit.kind === "create") {
      const path = await api.fsCreate(edit.dir, name, edit.isDir);
      if (!edit.isDir) openFile(path);
    } else {
      if (name === basename(edit.path)) return;
      // Les modèles Monaco sont liés au chemin : on refuse plutôt que de perdre des modifications.
      if (openPaths().some((p) => isUnder(p, edit.path) && docState.dirty[p])) {
        notify(t("files.saveBeforeRename"));
        return;
      }
      // `nom` renomme sur place, `dossier/nom` déplace ; les serveurs de langage
      // proposent de mettre à jour les imports (aperçu).
      await movePath(edit.path, targetPath(edit.path, name));
    }
  } catch (e) {
    reportError(e);
  }
}

/** Après un renommage : les onglets sous l'ancien chemin pointent vers le nouveau. */
export function remapTabs(oldBase: string, newBase: string) {
  const remap = (p: string) => (isUnder(p, oldBase) ? newBase + p.slice(oldBase.length) : p);
  for (const p of openPaths()) if (isUnder(p, oldBase)) closeDocument(p);
  const active = state.tabs.find((t) => t.id === state.activeTab);
  const tabs = state.tabs.map((t) => {
    const path = remap(t.path);
    return { ...t, path, id: tabId(t.kind, path, t.conv ?? t.rev) };
  });
  setState({
    tabs,
    activeTab: active ? tabId(active.kind, remap(active.path), active.conv ?? active.rev) : state.activeTab,
    expanded: Object.fromEntries(Object.entries(state.expanded).map(([k, v]) => [remap(k), v])),
  });
}

export async function trashPath(path: string, isDir: boolean) {
  const dirty = openPaths().filter((p) => isUnder(p, path) && docState.dirty[p]);
  const ok = await ask(
    t("files.trash.message", { path }) + (dirty.length ? "\n" + t("files.trash.dirty", { count: dirty.length }) : ""),
    {
      title: isDir ? t("files.trash.titleDir") : t("files.trash.titleFile"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    },
  );
  if (!ok) return;
  try {
    await api.fsTrash(path);
    const remaining = state.tabs.filter((t) => !isUnder(t.path, path));
    for (const p of openPaths()) if (isUnder(p, path)) closeDocument(p);
    setState({
      tabs: remaining,
      activeTab: remaining.some((t) => t.id === state.activeTab) ? state.activeTab : (remaining[0]?.id ?? null),
    });
  } catch (e) {
    reportError(e);
  }
}

let filesCache: { root: string; files: Promise<string[]> } | null = null;

/** Fichiers du projet en chemins relatifs, mis en cache jusqu'au prochain changement sur disque. */
export function projectFiles(): Promise<string[]> {
  const root = state.project?.root;
  if (!root) return Promise.resolve([]);
  if (filesCache?.root !== root) {
    filesCache = { root, files: api.listFiles(root).catch((e) => (reportError(e), [])) };
  }
  return filesCache.files;
}

/** Le contenu du projet a changé sur disque : la liste sera relue à la prochaine demande. */
export function invalidateProjectFiles() {
  filesCache = null;
}

/** Glisser-déposer dans l'arbre : élément déplacé, et dossier où il tomberait (surligné). */
export const [dragSource, setDragSource] = createSignal<string | null>(null);
export const [dropTarget, setDropTarget] = createSignal<string | null>(null);

/** Délai de survol d'un dossier fermé avant de le déplier pendant un glisser-déposer. */
const HOVER_OPEN = 700;

/**
 * Glisser une entrée de l'arbre vers un dossier (ou la racine du projet, dans le vide de
 * l'arbre) pour l'y déplacer. Le dossier visé est surligné ; une cible impossible (son propre
 * dossier, ou l'intérieur d'un dossier déplacé) ne l'est pas et le dépôt ne fait rien.
 */
export function dragEntry(e: PointerEvent, entry: DirEntry) {
  const root = state.project?.root;
  if (!root || state.treeEdit) return;
  let target: string | null = null;
  let hovered: string | null = null;
  let timer: number | undefined;
  startDrag(e, {
    label: entry.name,
    onStart: () => setDragSource(entry.path),
    onMove: (x, y) => {
      const el = document.elementFromPoint(x, y);
      const row = el?.closest<HTMLElement>(".tree-row[data-path]");
      let dir = row
        ? row.dataset.dir
          ? row.dataset.path!
          : dirname(row.dataset.path!)
        : el?.closest(".tree")
          ? root
          : null;
      if (dir && (dir === dirname(entry.path) || isUnder(dir, entry.path))) dir = null;
      target = dir;
      setDropTarget(dir);
      // Dossier fermé survolé un instant : déplié, pour viser plus profond.
      const folder = row?.dataset.dir ? row.dataset.path! : null;
      if (folder !== hovered) {
        clearTimeout(timer);
        hovered = folder;
        if (folder && !state.expanded[folder]) timer = window.setTimeout(() => toggleDir(folder), HOVER_OPEN);
      }
      return null;
    },
    onDrop: () => {
      if (!target) return;
      if (openPaths().some((p) => isUnder(p, entry.path) && docState.dirty[p])) {
        notify(t("files.saveBeforeRename"));
        return;
      }
      void movePath(entry.path, `${target}/${entry.name}`).catch(reportError);
    },
    onEnd: () => {
      clearTimeout(timer);
      setDropTarget(null);
      setDragSource(null);
    },
  });
}

/** Ouvre le gestionnaire de fichiers du système sur un dossier, ou sur le dossier d'un fichier
 *  avec ce fichier sélectionné. */
export const revealInSystem = (path: string) => void api.revealPath(path).catch(reportError);
