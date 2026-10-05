import { createMemo, createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { api } from "../lib/api";
import { sendToClaude } from "../lib/claude";
import { SLASH_COMMANDS, type SlashCommand } from "../lib/slashCommands";
import { conversationTitle, state } from "../lib/store";

/** Minuscules sans accents, pour chercher « resume » dans « Résume ». */
const fold = (s: string) => s.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase();

interface Section {
  title: string;
  items: SlashCommand[];
}

function CheatSheet(props: { anchor: DOMRect; onClose: () => void }) {
  const [query, setQuery] = createSignal("");
  const [selected, setSelected] = createSignal(0);
  // Relu à chaque ouverture : un skill ajouté pendant la session apparaît tout de suite.
  const [custom] = createResource(
    () => state.project?.root,
    (root) => api.customCommands(root).catch(() => []),
  );
  let el!: HTMLDivElement;
  let list!: HTMLDivElement;

  const sections = createMemo<Section[]>(() => {
    const q = fold(query().trim().replace(/^\//, ""));
    const match = (c: SlashCommand) => !q || fold(c.name).includes(q) || fold(c.description).includes(q);
    const out: Section[] = [];
    const mine = (custom() ?? []).map<SlashCommand>((c) => ({
      name: c.name,
      args: c.argumentHint ?? undefined,
      description: c.description,
      kind: c.kind === "skill" ? "skill" : "commande",
      category: c.source,
    }));
    for (const [title, all] of [["Vos commandes et skills", mine] as const, ...groupBy(SLASH_COMMANDS)]) {
      // Les commandes dont le nom correspond passent avant celles trouvées par la description.
      const items = all.filter(match).sort((a, b) => (q ? Number(!fold(a.name).startsWith(q)) - Number(!fold(b.name).startsWith(q)) : 0));
      if (items.length) out.push({ title, items });
    }
    return out;
  });
  const flat = () => sections().flatMap((s) => s.items);

  const target = () => state.activeClaude;
  const choose = (c: SlashCommand | undefined) => {
    if (!c || !target()) return;
    props.onClose();
    // Sans valider : on complète les arguments puis Entrée dans la session.
    sendToClaude(target()!, `/${c.name}${c.args ? " " : ""}`);
  };

  const move = (delta: number) => {
    const n = flat().length;
    if (!n) return;
    setSelected((s) => (s + delta + n) % n);
    requestAnimationFrame(() => list.querySelector(".slash-item.selected")?.scrollIntoView({ block: "nearest" }));
  };

  // Le bouton gère lui-même la fermeture (sinon il rouvrirait aussitôt).
  const onDoc = (e: MouseEvent) =>
    !el.contains(e.target as Node) && !(e.target as HTMLElement).closest?.(".slash-btn") && props.onClose();
  onMount(() => setTimeout(() => document.addEventListener("mousedown", onDoc)));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));

  // Sous le bouton, aligné à droite, sans sortir de la fenêtre.
  const width = Math.min(520, window.innerWidth - 16);
  const left = Math.max(8, Math.min(props.anchor.right - width, window.innerWidth - width - 8));

  return (
    <div class="slash-sheet" ref={el} style={{ top: `${props.anchor.bottom + 2}px`, left: `${left}px`, width: `${width}px` }}>
      <input
        class="qo-input"
        placeholder="Filtrer les commandes slash…"
        value={query()}
        ref={(i) => requestAnimationFrame(() => i.focus())}
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          setSelected(0);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") move(1);
          else if (e.key === "ArrowUp") move(-1);
          else if (e.key === "Enter") choose(flat()[selected()]);
          else if (e.key === "Escape") props.onClose();
          else return;
          e.preventDefault();
        }}
      />
      <div class="slash-target">
        <Show when={target()} fallback="Aucune session Claude ouverte : la liste est consultable, l'insertion est désactivée.">
          Un clic insère la commande dans « {conversationTitle(target()!)} », sans la valider.
        </Show>
      </div>
      <div class="slash-list" ref={list}>
        <For each={sections()} fallback={<div class="empty-hint">Aucune commande ne correspond.</div>}>
          {(section) => (
            <>
              <div class="slash-section">{section.title}</div>
              <For each={section.items}>
                {(c) => {
                  const i = () => flat().indexOf(c);
                  return (
                    <div
                      class="slash-item"
                      classList={{ selected: i() === selected(), disabled: !target() }}
                      onMouseMove={() => setSelected(i())}
                      onClick={() => choose(c)}
                    >
                      <span class="slash-name">/{c.name}</span>
                      <Show when={c.args}>
                        <span class="slash-args">{c.args}</span>
                      </Show>
                      <Show when={c.kind !== "commande" || section.title.startsWith("Vos")}>
                        <span class="slash-kind">{section.title.startsWith("Vos") ? c.category : c.kind}</span>
                      </Show>
                      <span class="slash-desc" title={c.description}>
                        {c.description}
                      </span>
                    </div>
                  );
                }}
              </For>
            </>
          )}
        </For>
      </div>
      <div class="slash-foot tree-dim">Commandes de Claude Code 2.1.289 (code.claude.com/docs/en/commands). Toutes ne sont pas proposées selon l'abonnement.</div>
    </div>
  );
}

function groupBy(list: SlashCommand[]): Array<readonly [string, SlashCommand[]]> {
  const map = new Map<string, SlashCommand[]>();
  for (const c of list) map.set(c.category, [...(map.get(c.category) ?? []), c]);
  return [...map.entries()];
}

/** Bouton « / » de la barre Claude : aide-mémoire des commandes slash. */
export default function SlashCommandsButton() {
  const [anchor, setAnchor] = createSignal<DOMRect | null>(null);
  return (
    <>
      <button
        class="icon-btn slash-btn"
        classList={{ on: !!anchor() }}
        title="Commandes slash de Claude (aide-mémoire)"
        onPointerDown={(e) => e.stopPropagation()}
        onClick={(e) => setAnchor(anchor() ? null : e.currentTarget.getBoundingClientRect())}
      >
        /
      </button>
      <Show when={anchor()}>
        {(a) => (
          <Portal>
            <CheatSheet anchor={a()} onClose={() => setAnchor(null)} />
          </Portal>
        )}
      </Show>
    </>
  );
}
