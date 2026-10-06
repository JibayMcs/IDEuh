import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { api, basename, type IndexHit } from "../lib/api";
import type { CancellationToken } from "../lib/lsp/jsonrpc";
import { activateFor, searchSymbols } from "../lib/lsp/manager";
import { monaco } from "../lib/monaco";
import { t } from "../lib/i18n";
import { state } from "../lib/store";
import { openAt } from "../lib/tabs";
import { dismissOnOutside } from "../lib/popover";
import { indexStatus } from "../lib/symbolIndex";
import { fromIndex, mergeSymbols, type FoundSymbol } from "../lib/symbols";

const [open, setOpen] = createSignal(false);
export const openSymbolSearch = () => setOpen(true);

/** Icônes Monaco (codicons) par `SymbolKind` LSP (1 = File…). */
const KIND_ICONS = [
  "file",
  "module",
  "namespace",
  "package",
  "class",
  "method",
  "property",
  "field",
  "constructor",
  "enum",
  "interface",
  "function",
  "variable",
  "constant",
  "string",
  "number",
  "boolean",
  "array",
  "object",
  "key",
  "null",
  "enum-member",
  "struct",
  "event",
  "operator",
  "type-parameter",
];
const kindIcon = (k: number) => `codicon codicon-symbol-${KIND_ICONS[k - 1] ?? "misc"}`;

/** Jeton d'annulation minimal : une nouvelle frappe annule la recherche précédente. */
function cancellable(): CancellationToken & { cancel(): void } {
  const listeners: Array<() => void> = [];
  const token = {
    isCancellationRequested: false,
    onCancellationRequested: (l: () => void) => {
      listeners.push(l);
      return { dispose: () => {} };
    },
    cancel() {
      token.isCancellationRequested = true;
      listeners.forEach((l) => l());
    },
  };
  return token;
}

type Result = FoundSymbol;

function SymbolDialog() {
  const [query, setQuery] = createSignal("");
  const [results, setResults] = createSignal<Result[]>([]);
  const [selected, setSelected] = createSignal(0);
  const [loading, setLoading] = createSignal(false);
  const root = state.project!.root;
  let list!: HTMLDivElement;
  let timer: number | undefined;
  let current: ReturnType<typeof cancellable> | undefined;

  // Ouvrir la recherche est un geste de l'utilisateur : on réveille les serveurs
  // des langages des onglets ouverts (mode « à la demande »).
  onMount(() => {
    const languages = new Set(
      state.tabs.map((tab) => monaco.editor.getModel(monaco.Uri.file(tab.path))?.getLanguageId()).filter(Boolean),
    );
    languages.forEach((l) => activateFor(l, "symbolSearch"));
  });

  function search(q: string) {
    clearTimeout(timer);
    current?.cancel();
    if (!q.trim()) {
      setResults([]);
      setLoading(false);
      return;
    }
    setLoading(true);
    timer = window.setTimeout(async () => {
      const token = (current = cancellable());
      // L'index répond en quelques ms : affiché tout de suite. Les serveurs (parfois en
      // pleine indexation) complètent quand ils répondent, sans déplacer la sélection.
      const servers = searchSymbols(q.trim(), token);
      const indexed = (await api.indexSearch(root, q.trim(), 200).catch(() => [] as IndexHit[])).map(fromIndex);
      if (token.isCancellationRequested) return;
      if (indexed.length) {
        setResults(indexed);
        setSelected(0);
      }
      const merged = mergeSymbols(indexed, await servers).slice(0, 200);
      if (token.isCancellationRequested) return;
      setResults(merged);
      if (!indexed.length) setSelected(0);
      setLoading(false);
    }, 150);
  }

  const choose = (r: Result | undefined) => {
    if (!r) return;
    setOpen(false);
    openAt(r.path, r.range);
  };

  const move = (delta: number) => {
    const n = results().length;
    if (!n) return;
    setSelected((s) => (s + delta + n) % n);
    list.querySelector(".qo-item.selected")?.scrollIntoView({ block: "nearest" });
  };

  dismissOnOutside(
    () => setOpen(false),
    () => [".quick-open"],
    { escape: false },
  );
  onCleanup(() => {
    clearTimeout(timer);
    current?.cancel();
  });

  const rel = (p: string) => (p.startsWith(root + "/") ? p.slice(root.length + 1) : p);
  const hint = () => {
    if (!query().trim()) return t("symbols.hint.typeName");
    return loading() ? t("symbols.hint.searching") : t("symbols.hint.none");
  };
  const status = () => {
    if (indexStatus.disabled) return t("symbols.index.disabled");
    const base = indexStatus.indexing
      ? t("symbols.index.indexing", { done: indexStatus.done, total: indexStatus.total })
      : t("symbols.index.ready", {
          symbols: indexStatus.symbols.toLocaleString(),
          files: indexStatus.files.toLocaleString(),
        });
    return indexStatus.truncated
      ? `${base} · ${t("symbols.index.truncated", { max: indexStatus.maxFiles.toLocaleString() })}`
      : base;
  };

  return (
    <div class="quick-open">
      <input
        class="qo-input"
        placeholder={t("symbols.placeholder")}
        value={query()}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          search(e.currentTarget.value);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") move(1);
          else if (e.key === "ArrowUp") move(-1);
          else if (e.key === "Enter") choose(results()[selected()]);
          else if (e.key === "Escape") setOpen(false);
          else return;
          e.preventDefault();
        }}
      />
      <div class="qo-list" ref={list}>
        <For each={results()} fallback={<div class="empty-hint">{hint()}</div>}>
          {(r, i) => (
            <div
              class="qo-item"
              classList={{ selected: i() === selected() }}
              onMouseMove={() => setSelected(i())}
              onClick={() => choose(r)}
            >
              <span class={kindIcon(r.kind)} />
              <span class="qo-name">{r.name}</span>
              <Show when={r.container}>
                <span class="tree-dim">{r.container}</span>
              </Show>
              <span class="tree-dim qo-path">
                {basename(r.path)} · {rel(r.path)}
              </span>
            </div>
          )}
        </For>
      </div>
      <div class="qo-footer tree-dim">{status()}</div>
    </div>
  );
}

export default function SymbolSearch() {
  return (
    <Show when={open() && state.project}>
      <SymbolDialog />
    </Show>
  );
}
