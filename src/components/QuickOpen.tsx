import { createMemo, createResource, createSignal, For, Index, Show } from "solid-js";
import { basename, dirname } from "../lib/api";
import { fuzzySearch, type FuzzyMatch } from "../lib/fuzzy";
import { t } from "../lib/i18n";
import { projectFiles } from "../lib/explorer";
import { state } from "../lib/store";
import { openFile } from "../lib/tabs";
import FileIcon from "./FileIcon";
import { dismissOnOutside } from "../lib/popover";

const [open, setOpen] = createSignal(false);
export const openQuickOpen = () => setOpen(true);

/** Texte avec les caractères trouvés en gras. */
function Highlighted(props: { text: string; offset: number; positions: number[] }) {
  const parts = createMemo(() => {
    const hits = new Set(props.positions.map((p) => p - props.offset));
    const out: { text: string; hit: boolean }[] = [];
    for (let i = 0; i < props.text.length; i++) {
      const hit = hits.has(i);
      const last = out[out.length - 1];
      if (last && last.hit === hit) last.text += props.text[i];
      else out.push({ text: props.text[i], hit });
    }
    return out;
  });
  return <Index each={parts()}>{(p) => (p().hit ? <b>{p().text}</b> : p().text)}</Index>;
}

function QuickOpenDialog() {
  const [query, setQuery] = createSignal("");
  const [selected, setSelected] = createSignal(0);
  const [files] = createResource(projectFiles);
  const root = state.project!.root;
  let list!: HTMLDivElement;

  const results = createMemo<FuzzyMatch[]>(() => {
    const q = query().trim();
    if (!q) {
      // Sans requête : fichiers récents (hors fichier actif).
      return state.recentFiles
        .filter((p) => `file:${p}` !== state.activeTab)
        .slice(0, 20)
        .map((p) => ({ path: p.slice(root.length + 1), score: 0, positions: [] }));
    }
    return fuzzySearch(files() ?? [], q);
  });

  const choose = (m: FuzzyMatch | undefined) => {
    if (!m) return;
    setOpen(false);
    openFile(`${root}/${m.path}`);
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

  return (
    <div class="quick-open">
      <input
        class="qo-input"
        placeholder={t("palette.quickOpen.placeholder")}
        value={query()}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          setSelected(0);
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
        <Show when={!query().trim() && results().length}>
          <div class="menu-label">{t("palette.quickOpen.recent")}</div>
        </Show>
        <For
          each={results()}
          fallback={
            <div class="empty-hint">
              {files.loading ? t("palette.quickOpen.indexing") : t("palette.quickOpen.empty")}
            </div>
          }
        >
          {(m, i) => {
            const nameStart = m.path.lastIndexOf("/") + 1;
            return (
              <div
                class="qo-item"
                classList={{ selected: i() === selected() }}
                onMouseMove={() => setSelected(i())}
                onClick={() => choose(m)}
              >
                <FileIcon path={m.path} />
                <span class="qo-name">
                  <Highlighted text={basename(m.path)} offset={nameStart} positions={m.positions} />
                </span>
                <span class="tree-dim">
                  <Highlighted text={m.path.includes("/") ? dirname(m.path) : ""} offset={0} positions={m.positions} />
                </span>
              </div>
            );
          }}
        </For>
      </div>
    </div>
  );
}

export default function QuickOpen() {
  return (
    <Show when={open() && state.project}>
      <QuickOpenDialog />
    </Show>
  );
}
