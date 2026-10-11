import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { t } from "../lib/i18n";
import { reportError } from "../lib/store";
import { dismissOnOutside } from "../lib/popover";
import { readClipboardForInsert } from "../lib/clipboard";

export type MenuItem =
  { label: string; hint?: string; danger?: boolean; disabled?: boolean; action: () => void } | "separator";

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
  dismissOnOutside(close, () => [el]);

  onMount(() => {
    // Recalage si le menu déborde de la fenêtre.
    const r = el.getBoundingClientRect();
    if (r.right > window.innerWidth) el.style.left = `${Math.max(0, window.innerWidth - r.width - 4)}px`;
    if (r.bottom > window.innerHeight) el.style.top = `${Math.max(0, window.innerHeight - r.height - 4)}px`;
    window.addEventListener("blur", close);
  });
  onCleanup(() => window.removeEventListener("blur", close));

  return (
    <div class="menu context-menu" ref={el} style={{ left: `${props.x}px`, top: `${props.y}px` }}>
      <For each={props.items}>
        {(item) =>
          item === "separator" ? (
            <div class="menu-sep" />
          ) : (
            <div
              class="menu-item"
              classList={{ danger: item.danger, disabled: item.disabled }}
              onClick={() => {
                if (item.disabled) return;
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

/** Menu des champs de saisie : remplace celui de WebKit (qui propose « Inspecter l'élément »). */
function textFieldMenu(e: MouseEvent, field: HTMLInputElement | HTMLTextAreaElement) {
  const hasSelection = (field.selectionStart ?? 0) !== (field.selectionEnd ?? 0);
  const editable = !field.readOnly && !field.disabled;
  showContextMenu(e, [
    { label: t("menu.text.cut"), disabled: !hasSelection || !editable, action: () => document.execCommand("cut") },
    { label: t("menu.text.copy"), disabled: !hasSelection, action: () => document.execCommand("copy") },
    {
      label: t("menu.text.paste"),
      disabled: !editable,
      action: () => {
        field.focus();
        readClipboardForInsert().then((text) => text && document.execCommand("insertText", false, text), reportError);
      },
    },
    "separator",
    {
      label: t("menu.text.selectAll"),
      action: () => {
        field.focus();
        field.select();
      },
    },
  ]);
}

const TEXT_INPUTS = new Set(["text", "search", "url", "email", "password", "number", ""]);

/**
 * Le menu natif de WebKit (Recharger, Inspecter l'élément…) n'a rien à faire dans l'IDE,
 * même en développement : les composants ouvrent leurs propres menus (qui arrêtent
 * l'événement), Monaco le sien, et les champs de saisie un menu couper / copier / coller.
 */
function blockNativeMenu(e: MouseEvent) {
  if (e.defaultPrevented) return;
  e.preventDefault();
  const target = e.target as HTMLElement | null;
  // Monaco et xterm ont un textarea interne : ils gèrent eux-mêmes leur menu.
  if (target?.closest?.(".monaco-editor, .xterm")) return;
  const field = target?.closest?.("input, textarea") as HTMLInputElement | HTMLTextAreaElement | null;
  if (field && (field.tagName === "TEXTAREA" || TEXT_INPUTS.has((field as HTMLInputElement).type)))
    textFieldMenu(e, field);
}

/**
 * Coller une image ou des fichiers dans un champ de saisie (consigne d'un agent, message…) :
 * le moteur web n'y mettrait rien ; on insère leur chemin, l'image étant enregistrée en PNG.
 */
function pasteFilesAsPaths(e: ClipboardEvent) {
  const target = e.target as HTMLElement | null;
  if (target?.closest?.(".monaco-editor, .xterm")) return;
  const field = target?.closest?.("input, textarea") as HTMLInputElement | HTMLTextAreaElement | null;
  if (!field || field.readOnly || field.disabled) return;
  if (e.clipboardData?.getData("text/plain")) return;
  e.preventDefault();
  readClipboardForInsert().then((text) => {
    if (!text) return;
    field.focus();
    document.execCommand("insertText", false, text);
  }, reportError);
}

export default function ContextMenuHost() {
  onMount(() => {
    window.addEventListener("contextmenu", blockNativeMenu);
    window.addEventListener("paste", pasteFilesAsPaths, true);
  });
  onCleanup(() => {
    window.removeEventListener("contextmenu", blockNativeMenu);
    window.removeEventListener("paste", pasteFilesAsPaths, true);
  });
  return <Show when={menu()}>{(m) => <Menu {...m()} />}</Show>;
}
