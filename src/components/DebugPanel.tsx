import { createEffect, createSignal, For, on, Show } from "solid-js";
import { basename } from "../lib/api";
import { clearBreakpoints, breakpoints, toggleBreakpoint } from "../lib/debug/breakpoints";
import {
  collapseVariables,
  continueRun,
  debug,
  evaluate,
  expandVariables,
  pause,
  restartDebug,
  selectFrame,
  stepIn,
  stepOut,
  stepOver,
  stopDebug,
  type Variable,
} from "../lib/debug/session";
import { t } from "../lib/i18n";
import { openAt } from "../lib/tabs";
import { state } from "../lib/store";
import { ChevronDown, ChevronRight, Close, Pause, Play, Refresh, StepInto, StepOut, StepOver, Stop } from "./Icon";

/** Barre du panneau Débogage : continuer / pause, pas à pas, relancer, arrêter. */
export function DebugActions() {
  const stopped = () => debug.status === "stopped";
  const live = () => debug.status === "running" || stopped();
  return (
    <span class="bar-actions debug-actions">
      <Show
        when={stopped()}
        fallback={
          <button class="icon-btn" disabled={!live()} title={t("debug.actions.pause")} onClick={pause}>
            <Pause />
          </button>
        }
      >
        <button class="icon-btn debug-continue" title={t("debug.actions.continue")} onClick={continueRun}>
          <Play />
        </button>
      </Show>
      <button class="icon-btn" disabled={!stopped()} title={t("debug.actions.stepOver")} onClick={stepOver}>
        <StepOver />
      </button>
      <button class="icon-btn" disabled={!stopped()} title={t("debug.actions.stepIn")} onClick={stepIn}>
        <StepInto />
      </button>
      <button class="icon-btn" disabled={!stopped()} title={t("debug.actions.stepOut")} onClick={stepOut}>
        <StepOut />
      </button>
      <button
        class="icon-btn"
        disabled={debug.status === "idle"}
        title={t("debug.actions.restart")}
        onClick={() => void restartDebug()}
      >
        <Refresh />
      </button>
      <button
        class="icon-btn debug-stop"
        disabled={debug.status === "idle"}
        title={t("debug.actions.stop")}
        onClick={() => void stopDebug()}
      >
        <Stop />
      </button>
    </span>
  );
}

