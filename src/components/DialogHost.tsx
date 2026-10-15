import { onCleanup, onMount, Show } from "solid-js";
import { answer, dialog } from "../lib/dialogs";
import { t } from "../lib/i18n";
import { CircleX, Info, TriangleAlert } from "./Icon";

/** Boîte de dialogue d'IDEuh en cours (lib/dialogs.ts) : Entrée confirme, Échap annule. */
export default function DialogHost() {
  return (
    <Show when={dialog()} keyed>
      {(d) => {
        let ok!: HTMLButtonElement;
        const risky = d.kind === "warning" || d.kind === "error";
        const onKey = (e: KeyboardEvent) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            answer(false);
          } else if (e.key === "Enter" && !e.isComposing) {
            e.preventDefault();
            e.stopPropagation();
            answer(true);
          }
        };
        onMount(() => {
          window.addEventListener("keydown", onKey, true);
          requestAnimationFrame(() => ok?.focus());
        });
        onCleanup(() => window.removeEventListener("keydown", onKey, true));
        return (
          <div
            class="modal-backdrop dialog-backdrop"
            onMouseDown={(e) => e.target === e.currentTarget && answer(false)}
          >
            <div class={`modal ideuh-dialog kind-${d.kind ?? "info"}`} role="alertdialog" aria-modal="true">
              <div class="ideuh-dialog-body">
                <span class="ideuh-dialog-icon">
                  {d.kind === "error" ? (
                    <CircleX size={22} />
                  ) : risky ? (
                    <TriangleAlert size={22} />
                  ) : (
                    <Info size={22} />
                  )}
                </span>
                <div class="ideuh-dialog-text">
                  <Show when={d.title}>
                    <div class="ideuh-dialog-title">{d.title}</div>
                  </Show>
                  <div class="ideuh-dialog-message">{d.message}</div>
                </div>
              </div>
              <footer class="modal-footer">
                <span class="spacer" />
                <button onClick={() => answer(false)}>{d.cancelLabel ?? t("common.actions.cancel")}</button>
                <button ref={ok} class={risky ? "danger" : "primary"} onClick={() => answer(true)}>
                  {d.okLabel ?? t("common.actions.ok")}
                </button>
              </footer>
            </div>
          </div>
        );
      }}
    </Show>
  );
}
