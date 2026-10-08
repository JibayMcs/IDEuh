import { createSignal, For, onCleanup, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { basename, dirname } from "../lib/api";
import { t } from "../lib/i18n";
import { showView } from "../lib/layout";
import { ask } from "@tauri-apps/plugin-dialog";
import { docState } from "../lib/documents";
import { notify, reportError, state } from "../lib/store";
import { openAt, selectedText } from "../lib/tabs";
import FileIcon from "./FileIcon";
import { ChevronDown, ChevronRight, Close, CollapseAll, Refresh, Replace, ReplaceAll, Undo } from "./Icon";

interface SearchMatch {
  line: number;
  column: number;
  endColumn: number;
  preview: string;
  previewStart: number;
  previewEnd: number;
  /** Remplacement de l'occurrence (aperçu), quand le remplacement est ouvert. */
  replacement?: string;
}
interface FileMatches {
  path: string;
  relPath: string;
  matches: SearchMatch[];
}
interface SearchResult {
  files: FileMatches[];
  total: number;
  truncated: boolean;
  cancelled: boolean;
}

const [query, setQuery] = createStore({
  query: "",
  regex: false,
  caseSensitive: false,
  wholeWord: false,
  include: "",
  exclude: "",
  replace: "",
});
const [replaceOpen, setReplaceOpen] = createSignal(false);
/** Occurrences écartées du remplacement : `chemin:ligne:colonne`. */
const [excluded, setExcluded] = createSignal<Set<string>>(new Set());
const matchKey = (path: string, m: SearchMatch) => `${path}:${m.line}:${m.column}`;
const [result, setResult] = createSignal<SearchResult | null>(null);
const [error, setError] = createSignal<string | null>(null);
const [searching, setSearching] = createSignal(false);
const [showFilters, setShowFilters] = createSignal(false);
const [folded, setFolded] = createSignal<Record<string, boolean>>({});

let input: HTMLInputElement | undefined;
let timer: number | undefined;

/** Ctrl+Maj+F : affiche le panneau, reprend la sélection de l'éditeur, place le curseur. */
export function focusSearch() {
  showView("search");
  const selection = selectedText();
  if (selection && !selection.includes("\n")) {
    setQuery("query", selection);
    run();
  }
  requestAnimationFrame(() => {
    input?.focus();
    input?.select();
  });
}

function run(delay = 0) {
  clearTimeout(timer);
  timer = window.setTimeout(async () => {
    const root = state.project?.root;
    if (!root) return;
    if (!query.query) {
      setResult(null);
      setError(null);
      return;
    }
    setSearching(true);
    try {
      const r = await invoke<SearchResult>("search_text", {
        root,
        query: { ...query, replace: replaceOpen() ? query.replace : null },
      });
      if (r.cancelled) return; // une recherche plus récente est en route
      setResult(r);
      setExcluded(new Set<string>());
      setError(null);
    } catch (e) {
      setError(String(e));
      setResult(null);
    } finally {
      setSearching(false);
    }
  }, delay);
}

/**
 * Remplace les occurrences retenues des fichiers donnés (toutes celles affichées, moins les
 * écartées). Les fichiers modifiés dans l'éditeur et pas encore enregistrés sont laissés de côté.
 */
async function replaceIn(files: FileMatches[], confirm = true) {
  const root = state.project?.root;
  if (!root) return;
  const dirty = files.filter((f) => docState.dirty[f.path]);
  const targets = files
    .filter((f) => !docState.dirty[f.path])
    .map((f) => ({
      path: f.path,
      matches: f.matches.filter((m) => !excluded().has(matchKey(f.path, m))).map((m) => [m.line, m.column]),
    }))
    .filter((f) => f.matches.length);
  if (dirty.length) notify(t("search.replace.skippedDirty", { files: dirty.map((f) => f.relPath).join(", ") }));
  const count = targets.reduce((n, f) => n + f.matches.length, 0);
  if (!count) return;
  if (
    confirm &&
    !(await ask(t("search.replace.confirm", { count, files: targets.length }), {
      title: t("search.replace.title"),
      kind: "warning",
      okLabel: t("search.replace.all"),
      cancelLabel: t("common.actions.cancel"),
    }))
  )
    return;
  try {
    const out = await invoke<{ files: number; replaced: number; skipped: string[] }>("replace_text", {
      root,
      query: { ...query },
      files: targets,
    });
    notify(t("search.replace.done", { count: out.replaced, files: out.files }), "info");
  } catch (e) {
    reportError(e);
  }
  run();
}

function Toggle(props: { on: boolean; title: string; label: string; onClick: () => void }) {
  return (
    <button class="search-toggle" classList={{ on: props.on }} title={props.title} onClick={props.onClick}>
      {props.label}
    </button>
  );
}

export function SearchActions() {
  return (
    <span class="bar-actions">
      <button class="icon-btn" title={t("search.rerun")} onClick={() => run()}>
        <Refresh />
      </button>
      <button
        class="icon-btn"
        title={t("search.toggleFold")}
        onClick={() => {
          const files = result()?.files ?? [];
          const allFolded = files.every((f) => folded()[f.path]);
          setFolded(Object.fromEntries(files.map((f) => [f.path, !allFolded])));
        }}
      >
        <CollapseAll />
      </button>
    </span>
  );
}

/** Recherche dans les fichiers du projet : texte ou regex, résultats cliquables. */
export function SearchBody() {
  onCleanup(() => clearTimeout(timer));
  const set = <K extends keyof typeof query>(k: K, v: (typeof query)[K]) => {
    setQuery(k, v);
    run(250);
  };

  return (
    <div class="search">
      <div class="search-form">
        <div class="search-row">
          <button
            class="search-toggle"
            classList={{ on: replaceOpen() }}
            title={t("search.replace.toggle")}
            onClick={() => {
              setReplaceOpen(!replaceOpen());
              run();
            }}
          >
            {replaceOpen() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          </button>
          <input
            ref={input}
            type="text"
            placeholder={t("search.placeholder")}
            value={query.query}
            onInput={(e) => set("query", e.currentTarget.value)}
            onKeyDown={(e) => e.key === "Enter" && run()}
          />
          <Toggle
            on={query.caseSensitive}
            title={t("search.matchCase")}
            label="Aa"
            onClick={() => set("caseSensitive", !query.caseSensitive)}
          />
          <Toggle
            on={query.wholeWord}
            title={t("search.wholeWord")}
            label="ab"
            onClick={() => set("wholeWord", !query.wholeWord)}
          />
          <Toggle on={query.regex} title={t("search.regex")} label=".*" onClick={() => set("regex", !query.regex)} />
          <Toggle
            on={showFilters()}
            title={t("search.filterFiles")}
            label="…"
            onClick={() => setShowFilters(!showFilters())}
          />
        </div>
        <Show when={replaceOpen()}>
          <div class="search-row search-replace-row">
            <input
              type="text"
              placeholder={query.regex ? t("search.replace.placeholderRegex") : t("search.replace.placeholder")}
              value={query.replace}
              onInput={(e) => set("replace", e.currentTarget.value)}
              onKeyDown={(e) => e.key === "Enter" && e.ctrlKey && void replaceIn(result()?.files ?? [])}
            />
            <button
              class="search-toggle"
              title={t("search.replace.all")}
              disabled={!result()?.total}
              onClick={() => void replaceIn(result()?.files ?? [])}
            >
              <ReplaceAll />
            </button>
          </div>
        </Show>
        <Show when={showFilters() || query.include || query.exclude}>
          <input
            type="text"
            placeholder={t("search.includePlaceholder")}
            value={query.include}
            onInput={(e) => set("include", e.currentTarget.value)}
          />
          <input
            type="text"
            placeholder={t("search.excludePlaceholder")}
            value={query.exclude}
            onInput={(e) => set("exclude", e.currentTarget.value)}
          />
        </Show>
      </div>
      <Show when={error()}>
        <div class="search-error">{error()}</div>
      </Show>
      <Show when={result()}>
        {(r) => (
          <div class="search-summary tree-dim">
            {searching() ? t("search.searching") : ""}
            {t("search.results", { count: r().total })}
            {t("search.inFiles", { count: r().files.length })}
            {r().truncated ? t("search.truncated") : ""}
          </div>
        )}
      </Show>
      <div class="search-results">
        <For each={result()?.files}>
          {(f) => (
            <>
              <div
                class="tree-row search-file"
                onClick={() => setFolded({ ...folded(), [f.path]: !folded()[f.path] })}
                title={f.relPath}
              >
                <span class="tree-chevron">
                  {folded()[f.path] ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
                </span>
                <FileIcon path={f.relPath} />
                <span class="tree-name">{basename(f.relPath)}</span>
                <span class="tree-dim">{f.relPath.includes("/") ? dirname(f.relPath) : ""}</span>
                <span class="badge">{f.matches.length}</span>
                <Show when={replaceOpen()}>
                  <button
                    class="icon-btn search-replace-btn"
                    title={t("search.replace.file")}
                    onClick={(e) => {
                      e.stopPropagation();
                      void replaceIn([f], false);
                    }}
                  >
                    <Replace />
                  </button>
                </Show>
              </div>
              <Show when={!folded()[f.path]}>
                <For each={f.matches}>
                  {(m) => (
                    <div
                      class="tree-row search-match"
                      classList={{ excluded: excluded().has(matchKey(f.path, m)) }}
                      onClick={() =>
                        openAt(f.path, {
                          startLineNumber: m.line,
                          startColumn: m.column,
                          endLineNumber: m.line,
                          endColumn: m.endColumn,
                        })
                      }
                    >
                      <span class="search-line">{m.line}</span>
                      <span class="search-preview">
                        {m.preview.slice(0, m.previewStart)}
                        <Show
                          when={m.replacement !== undefined && !excluded().has(matchKey(f.path, m))}
                          fallback={<mark>{m.preview.slice(m.previewStart, m.previewEnd)}</mark>}
                        >
                          <del>{m.preview.slice(m.previewStart, m.previewEnd)}</del>
                          <ins>{m.replacement}</ins>
                        </Show>
                        {m.preview.slice(m.previewEnd)}
                      </span>
                      <Show when={m.replacement !== undefined}>
                        <span class="search-match-actions">
                          <button
                            class="icon-btn"
                            title={t("search.replace.one")}
                            onClick={(e) => {
                              e.stopPropagation();
                              void replaceIn([{ ...f, matches: [m] }], false);
                            }}
                          >
                            <Replace />
                          </button>
                          <button
                            class="icon-btn"
                            title={
                              excluded().has(matchKey(f.path, m))
                                ? t("search.replace.include")
                                : t("search.replace.exclude")
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              const next = new Set(excluded());
                              const key = matchKey(f.path, m);
                              if (!next.delete(key)) next.add(key);
                              setExcluded(next);
                            }}
                          >
                            {excluded().has(matchKey(f.path, m)) ? <Undo size={12} /> : <Close size={12} />}
                          </button>
                        </span>
                      </Show>
                    </div>
                  )}
                </For>
              </Show>
            </>
          )}
        </For>
        <Show when={query.query && result() && !result()!.files.length && !searching()}>
          <div class="empty-hint">{t("search.noResults")}</div>
        </Show>
        <Show when={!query.query}>
          <div class="empty-hint">{t("search.hint")}</div>
        </Show>
      </div>
    </div>
  );
}