/** Une variable, dépliable si elle a des enfants (structures, tableaux…). */
function VariableRow(props: { v: Variable; depth: number }) {
  const open = () => !!debug.children[props.v.variablesReference];
  return (
    <>
      <div
        class="debug-var"
        style={{ "padding-left": `${8 + props.depth * 14}px` }}
        onClick={() =>
          props.v.variablesReference &&
          (open() ? collapseVariables(props.v.variablesReference) : void expandVariables(props.v.variablesReference))
        }
        title={props.v.type}
      >
        <span class="tree-chevron">
          <Show when={props.v.variablesReference}>
            {open() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          </Show>
        </span>
        <span class="debug-var-name">{props.v.name}</span>
        <span class="debug-var-value">{props.v.value}</span>
      </div>
      <Show when={open()}>
        <For each={debug.children[props.v.variablesReference]}>
          {(c) => <VariableRow v={c} depth={props.depth + 1} />}
        </For>
      </Show>
    </>
  );
}

/** Points d'arrêt du projet, regroupés par fichier. */
function BreakpointList() {
  const root = () => state.project?.root ?? "";
  const entries = () =>
    Object.entries(breakpoints).flatMap(([path, lines]) => (lines ?? []).map((line) => ({ path, line })));
  return (
    <div class="debug-section">
      <div class="debug-title">
        {t("debug.breakpoints")}
        <Show when={entries().length}>
          <button class="link-btn" onClick={clearBreakpoints}>
            {t("debug.clearBreakpoints")}
          </button>
        </Show>
      </div>
      <For each={entries()} fallback={<div class="tree-dim debug-empty">{t("debug.noBreakpoints")}</div>}>
        {(b) => (
          <div
            class="debug-frame"
            onClick={() =>
              openAt(b.path, { startLineNumber: b.line, startColumn: 1, endLineNumber: b.line, endColumn: 1 })
            }
            title={b.path.startsWith(root()) ? b.path.slice(root().length + 1) : b.path}
          >
            <span class="breakpoint-dot" />
            <span>
              {basename(b.path)}:{b.line}
            </span>
            <button
              class="icon-btn"
              title={t("common.actions.delete")}
              onClick={(e) => {
                e.stopPropagation();
                toggleBreakpoint(b.path, b.line);
              }}
            >
              <Close size={12} />
            </button>
          </div>
        )}
      </For>
    </div>
  );
}

/**
 * Panneau Débogage : pile d'appels et variables du cadre choisi, points d'arrêt, console
 * (sortie du programme, évaluation d'expressions quand il est arrêté).
 */
export function DebugBody() {
  const [input, setInput] = createSignal("");
  const [history, setHistory] = createSignal<string[]>([]);
  let consoleEl!: HTMLDivElement;
  createEffect(
    on(
      () => debug.console.length,
      () => requestAnimationFrame(() => consoleEl && (consoleEl.scrollTop = consoleEl.scrollHeight)),
    ),
  );
  return (
    <div class="debug-panel">
      <div class="debug-side">
        <div class="debug-status">
          <Show when={debug.status !== "idle"} fallback={<span class="tree-dim">{t("debug.idleHint")}</span>}>
            <strong>{debug.name}</strong>
            <span class={`debug-badge status-${debug.status}`}>
              {debug.status === "starting"
                ? debug.phase || t("debug.status.starting")
                : t(`debug.status.${debug.status}`)}
            </span>
          </Show>
        </div>
        <div class="debug-section">
          <div class="debug-title">{t("debug.callStack")}</div>
          <For each={debug.frames} fallback={<div class="tree-dim debug-empty">{t("debug.noFrames")}</div>}>
            {(f) => (
              <div
                class="debug-frame"
                classList={{ active: debug.frameId === f.id, external: !f.path }}
                onClick={() => void selectFrame(f)}
              >
                <span class="debug-frame-name">{f.name}</span>
                <span class="tree-dim">{f.path ? `${basename(f.path)}:${f.line}` : ""}</span>
              </div>
            )}
          </For>
        </div>
        <BreakpointList />
      </div>
      <div class="debug-side debug-vars-col">
        <div class="debug-title">{t("debug.variables")}</div>
        <div class="debug-section">
          <For each={debug.scopes}>
            {(s) => (
              <>
                <div
                  class="debug-title clickable"
                  onClick={() =>
                    debug.children[s.variablesReference]
                      ? collapseVariables(s.variablesReference)
                      : void expandVariables(s.variablesReference)
                  }
                >
                  {debug.children[s.variablesReference] ? <ChevronDown size={12} /> : <ChevronRight size={12} />}{" "}
                  {s.name}
                </div>
                <For each={debug.children[s.variablesReference]}>{(v) => <VariableRow v={v} depth={0} />}</For>
              </>
            )}
          </For>
        </div>
      </div>
      <div class="debug-console">
        <div class="debug-console-lines" ref={consoleEl}>
          <For each={debug.console}>{(l) => <div class={`debug-line ${l.kind}`}>{l.text}</div>}</For>
        </div>
        <input
          class="debug-console-input mono"
          placeholder={debug.status === "stopped" ? t("debug.evalPlaceholder") : t("debug.evalWhenStopped")}
          value={input()}
          onInput={(e) => setInput(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && input().trim()) {
              setHistory([...history(), input()]);
              void evaluate(input());
              setInput("");
            } else if (e.key === "ArrowUp" && history().length) {
              setInput(history()[history().length - 1]);
            }
          }}
        />
      </div>
    </div>
  );
}
