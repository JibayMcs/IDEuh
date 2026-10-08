import { createSignal, For, Index, Show } from "solid-js";
import { canDebug, isDebugging, startDebug, stopDebug } from "../lib/debug/session";
import { createStore } from "solid-js/store";
import type { RunConfig } from "../lib/api";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import {
  refreshRunConfigs,
  runConfig,
  runConfigs,
  runEditorOpen,
  running,
  saveRunConfigs,
  selectConfig,
  selectedConfig,
  setRunEditorOpen,
  stopConfig,
} from "../lib/run";
import { reportError } from "../lib/store";
import { Close } from "./Icon";
import { ChevronDown } from "./Icon";

const KIND_ORDER = ["saved", "npm", "cargo", "godot", "dotnet", "make", "composer", "go", "python", "script"];

/** Menu des configurations : enregistrées, puis détectées par origine. */
function ConfigMenu(props: { onClose: () => void }) {
  let el!: HTMLDivElement;
  dismissOnOutside(props.onClose, () => [el, ".run-select"]);
  void refreshRunConfigs();
  const groups = () =>
    KIND_ORDER.map((kind) => ({
      kind,
      list: (kind === "saved" ? runConfigs.saved : runConfigs.detected.filter((c) => c.kind === kind)) as RunConfig[],
    })).filter((g) => g.list.length);
  return (
    <div class="menu run-menu" ref={el}>
      <Show when={runConfigs.error}>
        <div class="menu-label run-error">{runConfigs.error}</div>
      </Show>
      <For each={groups()} fallback={<div class="menu-label">{t("run.none")}</div>}>
        {(g) => (
          <>
            <div class="menu-label">{t(`run.kinds.${g.kind}`)}</div>
            <For each={g.list}>
              {(c) => (
                <div
                  class="menu-item"
                  classList={{ active: selectedConfig()?.id === c.id }}
                  onClick={() => {
                    selectConfig(c.id);
                    props.onClose();
                  }}
                  title={c.command}
                >
                  <span>
                    <Show when={running[c.id]}>
                      <span class="run-dot" />
                    </Show>
                    {c.name}
                  </span>
                  <span class="tree-dim">{c.command}</span>
                </div>
              )}
            </For>
          </>
        )}
      </For>
      <div class="menu-sep" />
      <div
        class="menu-item"
        onClick={() => {
          props.onClose();
          setRunEditorOpen(true);
        }}
      >
        {t("run.edit")}
      </div>
    </div>
  );
}

/** Barre d'exécution (barre de titre) : configuration choisie, lancer, arrêter. */
export default function RunToolbar() {
  const [menu, setMenu] = createSignal(false);
  void refreshRunConfigs();
  const config = () => selectedConfig();
  return (
    <span class="run-toolbar">
      <button class="run-select" classList={{ on: menu() }} onClick={() => setMenu(!menu())} title={config()?.command}>
        <span class="run-select-name">{config()?.name ?? t("run.choose")}</span>
        <span class="caret">
          <ChevronDown size={12} />
        </span>
      </button>
      <Show when={menu()}>
        <ConfigMenu onClose={() => setMenu(false)} />
      </Show>
      <button
        class="toggle run-btn"
        disabled={!config()}
        title={config() ? t(running[config()!.id] ? "run.restart" : "run.run", { name: config()!.name }) : ""}
        onClick={() => config() && runConfig(config()!)}
      >
        <svg viewBox="0 0 16 16">
          <path class="fill" d="M4.5 3 L12.5 8 L4.5 13 Z" />
        </svg>
      </button>
      <button
        class="toggle debug-btn"
        disabled={!canDebug(config())}
        title={canDebug(config()) ? t("debug.start", { name: config()!.name }) : t("debug.unsupportedConfig")}
        onClick={() => config() && void startDebug(config()!)}
      >
        <svg viewBox="0 0 16 16">
          <ellipse cx="8" cy="9" rx="3.5" ry="4.5" />
          <path d="M8 4.5 V13.5 M4.5 9 H2 M11.5 9 H14 M5 5.5 L3 3.5 M11 5.5 L13 3.5 M5 12.5 L3 14 M11 12.5 L13 14" />
        </svg>
      </button>
      <Show when={isDebugging()}>
        <button class="toggle stop-btn" title={t("debug.actions.stop")} onClick={() => void stopDebug()}>
          <svg viewBox="0 0 16 16">
            <rect class="fill" x="4" y="4" width="8" height="8" rx="1" />
          </svg>
        </button>
      </Show>
      <Show when={config() && running[config()!.id]}>
        <button class="toggle stop-btn" title={t("run.stop")} onClick={() => stopConfig(config()!.id)}>
          <svg viewBox="0 0 16 16">
            <rect class="fill" x="4" y="4" width="8" height="8" rx="1" />
          </svg>
        </button>
      </Show>
      <Show when={runEditorOpen()}>
        <RunConfigsDialog />
      </Show>
    </span>
  );
}

