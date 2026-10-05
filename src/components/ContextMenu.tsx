import { createSignal, For, onCleanup, onMount, Show } from "solid-js";

export type MenuItem = { label: string; hint?: string; danger?: boolean; action: () => void } | "separator";

const [menu, setMenu] = createSignal<{ x: number; y: number; items: MenuItem[] } | null>(null);

/** Ouvre le menu contextuel à la position de la souris. */
export function showContextMenu(e: MouseEvent, items: MenuItem[]) {
  e.preventDefault();
  e.stopPropagation();
  setMenu({ x: e.clientX, y: e.clientY, items });
}

function Menu(props: { x: number; y: number; items: MenuItem[] }) {
  let el!: HTMLDivElement;
  const close = () => setMenu(null);
  const onDown = (e: MouseEvent) => !el.contains(e.target as Node) && close();
  const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();

  onMount(() => {
    // Recalage si le menu déborde de la fenêtre.
    const r = el.getBoundingClientRect();
    if (r.right > window.innerWidth) el.style.left = `${Math.max(0, window.innerWidth - r.width - 4)}px`;
    if (r.bottom > window.innerHeight) el.style.top = `${Math.max(0, window.innerHeight - r.height - 4)}px`;
    document.addEventListener("mousedown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", close);
  });
  onCleanup(() => {
    document.removeEventListener("mousedown", onDown, true);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("blur", close);
  });

  return (
    <div class="menu context-menu" ref={el} style={{ left: `${props.x}px`, top: `${props.y}px` }}>
      <For each={props.items}>
        {(item) =>
          item === "separator" ? (
            <div class="menu-sep" />
          ) : (
            <div
              class="menu-item"
              classList={{ danger: item.danger }}
              onClick={() => {
                close();
                item.action();
              }}
            >
              <span>{item.label}</span>
              <Show when={item.hint}>
                <kbd>{item.hint}</kbd>
              </Show>
            </div>
          )
        }
      </For>
    </div>
  );
}

export default function ContextMenuHost() {
  return <Show when={menu()}>{(m) => <Menu {...m()} />}</Show>;
}
