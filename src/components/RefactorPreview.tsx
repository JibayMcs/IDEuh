import { createSignal, For, Show } from "solid-js";
import { t } from "../lib/i18n";
import { applyPlan } from "../lib/refactor/apply";
import { closePreview as close, preview, setPreview } from "../lib/refactor/preview";
import { editKey, selectPlan, stepKey, type EditPreview, type Step } from "../lib/refactor/plan";
import { reportError, state } from "../lib/store";
import { Close } from "./Icon";
import { ChevronDown, ChevronRight } from "./Icon";

const rel = (path: string) => {
  const root = state.project?.root ?? "";
  return path.startsWith(root + "/") ? path.slice(root.length + 1) : path;
};

function stepLabel(step: Step): string {
  switch (step.kind) {
    case "create":
      return t("refactor.ops.create", { path: rel(step.path) });
    case "rename":
      return t("refactor.ops.rename", { from: rel(step.from), to: rel(step.to) });
    case "delete":
      return t("refactor.ops.delete", { path: rel(step.path) });
    default:
      return rel(step.path);
  }
}

/** Une édition : ligne, avant (barré) et après. */
function EditRow(props: { step: number; edit: number; line: EditPreview | undefined }) {
  const key = () => editKey(props.step, props.edit);
  return (
    <label class="refactor-edit">
      <input
        type="checkbox"
        checked={preview.checked[key()]}
        onChange={(e) => setPreview("checked", key(), e.currentTarget.checked)}
      />
      <span class="refactor-line tree-dim">{props.line?.line}</span>
      <span class="refactor-diff">
        <span class="refactor-before">{props.line?.before}</span>
        <span class="refactor-after">{props.line?.after}</span>
      </span>
    </label>
  );
}

function StepBlock(props: { step: Step; index: number }) {
  const edits = () => (props.step.kind === "edit" ? props.step.edits : []);
  const keys = () => edits().map((_, j) => editKey(props.index, j));
  const all = () => keys().every((k) => preview.checked[k]);
  const some = () => keys().some((k) => preview.checked[k]);
  return (
    <Show
      when={props.step.kind === "edit"}
      fallback={
        <label class="refactor-file refactor-op">
          <input
            type="checkbox"
            checked={preview.checked[stepKey(props.index)]}
            onChange={(e) => setPreview("checked", stepKey(props.index), e.currentTarget.checked)}
          />
          <span>{stepLabel(props.step)}</span>
        </label>
      }
    >
      <div class="refactor-file">
        <input
          type="checkbox"
          checked={all()}
          ref={(el) => queueMicrotask(() => (el.indeterminate = some() && !all()))}
          onChange={(e) => {
            for (const k of keys()) setPreview("checked", k, e.currentTarget.checked);
          }}
        />
        <span
          class="tree-chevron clickable"
          onClick={() => setPreview("collapsed", props.index, !preview.collapsed[props.index])}
        >
          {preview.collapsed[props.index] ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
        </span>
        <span class="refactor-path">{stepLabel(props.step)}</span>
        <span class="tree-dim">{t("refactor.count", { count: edits().length })}</span>
      </div>
      <Show when={!preview.collapsed[props.index]}>
        <For each={edits()}>
          {(_, j) => <EditRow step={props.index} edit={j()} line={preview.lines[props.index]?.[j()]} />}
        </For>
      </Show>
    </Show>
  );
}

/** Aperçu d'un refactoring : changements à cocher, puis Appliquer. */
export default function RefactorPreview() {
  const [busy, setBusy] = createSignal(false);
  const selectedCount = () => Object.values(preview.checked).filter(Boolean).length;
  const apply = async () => {
    const plan = preview.plan;
    if (!plan) return;
    const keys = new Set(Object.keys(preview.checked).filter((k) => preview.checked[k]));
    setBusy(true);
    try {
      await applyPlan(selectPlan(plan, keys));
      close(true);
    } catch (e) {
      reportError(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Show when={preview.plan}>
      {(plan) => (
        <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && close(false)}>
          <div
            class="modal refactor-dialog"
            onKeyDown={(e) => {
              if (e.key === "Escape") close(false);
              else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void apply();
            }}
          >
            <header class="modal-header">
              <span>{plan().title}</span>
              <button class="icon-btn" onClick={() => close(false)}>
                <Close />
              </button>
            </header>
            <Show when={plan().textual}>
              <div class="refactor-warning">{t("refactor.textualWarning")}</div>
            </Show>
            <div class="refactor-list">
              <For each={plan().steps}>{(step, i) => <StepBlock step={step} index={i()} />}</For>
            </div>
            <footer class="modal-footer">
              <span class="tree-dim">{t("refactor.selected", { count: selectedCount() })}</span>
              <span class="spacer" />
              <button onClick={() => close(false)}>{t("common.actions.cancel")}</button>
              <button
                class="primary"
                disabled={busy() || !selectedCount()}
                ref={(el) => requestAnimationFrame(() => el.focus())}
                onClick={() => void apply()}
              >
                {t("refactor.apply")}
              </button>
            </footer>
          </div>
        </div>
      )}
    </Show>
  );
}