const empty = (): RunConfig => ({ id: "", name: "", command: "", cwd: "", env: {}, kind: "saved" });
const envText = (env: Record<string, string>) =>
  Object.entries(env)
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
const parseEnv = (text: string) =>
  Object.fromEntries(
    text
      .split("\n")
      .map((l) => l.trim())
      .filter((l) => l.includes("="))
      .map((l) => [l.slice(0, l.indexOf("=")).trim(), l.slice(l.indexOf("=") + 1)]),
  );

/** Édition des configurations enregistrées (`.ideuh/run.toml`) ; une détection s'y copie. */
function RunConfigsDialog() {
  const [list, setList] = createStore<RunConfig[]>(runConfigs.saved.map((c) => ({ ...c, env: { ...c.env } })));
  const [current, setCurrent] = createSignal(0);
  const close = () => setRunEditorOpen(false);
  const add = (from?: RunConfig) => {
    const base = from ? { ...from, env: { ...from.env } } : empty();
    setList(list.length, { ...base, id: `saved-${Date.now()}`, kind: "saved", name: base.name || t("run.newName") });
    setCurrent(list.length - 1);
  };
  const save = async () => {
    try {
      await saveRunConfigs(list.filter((c) => c.name.trim() && c.command.trim()));
      close();
    } catch (e) {
      reportError(e);
    }
  };
  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div class="modal run-dialog">
        <header class="modal-header">
          <span>{t("run.dialogTitle")}</span>
          <button class="icon-btn" onClick={close}>
            <Close />
          </button>
        </header>
        <div class="run-dialog-body">
          <div class="run-dialog-list">
            <Index each={list}>
              {(c, i) => (
                <div class="menu-item" classList={{ active: current() === i }} onClick={() => setCurrent(i)}>
                  <span>{c().name || t("run.newName")}</span>
                  <button
                    class="icon-btn"
                    title={t("common.actions.delete")}
                    onClick={(e) => {
                      e.stopPropagation();
                      setList((l) => l.filter((_, j) => j !== i));
                      setCurrent(Math.max(0, current() - (current() >= i ? 1 : 0)));
                    }}
                  >
                    <Close />
                  </button>
                </div>
              )}
            </Index>
            <button onClick={() => add()}>{t("run.add")}</button>
            <select
              value=""
              onChange={(e) => {
                const c = runConfigs.detected.find((d) => d.id === e.currentTarget.value);
                if (c) add(c);
                e.currentTarget.value = "";
              }}
            >
              <option value="">{t("run.copyDetected")}</option>
              <For each={runConfigs.detected}>{(c) => <option value={c.id}>{c.name}</option>}</For>
            </select>
          </div>
          <Show when={list[current()]} fallback={<div class="tree-dim run-dialog-empty">{t("run.emptyHint")}</div>}>
            {(c) => (
              <div class="run-dialog-form">
                <label class="task-field">
                  <span>{t("run.fields.name")}</span>
                  <input value={c().name} onInput={(e) => setList(current(), "name", e.currentTarget.value)} />
                </label>
                <label class="task-field">
                  <span>{t("run.fields.command")}</span>
                  <input
                    class="mono"
                    value={c().command}
                    placeholder="npm run dev -- --port 4000"
                    onInput={(e) => setList(current(), "command", e.currentTarget.value)}
                  />
                </label>
                <label class="task-field">
                  <span>{t("run.fields.cwd")}</span>
                  <input
                    class="mono"
                    value={c().cwd}
                    placeholder={t("run.fields.cwdPlaceholder")}
                    onInput={(e) => setList(current(), "cwd", e.currentTarget.value)}
                  />
                </label>
                <label class="task-field">
                  <span>{t("run.fields.env")}</span>
                  <textarea
                    class="mono"
                    rows={4}
                    placeholder="RUST_LOG=debug"
                    value={envText(c().env)}
                    onChange={(e) => setList(current(), "env", parseEnv(e.currentTarget.value))}
                  />
                </label>
              </div>
            )}
          </Show>
        </div>
        <footer class="modal-footer">
          <span class="tree-dim">{t("run.fileHint")}</span>
          <span class="spacer" />
          <button onClick={close}>{t("common.actions.cancel")}</button>
          <button class="primary" onClick={() => void save()}>
            {t("common.actions.save")}
          </button>
        </footer>
      </div>
    </div>
  );
}
