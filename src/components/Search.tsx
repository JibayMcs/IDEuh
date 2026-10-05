import { createSignal, For, onCleanup, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { basename, dirname } from "../lib/api";
import { t } from "../lib/i18n";
import { showView } from "../lib/layout";
import { state } from "../lib/store";
import { openAt, selectedText } from "../lib/tabs";
import FileIcon from "./FileIcon";

interface SearchMatch {
  line: number;
  column: number;
  endColumn: number;
  preview: string;
  previewStart: number;
  previewEnd: number;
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
});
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
      const r = await invoke<SearchResult>("search_text", { root, query: { ...query } });
      if (r.cancelled) return; // une recherche plus récente est en route
      setResult(r);
      setError(null);
    } catch (e) {
      setError(String(e));
      setResult(null);
    } finally {
      setSearching(false);
    }
  }, delay);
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
        ⟳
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
        ⊟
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
                <span class="tree-chevron">{folded()[f.path] ? "▸" : "▾"}</span>
                <FileIcon path={f.relPath} />
                <span class="tree-name">{basename(f.relPath)}</span>
                <span class="tree-dim">{f.relPath.includes("/") ? dirname(f.relPath) : ""}</span>
                <span class="badge">{f.matches.length}</span>
              </div>
              <Show when={!folded()[f.path]}>
                <For each={f.matches}>
                  {(m) => (
                    <div
                      class="tree-row search-match"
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
                        <mark>{m.preview.slice(m.previewStart, m.previewEnd)}</mark>
                        {m.preview.slice(m.previewEnd)}
                      </span>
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
