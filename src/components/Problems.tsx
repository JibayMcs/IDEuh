import { createMemo, createSignal, For, Show } from "solid-js";
import { basename, dirname } from "../lib/api";
import { fromRange, type LspDiagnostic } from "../lib/lsp/convert";
import { lsp } from "../lib/lsp/manager";
import { t } from "../lib/i18n";
import { settings } from "../lib/settings";
import { state } from "../lib/store";
import { openAt } from "../lib/tabs";
import FileIcon from "./FileIcon";
import { ChevronDown, ChevronRight } from "./Icon";

type Severity = 1 | 2 | 3 | 4;
const SEVERITY_ICON: Record<Severity, string> = {
  1: "codicon-error",
  2: "codicon-warning",
  3: "codicon-info",
  4: "codicon-lightbulb",
};

// Filtres partagés par la barre (boutons) et le corps (liste) du panneau.
const [showErrors, setShowErrors] = createSignal(true);
const [showWarnings, setShowWarnings] = createSignal(true);
const [showInfos, setShowInfos] = createSignal(false);

const severityOf = (d: LspDiagnostic): Severity => (d.severity ?? 1) as Severity;
const shown = (d: LspDiagnostic) => {
  const s = severityOf(d);
  return s === 1 ? showErrors() : s === 2 ? showWarnings() : showInfos();
};

interface FileProblems {
  path: string;
  items: LspDiagnostic[];
  errors: number;
}

/** Tous les diagnostics publiés par les serveurs actifs, regroupés par fichier. */
const allProblems = () => {
  const byPath = new Map<string, LspDiagnostic[]>();
  for (const files of Object.values(lsp.problems)) {
    for (const [path, list] of Object.entries(files ?? {})) byPath.set(path, [...(byPath.get(path) ?? []), ...list]);
  }
  return byPath;
};

export function problemCounts() {
  let errors = 0;
  let warnings = 0;
  for (const list of allProblems().values()) {
    for (const d of list) {
      if (severityOf(d) === 1) errors++;
      else if (severityOf(d) === 2) warnings++;
    }
  }
  return { errors, warnings };
}

/** Pastille de la barre : erreurs + avertissements. */
export function problemsBadge(): number | undefined {
  const { errors, warnings } = problemCounts();
  return errors + warnings || undefined;
}

export function ProblemsActions() {
  const counts = createMemo(problemCounts);
  return (
    <span class="bar-actions problems-filters">
      <button
        class="filter-btn"
        classList={{ on: showErrors() }}
        onClick={() => setShowErrors(!showErrors())}
        title={t("problems.filters.errors")}
      >
        <span class="codicon codicon-error" /> {counts().errors}
      </button>
      <button
        class="filter-btn"
        classList={{ on: showWarnings() }}
        onClick={() => setShowWarnings(!showWarnings())}
        title={t("problems.filters.warnings")}
      >
        <span class="codicon codicon-warning" /> {counts().warnings}
      </button>
      <button
        class="filter-btn"
        classList={{ on: showInfos() }}
        onClick={() => setShowInfos(!showInfos())}
        title={t("problems.filters.infos")}
      >
        <span class="codicon codicon-info" />
      </button>
    </span>
  );
}

export function ProblemsBody() {
  const root = () => state.project!.root;
  const files = createMemo<FileProblems[]>(() =>
    [...allProblems().entries()]
      .map(([path, list]) => ({
        path,
        items: list
          .filter(shown)
          .sort((a, b) => severityOf(a) - severityOf(b) || a.range.start.line - b.range.start.line),
        errors: list.filter((d) => severityOf(d) === 1).length,
      }))
      .filter((f) => f.items.length)
      // Fichiers avec erreurs d'abord, puis par chemin.
      .sort((a, b) => Number(b.errors > 0) - Number(a.errors > 0) || a.path.localeCompare(b.path)),
  );
  const [folded, setFolded] = createSignal<Record<string, boolean>>({});
  const rel = (p: string) => (p.startsWith(root() + "/") ? p.slice(root().length + 1) : p);

  /** Liste vide : expliquer pourquoi (analyse en veille, désactivée, ou vraiment rien). */
  const emptyText = () => {
    if (settings.analysis.mode === "off") return t("problems.empty.off");
    if (!Object.values(lsp.status).some((s) => s?.state === "ready" || s?.state === "starting")) {
      return t("problems.empty.noServer");
    }
    return t("problems.empty.none");
  };

  return (
    <div class="problems">
      <For each={files()} fallback={<div class="empty-hint">{emptyText()}</div>}>
        {(f) => (
          <>
            <div
              class="tree-row problems-file"
              onClick={() => setFolded({ ...folded(), [f.path]: !folded()[f.path] })}
              title={f.path}
            >
              <span class="tree-chevron">
                {folded()[f.path] ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
              </span>
              <FileIcon path={f.path} />
              <span class="tree-name">{basename(f.path)}</span>
              <span class="tree-dim">{rel(f.path).includes("/") ? dirname(rel(f.path)) : ""}</span>
              <span class="badge">{f.items.length}</span>
            </div>
            <Show when={!folded()[f.path]}>
              <For each={f.items}>
                {(d) => (
                  <div
                    class="tree-row problems-item"
                    onClick={() => openAt(f.path, fromRange(d.range))}
                    title={d.message}
                  >
                    <span class={`codicon ${SEVERITY_ICON[severityOf(d)]} sev-${severityOf(d)}`} />
                    <span class="problems-message">{d.message.split("\n")[0]}</span>
                    <span class="tree-dim">
                      {d.source
                        ? `${d.source}${d.code != null ? `(${typeof d.code === "object" ? d.code.value : d.code})` : ""} `
                        : ""}
                      [{d.range.start.line + 1}, {d.range.start.character + 1}]
                    </span>
                  </div>
                )}
              </For>
            </Show>
          </>
        )}
      </For>
    </div>
  );
}
