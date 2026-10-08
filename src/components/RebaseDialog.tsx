import { createSignal, For, Show } from "solid-js";
import { createStore } from "solid-js/store";
import type { CommitInfo, RebaseAction } from "../lib/api";
import { rebaseInteractive } from "../lib/git";
import { t } from "../lib/i18n";
import { state } from "../lib/store";
import { relativeTime } from "../lib/time";
import { Close } from "./Icon";
import { ArrowDown, ArrowUp } from "./Icon";

interface Row {
  commit: CommitInfo;
  action: RebaseAction;
  message: string;
}

const [rows, setRows] = createStore<Row[]>([]);
const [base, setBase] = createSignal<string | null>(null);
const [open, setOpen] = createSignal(false);

const ACTIONS: RebaseAction[] = ["pick", "reword", "squash", "fixup", "drop"];

/**
 * Rebase interactif des commits donnés (du plus récent au plus ancien, comme l'Historique)
 * sur `base` (parent du plus ancien ; null : depuis le premier commit du dépôt).
 */
export function openRebase(commits: CommitInfo[], onto: string | null) {
  setRows(
    [...commits].reverse().map((commit) => ({ commit, action: "pick" as RebaseAction, message: commit.message })),
  );
  setBase(onto);
  setOpen(true);
}

function move(i: number, delta: number) {
  const j = i + delta;
  if (j < 0 || j >= rows.length) return;
  const list = [...rows];
  [list[i], list[j]] = [list[j], list[i]];
  setRows(list);
}

/** Fenêtre du rebase interactif : actions par commit, ordre, puis lancement. */
export default function RebaseDialog() {
  // Sans branche distante suivie, rien n'est « poussé » au sens de l'Historique.
  const pushed = () => !!state.git.upstream && rows.some((r) => !r.commit.unpushed);
  // Le premier commit gardé ne peut pas être fondu dans un précédent.
  const firstKept = () => rows.findIndex((r) => r.action !== "drop");
  const invalid = () =>
    firstKept() < 0 ||
    ["squash", "fixup"].includes(rows[firstKept()].action) ||
    rows.some((r) => r.action === "reword" && !r.message.trim());
  const start = () => {
    if (invalid()) return;
    setOpen(false);
    void rebaseInteractive(
      base(),
      rows.map((r) => ({
        action: r.action,
        id: r.commit.id,
        message: r.action === "reword" ? r.message : undefined,
      })),
    );
  };
  return (
    <Show when={open()}>
      <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
        <div class="modal rebase-dialog" onKeyDown={(e) => e.key === "Escape" && setOpen(false)}>
          <header class="modal-header">
            <span>{t("git.rebase.title", { count: rows.length })}</span>
            <button class="icon-btn" onClick={() => setOpen(false)}>
              <Close />
            </button>
          </header>
          <div class="rebase-hint tree-dim">{t("git.rebase.hint")}</div>
          <Show when={pushed()}>
            <div class="refactor-warning">{t("git.rebase.pushedWarning")}</div>
          </Show>
          <div class="rebase-list">
            <For each={rows}>
              {(row, i) => (
                <div class="rebase-row" classList={{ dropped: row.action === "drop" }}>
                  <div class="rebase-line">
                    <span class="rebase-moves">
                      <button
                        class="icon-btn"
                        disabled={i() === 0}
                        title={t("git.rebase.up")}
                        onClick={() => move(i(), -1)}
                      >
                        <ArrowUp size={12} />
                      </button>
                      <button
                        class="icon-btn"
                        disabled={i() === rows.length - 1}
                        title={t("git.rebase.down")}
                        onClick={() => move(i(), 1)}
                      >
                        <ArrowDown size={12} />
                      </button>
                    </span>
                    <select
                      value={row.action}
                      onChange={(e) => setRows(i(), "action", e.currentTarget.value as RebaseAction)}
                    >
                      <For each={ACTIONS}>{(a) => <option value={a}>{t(`git.rebase.actions.${a}`)}</option>}</For>
                    </select>
                    <span class="history-hash">{row.commit.short}</span>
                    <span class="rebase-summary">{row.commit.summary}</span>
                    <span class="tree-dim">{relativeTime(row.commit.time)}</span>
                  </div>
                  <Show when={row.action === "reword"}>
                    <textarea
                      class="rebase-message mono"
                      rows={Math.min(8, Math.max(2, row.message.split("\n").length))}
                      value={row.message}
                      onInput={(e) => setRows(i(), "message", e.currentTarget.value)}
                    />
                  </Show>
                </div>
              )}
            </For>
          </div>
          <footer class="modal-footer">
            <Show when={invalid()}>
              <span class="tree-dim">{t("git.rebase.invalid")}</span>
            </Show>
            <span class="spacer" />
            <button onClick={() => setOpen(false)}>{t("common.actions.cancel")}</button>
            <button class="primary" disabled={invalid()} onClick={start}>
              {t("git.rebase.start")}
            </button>
          </footer>
        </div>
      </div>
    </Show>
  );
}
