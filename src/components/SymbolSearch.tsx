import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { basename } from "../lib/api";
import type { ProjectSymbol } from "../lib/lsp/client";
import type { CancellationToken } from "../lib/lsp/jsonrpc";
import { activateFor, lsp, searchSymbols } from "../lib/lsp/manager";
import { monaco } from "../lib/monaco";
import { t } from "../lib/i18n";
import { settings } from "../lib/settings";
import { state } from "../lib/store";
import { openAt } from "../lib/tabs";
import { dismissOnOutside } from "../lib/popover";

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

type Result = ProjectSymbol & { language: string };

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
      const found = await searchSymbols(q.trim(), token);
      if (token.isCancellationRequested) return;
      setResults(found.slice(0, 200));
      setSelected(0);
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
  const active = () => Object.values(lsp.status).some((s) => s?.state === "ready" || s?.state === "starting");

  const hint = () => {
    if (settings.analysis.mode === "off") return t("symbols.hint.off");
    if (!active()) return t("symbols.hint.noServer");
    if (!query().trim()) return t("symbols.hint.typeName");
    return loading() ? t("symbols.hint.searching") : t("symbols.hint.none");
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
