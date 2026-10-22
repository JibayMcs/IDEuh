import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { answer, dialog, dialogAnswer, type DialogGesture } from "../lib/dialogs";
import { t } from "../lib/i18n";
import { CircleX, Info, TriangleAlert } from "./Icon";

/** Boîte de dialogue d'IDEuh en cours (lib/dialogs.ts) : Entrée confirme, Échap annule. */
export default function DialogHost() {
  return (
    <Show when={dialog()} keyed>
      {(d) => {
        let ok!: HTMLButtonElement;
        let cancel!: HTMLButtonElement;
        const risky = d.kind === "warning" || d.kind === "error";
        const [nudged, setNudged] = createSignal(false);
        let nudgeTimer = 0;
        // Le clic sur le fond ou Échap d'une boîte non refermable ne répond rien : la boîte secoue.
        const nudge = () => {
          setNudged(true);
          clearTimeout(nudgeTimer);
          nudgeTimer = window.setTimeout(() => setNudged(false), 400);
        };
        const gesture = (g: DialogGesture) => {
          const focused = document.activeElement === ok ? "ok" : document.activeElement === cancel ? "cancel" : "other";
          const value = dialogAnswer(g, { dismissible: d.dismissible, focused });
          if (value === undefined) nudge();
          else answer(value);
        };
        const onKey = (e: KeyboardEvent) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            gesture("escape");
          } else if (e.key === "Enter" && !e.isComposing) {
            e.preventDefault();
            e.stopPropagation();
            gesture("enter");
          }
        };
        onMount(() => {
          window.addEventListener("keydown", onKey, true);
          requestAnimationFrame(() => ok?.focus());
        });
        onCleanup(() => {
          window.removeEventListener("keydown", onKey, true);
          clearTimeout(nudgeTimer);
        });
        return (
          <div
            class="modal-backdrop dialog-backdrop"
            onMouseDown={(e) => e.target === e.currentTarget && gesture("backdrop")}
          >
            <div
              class={`modal ideuh-dialog kind-${d.kind ?? "info"}`}
              classList={{ nudged: nudged() }}
              role="alertdialog"
              aria-modal="true"
            >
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
                <button ref={cancel} onClick={() => answer(false)}>
                  {d.cancelLabel ?? t("common.actions.cancel")}
                </button>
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
