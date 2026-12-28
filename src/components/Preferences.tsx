import { createEffect, createResource, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js";
import { createStore } from "solid-js/store";
import {
  DEFAULT_BYPASS_ARGS,
  DEFAULT_COMMIT_PROMPT,
  saveSettings,
  type ReviewMode,
  type Settings,
  settings,
  settingsPath,
  validMemoryMax,
} from "../lib/settings";
import { api, CLAUDE_MODELS } from "../lib/api";
import { refusedAssistants } from "../lib/assistants";
import { isWindows } from "../lib/platform";
import {
  DEFAULT_HANDOFF_TIMEOUT_MIN,
  HANDOFF_TIMEOUT_MAX,
  HANDOFF_TIMEOUT_MIN,
  clampHandoffTimeout,
} from "../lib/handoff";
import { invoke } from "@tauri-apps/api/core";
import { loadPlugins, pluginErrors, plugins } from "../lib/plugins/host";
import {
  capturingKeys,
  comboOf,
  conflicts,
  KEY_COMMANDS,
  keymap,
  setCapturingKeys,
  type CommandId,
} from "../lib/keymap";
import { t } from "../lib/i18n";
import { notify, reportError, shortcutLabel, state } from "../lib/store";
import { openFile } from "../lib/tabs";
import { editGates } from "../lib/tasks";
import LanguagesSection from "./LanguagesSection";
import { Close } from "./Icon";
import FolderOpenSvg from "lucide-solid/icons/folder-open";
import PuzzleSvg from "lucide-solid/icons/puzzle";
import ExecutorSelect from "./ExecutorSelect";

/** Rôles dont l'assistant se choisit (Préférences > Assistants). */
const ASSISTANT_ROLES = ["conversations", "tasks", "planner", "agents", "review", "commit"] as const;
import ChoiceField from "./ChoiceField";

const [open, setOpen] = createSignal(false);
const [initialSection, setInitialSection] = createSignal("appearance");
export const openPreferences = (section = "appearance") => {
  setInitialSection(section);
  setOpen(true);
};

function Row(props: { label: string; hint?: string; children: JSX.Element }) {
  return (
    <label class="pref-row">
      <span class="pref-label">
        {props.label}
        <Show when={props.hint}>
          <span class="pref-hint">{props.hint}</span>
        </Show>
      </span>
      {props.children}
    </label>
  );
}

/** Une valeur par ligne, lignes vides ignorées. */
const toLines = (v: string) =>
  v
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/**
 * Liste éditée une entrée par ligne. La valeur n'est réécrite dans le champ que si elle
 * diffère vraiment de ce qui est tapé : sinon la ligne vide qu'on vient d'ouvrir disparaîtrait.
 */
function LinesField(props: { rows: number; placeholder?: string; value: string[]; onChange: (v: string[]) => void }) {
  let el!: HTMLTextAreaElement;
  createEffect(() => {
    const v = props.value;
    if (JSON.stringify(toLines(el.value)) !== JSON.stringify(v)) el.value = v.join("\n");
  });
  return (
    <textarea
      ref={el}
      rows={props.rows}
      placeholder={props.placeholder}
      onInput={(e) => props.onChange(toLines(e.currentTarget.value))}
    />
  );
}

/** Plugin Claude Code intégré d'IDEuh : commandes, interrupteur, documents de passation. */
function ClaudePluginSection(props: { enabled: boolean; onToggle: (on: boolean) => void }) {
  const root = () => state.project?.root;
  const [info, { refetch }] = createResource(root, (r) => api.claudePluginInfo(r));
  // Lire la ressource en erreur lèverait l'erreur dans le rendu : on lit `undefined` à la place.
  const data = () => (info.error ? undefined : info());
  const [paths, setPaths] = createStore({ handoff: "", decisions: "" });
  createEffect(() => {
    const p = data()?.paths;
    if (p) setPaths({ ...p });
  });
  const savePaths = () => {
    const r = root();
    if (!r) return;
    void api
      .handoffPathsSave(r, { ...paths })
      .then((saved) => setPaths({ ...saved }))
      .catch((e) => {
        reportError(e);
        void refetch();
      });
  };
  return (
    <div class="plugins-section">
      <h4 class="pref-subtitle">
        <PuzzleSvg size={14} strokeWidth={2} class="icon" aria-hidden="true" /> {t("plugins.claude.title")}
      </h4>
      <p class="pref-hint">{t("plugins.claude.intro")}</p>
      <div class="pref-row">
        <span class="pref-label">
          {data()?.name ?? "ideuh"}
          <span class="pref-hint">{data()?.description ?? t("plugins.claude.description")}</span>
          <span class="pref-hint">{t("plugins.claude.newSessions")}</span>
        </span>
        <input type="checkbox" checked={props.enabled} onChange={(e) => props.onToggle(e.currentTarget.checked)} />
      </div>
      <Show when={info.error}>
        <p class="keys-clash">{t("plugins.claude.loadError", { error: String(info.error) })}</p>
      </Show>
      <Show when={data()} fallback={!info.error && <p class="tree-dim">{t("plugins.claude.noProject")}</p>}>
        {(i) => (
          <>
            <div class="pref-block">
              <span class="pref-label">{t("plugins.claude.commands")}</span>
              <For each={i().commands}>
                {(c) => (
                  <div class="pref-hint">
                    <code>/{c.name}</code> {c.description}
                  </div>
                )}
              </For>
            </div>
            <div class="pref-block">
              <span class="pref-label">
                {t("plugins.claude.paths")}
                <span class="pref-hint">{t("plugins.claude.pathsHint")}</span>
              </span>
              <label class="pref-row">
                <span class="pref-label">{t("plugins.claude.handoffDoc")}</span>
                <input
                  type="text"
                  value={paths.handoff}
                  onInput={(e) => setPaths("handoff", e.currentTarget.value)}
                  onChange={savePaths}
                />
              </label>
              <label class="pref-row">
                <span class="pref-label">{t("plugins.claude.decisionsDoc")}</span>
                <input
                  type="text"
                  value={paths.decisions}
                  onInput={(e) => setPaths("decisions", e.currentTarget.value)}
                  onChange={savePaths}
                />
              </label>
            </div>
            <Show when={i().dir}>
              <div class="pref-block">
                <button onClick={() => void api.claudePluginReveal(root()!).catch(reportError)}>
                  <FolderOpenSvg size={14} strokeWidth={2} class="icon" aria-hidden="true" />{" "}
                  {t("plugins.claude.openDir")}
                </button>{" "}
                <span class="pref-hint">{i().dir}</span>
              </div>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}

/** Extensions installées : activer / désactiver, permissions, erreurs ; exemple et dossier. */
function PluginsSection(props: {
  disabled: string[];
  claudeEnabled: boolean;
  onChange: (disabled: string[]) => void;
  onClaudeToggle: (on: boolean) => void;
}) {
  const [location] = createResource(() => invoke<string>("plugins_location"));
  void loadPlugins();
  const toggle = (id: string, on: boolean) =>
    props.onChange(on ? props.disabled.filter((d) => d !== id) : [...props.disabled, id]);
  return (
    <div class="plugins-section">
      <p class="pref-hint">{t("prefs.plugins.intro", { dir: location() ?? "…" })}</p>
      <p class="pref-hint">{t("prefs.plugins.security")}</p>
      <For each={plugins()} fallback={<p class="tree-dim">{t("plugins.none")}</p>}>
        {(p) => (
          <div class="pref-row">
            <span class="pref-label">
              {p.manifest?.name ?? p.id}
              <Show when={p.manifest?.version}>
                <span class="tree-dim"> {p.manifest!.version}</span>
              </Show>
              <Show when={p.builtin}>
                <span class="tree-dim"> · {t("plugins.builtin")}</span>
              </Show>
              <span class="pref-hint">
                {p.error ?? p.manifest?.description}
                <Show when={p.manifest?.permissions.length}>
                  {" · "}
                  {t("prefs.plugins.permissions", { list: p.manifest!.permissions.join(", ") })}
                </Show>
              </span>
              <Show when={pluginErrors[p.id]}>
                <span class="pref-hint keys-clash">{pluginErrors[p.id]}</span>
              </Show>
            </span>
            <input
              type="checkbox"
              disabled={!p.manifest}
              checked={!props.disabled.includes(p.id)}
              onChange={(e) => toggle(p.id, e.currentTarget.checked)}
            />
          </div>
        )}
      </For>
      <div class="pref-block">
        <button
          onClick={() =>
            void invoke("plugin_create_sample")
              .then(() => loadPlugins())
              .catch(reportError)
          }
        >
          {t("plugins.createSample")}
        </button>{" "}
        <button onClick={() => void loadPlugins()}>{t("plugins.reload")}</button>
      </div>
      <ClaudePluginSection enabled={props.claudeEnabled} onToggle={props.onClaudeToggle} />
    </div>
  );
}

/** Raccourcis : combinaisons de chaque commande, saisies au clavier, conflits signalés. */
function KeysSection(props: { keys: Record<string, string>; onChange: (keys: Record<string, string>) => void }) {
  const [capturing, setCapturing] = createSignal<CommandId | null>(null);
  const map = () => keymap(props.keys);
  const clashes = () => conflicts(map());
  const set = (id: CommandId, value: string | undefined) => {
    const next = { ...props.keys };
    if (value === undefined) delete next[id];
    else next[id] = value;
    props.onChange(next);
  };
  const onKey = (e: KeyboardEvent) => {
    const id = capturing();
    if (!id) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.shiftKey) return stop();
    const combo = comboOf(e);
    if (!combo) return;
    const defaults = KEY_COMMANDS.find((c) => c.id === id)!.defaults;
    set(id, defaults.length === 1 && defaults[0] === combo ? undefined : combo);
    stop();
  };
  const start = (id: CommandId) => {
    setCapturing(id);
    setCapturingKeys(true);
  };
  const stop = () => {
    setCapturing(null);
    setCapturingKeys(false);
  };
  onMount(() => window.addEventListener("keydown", onKey, true));
  onCleanup(() => {
    window.removeEventListener("keydown", onKey, true);
    setCapturingKeys(false);
  });
  return (
    <div class="keys-section">
      <p class="pref-hint">{t("prefs.keys.intro")}</p>
      <For each={KEY_COMMANDS}>
        {(c) => {
          const combos = () => map()[c.id];
          const clash = () =>
            combos()
              .flatMap((k) => (clashes().get(k) ?? []).filter((o) => o !== c.id))
              .map((o) => t(`prefs.keys.cmd.${o}`));
          return (
            <div class="pref-row keys-row">
              <span class="pref-label">
                {t(`prefs.keys.cmd.${c.id}`)}
                <Show when={clash().length}>
                  <span class="pref-hint keys-clash">{t("prefs.keys.conflict", { other: clash().join(", ") })}</span>
                </Show>
              </span>
              <span class="keys-combos">
                <Show when={capturing() !== c.id} fallback={<span class="keys-capture">{t("prefs.keys.press")}</span>}>
                  <Show when={combos().length} fallback={<span class="tree-dim">{t("prefs.keys.disabled")}</span>}>
                    <For each={combos()}>{(k) => <kbd>{shortcutLabel(k)}</kbd>}</For>
                  </Show>
                </Show>
              </span>
              <span class="keys-actions">
                <button onClick={() => (capturing() === c.id ? stop() : start(c.id))}>
                  {capturing() === c.id ? t("common.actions.cancel") : t("prefs.keys.change")}
                </button>
                <Show when={props.keys[c.id] !== undefined}>
                  <button onClick={() => set(c.id, undefined)}>{t("prefs.keys.reset")}</button>
                </Show>
                <Show when={combos().length}>
                  <button onClick={() => set(c.id, "")}>{t("prefs.keys.disable")}</button>
                </Show>
              </span>
            </div>
          );
        }}
      </For>
    </div>
  );
}

function PreferencesDialog() {
  // Brouillon : rien n'est appliqué avant « Enregistrer ».
  const [draft, setDraft] = createStore<Settings>(JSON.parse(JSON.stringify(settings)));
  const [section, setSection] = createSignal(initialSection());
  // Police embarquée d'abord, puis les polices à chasse fixe de la machine.
  const [fonts] = createResource(async () => [
    "JetBrains Mono Variable",
    ...(await api.monospaceFonts().catch(() => [] as string[])),
  ]);

  const commandPreview = (bypass: boolean) =>
    ["claude", "--session-id <id>", ...draft.claude.args, ...(bypass ? draft.claude.bypassArgs : [])].join(" ");

  const num = (v: string, fallback: number) => {
    const n = parseInt(v, 10);
    return Number.isFinite(n) && n > 0 ? n : fallback;
  };

  async function save() {
    try {
      await saveSettings(JSON.parse(JSON.stringify(draft)));
      setOpen(false);
    } catch (e) {
      reportError(e);
    }
  }

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !capturingKeys()) setOpen(false);
  };
  onMount(() => window.addEventListener("keydown", onKey));
  onCleanup(() => window.removeEventListener("keydown", onKey));

  const sections = [
    "appearance",
    "editor",
    "terminal",
    "assistants",
    "claude",
    "security",
    "git",
    "tasks",
    "notifications",
    "files",
    "keys",
    "plugins",
    "languages",
  ] as const;

  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
      <div class="modal prefs">
        <header class="modal-header">
          <span>{t("prefs.title")}</span>
          <button class="icon-btn" onClick={() => setOpen(false)} title={t("prefs.closeHint")}>
            <Close />
          </button>
        </header>
        <div class="prefs-body">
          <nav class="prefs-nav">
            <For each={sections}>
              {(id) => (
                <div class="prefs-nav-item" classList={{ active: section() === id }} onClick={() => setSection(id)}>
                  {t(`prefs.sections.${id}`)}
                </div>
              )}
            </For>
          </nav>
          <div class="prefs-content">
            <Show when={section() === "appearance"}>
              <Row label={t("prefs.appearance.theme")}>
                <select
                  value={draft.appearance.theme}
                  onChange={(e) =>
                    setDraft("appearance", "theme", e.currentTarget.value as Settings["appearance"]["theme"])
                  }
                >
                  <option value="dark">{t("prefs.appearance.themeDark")}</option>
                  <option value="light">{t("prefs.appearance.themeLight")}</option>
                  <option value="system">{t("prefs.appearance.themeSystem")}</option>
                </select>
              </Row>
              <Row label={t("prefs.appearance.language")} hint={t("prefs.appearance.languageHint")}>
                <select
                  value={draft.appearance.language}
                  onChange={(e) =>
                    setDraft("appearance", "language", e.currentTarget.value as Settings["appearance"]["language"])
                  }
                >
                  <option value="auto">{t("common.languages.auto")}</option>
                  <option value="fr">{t("common.languages.fr")}</option>
                  <option value="en">{t("common.languages.en")}</option>
                </select>
              </Row>
              <Row label={t("prefs.appearance.uiFontSize")}>
                <input
                  type="number"
                  min="10"
                  max="20"
                  value={draft.appearance.uiFontSize}
                  onInput={(e) => setDraft("appearance", "uiFontSize", num(e.currentTarget.value, 13))}
                />
              </Row>
              <Row label={t("prefs.appearance.showCosts")} hint={t("prefs.appearance.showCostsHint")}>
                <input
                  type="checkbox"
                  checked={draft.appearance.showCosts}
                  onChange={(e) => setDraft("appearance", "showCosts", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.appearance.showSystem")} hint={t("prefs.appearance.showSystemHint")}>
                <input
                  type="checkbox"
                  checked={draft.appearance.showSystem}
                  onChange={(e) => setDraft("appearance", "showSystem", e.currentTarget.checked)}
                />
              </Row>
            </Show>

            <Show when={section() === "editor"}>
              <Row label={t("prefs.editor.fontFamily")}>
                <ChoiceField
                  value={draft.editor.fontFamily}
                  options={fonts() ?? []}
                  onChange={(v) => setDraft("editor", "fontFamily", v)}
                />
              </Row>
              <Row label={t("prefs.editor.fontSize")}>
                <input
                  type="number"
                  min="8"
                  max="32"
                  value={draft.editor.fontSize}
                  onInput={(e) => setDraft("editor", "fontSize", num(e.currentTarget.value, 13))}
                />
              </Row>
              <Row label={t("prefs.editor.lineHeight")} hint={t("prefs.editor.lineHeightHint")}>
                <input
                  type="number"
                  min="10"
                  max="48"
                  value={draft.editor.lineHeight}
                  onInput={(e) => setDraft("editor", "lineHeight", num(e.currentTarget.value, 20))}
                />
              </Row>
              <Row label={t("prefs.editor.tabSize")} hint={t("prefs.editor.tabSizeHint")}>
                <input
                  type="number"
                  min="1"
                  max="8"
                  value={draft.editor.tabSize}
                  onInput={(e) => setDraft("editor", "tabSize", num(e.currentTarget.value, 4))}
                />
              </Row>
              <Row label={t("prefs.editor.wordWrap")}>
                <input
                  type="checkbox"
                  checked={draft.editor.wordWrap}
                  onChange={(e) => setDraft("editor", "wordWrap", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.editor.minimap")}>
                <input
                  type="checkbox"
                  checked={draft.editor.minimap}
                  onChange={(e) => setDraft("editor", "minimap", e.currentTarget.checked)}
                />
              </Row>
            </Show>

            <Show when={section() === "terminal"}>
              <Row label={t("prefs.terminal.fontSize")}>
                <input
                  type="number"
                  min="8"
                  max="32"
                  value={draft.terminal.fontSize}
                  onInput={(e) => setDraft("terminal", "fontSize", num(e.currentTarget.value, 13))}
                />
              </Row>
              <Row label={t("prefs.terminal.shell")} hint={t("prefs.terminal.shellHint")}>
                <input
                  type="text"
                  placeholder="/bin/zsh"
                  value={draft.terminal.shell}
                  onInput={(e) => setDraft("terminal", "shell", e.currentTarget.value)}
                />
              </Row>
              <Row label={t("prefs.terminal.scrollback")} hint={t("prefs.terminal.scrollbackHint")}>
                <input
                  type="number"
                  min="1000"
                  step="1000"
                  value={draft.terminal.scrollback}
                  onInput={(e) => setDraft("terminal", "scrollback", num(e.currentTarget.value, 10000))}
                />
              </Row>
              <Row label={t("prefs.terminal.webgl")} hint={t("prefs.terminal.webglHint")}>
                <input
                  type="checkbox"
                  checked={draft.terminal.webglRenderer}
                  onChange={(e) => setDraft("terminal", "webglRenderer", e.currentTarget.checked)}
                />
              </Row>
            </Show>

            <Show when={section() === "assistants"}>
              <div class="pref-block assistants-all">
                <span>{t("prefs.assistants.all")}</span>
                <For each={["claude", "codex"] as const}>
                  {(x) => (
                    <button onClick={() => ASSISTANT_ROLES.forEach((role) => setDraft("assistants", role, x))}>
                      {t(`orchestrator.executor.${x}`)}
                    </button>
                  )}
                </For>
              </div>
              <For each={ASSISTANT_ROLES}>
                {(role) => (
                  <Row label={t(`prefs.assistants.${role}`)} hint={t(`prefs.assistants.${role}Hint`)}>
                    <ExecutorSelect
                      value={draft.assistants[role]}
                      noLocal={role === "conversations" || role === "tasks"}
                      onChange={(v) => setDraft("assistants", role, v)}
                    />
                  </Row>
                )}
              </For>
              <For each={refusedAssistants()}>
                {(a) => (
                  <div class="pref-block">
                    <span class="pref-hint keys-clash">
                      {t("prefs.assistants.refused", { name: a.name, error: a.problem ?? "" })}
                    </span>
                  </div>
                )}
              </For>
              <Row label={t("prefs.assistants.escalation")} hint={t("prefs.assistants.escalationHint")}>
                <input
                  type="checkbox"
                  checked={draft.assistants.escalation}
                  onChange={(e) => setDraft("assistants", "escalation", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.assistants.repairsPerRung")} hint={t("prefs.assistants.repairsPerRungHint")}>
                <input
                  type="number"
                  min="0"
                  max="5"
                  value={draft.assistants.repairsPerRung}
                  onInput={(e) =>
                    setDraft(
                      "assistants",
                      "repairsPerRung",
                      Math.max(0, Math.min(5, parseInt(e.currentTarget.value, 10) || 0)),
                    )
                  }
                />
              </Row>
              <Row label={t("prefs.assistants.correctionRungs")} hint={t("prefs.assistants.correctionRungsHint")}>
                <div class="ladder-row">
                  <For each={draft.assistants.correctionRungs}>
                    {(rung, i) => (
                      <label class="ladder-confirm">
                        {t("prefs.assistants.correctionRank", { n: i() + 1 })}
                        <select
                          value={rung}
                          onChange={(e) =>
                            setDraft("assistants", "correctionRungs", i(), parseInt(e.currentTarget.value, 10))
                          }
                        >
                          {/* Indice commun aux deux échelles : chaque option montre les deux modèles. */}
                          <For
                            each={Array.from(
                              {
                                length: Math.min(
                                  draft.assistants.claudeLadder.length,
                                  draft.assistants.codexLadder.length,
                                ),
                              },
                              (_, j) => j,
                            )}
                          >
                            {(j) => {
                              const label = (r: { model: string; effort: string }) =>
                                `${r.model}${r.effort ? ` · ${r.effort}` : ""}`;
                              return (
                                <option value={j}>
                                  {j + 1} · Claude {label(draft.assistants.claudeLadder[j])} / Codex{" "}
                                  {label(draft.assistants.codexLadder[j])}
                                </option>
                              );
                            }}
                          </For>
                        </select>
                      </label>
                    )}
                  </For>
                  <button
                    class="link-btn"
                    onClick={() =>
                      setDraft("assistants", "correctionRungs", (list) => [...list, list[list.length - 1] ?? 0])
                    }
                  >
                    {t("prefs.assistants.addCorrectionRank")}
                  </button>
                  <Show when={draft.assistants.correctionRungs.length > 1}>
                    <button
                      class="icon-btn"
                      title={t("common.actions.delete")}
                      onClick={() => setDraft("assistants", "correctionRungs", (list) => list.slice(0, -1))}
                    >
                      <Close />
                    </button>
                  </Show>
                </div>
              </Row>
              <For each={["claudeLadder", "codexLadder"] as const}>
                {(key) => (
                  <div class="pref-block ladder">
                    <div class="ladder-head">{t(`prefs.assistants.${key}`)}</div>
                    <For each={draft.assistants[key]}>
                      {(rung, i) => (
                        <div class="ladder-row">
                          <span class="tree-dim">{i() + 1}</span>
                          <input
                            class="mono"
                            value={rung.model}
                            placeholder={t("prefs.assistants.rungModel")}
                            onInput={(e) => setDraft("assistants", key, i(), "model", e.currentTarget.value)}
                          />
                          <input
                            class="mono ladder-effort"
                            value={rung.effort}
                            placeholder={t("prefs.assistants.rungEffort")}
                            onInput={(e) => setDraft("assistants", key, i(), "effort", e.currentTarget.value)}
                          />
                          <label class="ladder-confirm" title={t("prefs.assistants.rungConfirmHint")}>
                            <input
                              type="checkbox"
                              checked={rung.confirm}
                              onChange={(e) => setDraft("assistants", key, i(), "confirm", e.currentTarget.checked)}
                            />
                            {t("prefs.assistants.rungConfirm")}
                          </label>
                          <button
                            class="icon-btn"
                            title={t("common.actions.delete")}
                            onClick={() => setDraft("assistants", key, (list) => list.filter((_, j) => j !== i()))}
                          >
                            <Close />
                          </button>
                        </div>
                      )}
                    </For>
                    <button
                      class="link-btn"
                      onClick={() =>
                        setDraft("assistants", key, (list) => [...list, { model: "", effort: "", confirm: false }])
                      }
                    >
                      {t("prefs.assistants.addRung")}
                    </button>
                  </div>
                )}
              </For>
              <Row label={t("prefs.assistants.codexModel")} hint={t("prefs.assistants.codexModelHint")}>
                <input
                  type="text"
                  class="mono"
                  value={draft.assistants.codexModel}
                  placeholder={t("prefs.assistants.codexModelDefault")}
                  onInput={(e) => setDraft("assistants", "codexModel", e.currentTarget.value)}
                />
              </Row>
              <Row label={t("prefs.tasks.codexBinary")} hint={t("prefs.tasks.codexBinaryHint")}>
                <input
                  type="text"
                  class="mono"
                  value={draft.tasks.codexBinary}
                  placeholder={t("prefs.tasks.codexBinaryAuto")}
                  onInput={(e) => setDraft("tasks", "codexBinary", e.currentTarget.value)}
                />
              </Row>
            </Show>

            <Show when={section() === "claude"}>
              <Row label={t("prefs.claude.mcp")} hint={t("prefs.claude.mcpHint")}>
                <button
                  onClick={() =>
                    void api.mcpInstall().then(
                      (cmd) => notify(t("prefs.claude.mcpInstalled", { cmd }), "info"),
                      (e) => notify(String(e)),
                    )
                  }
                >
                  {t("prefs.claude.mcpInstall")}
                </button>
              </Row>
              <Row label={t("prefs.claude.trustProjects")} hint={t("prefs.claude.trustProjectsHint")}>
                <input
                  type="checkbox"
                  checked={draft.claude.trustProjects}
                  onChange={(e) => setDraft("claude", "trustProjects", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.claude.binary")} hint={t("prefs.claude.binaryHint")}>
                <input
                  type="text"
                  placeholder="~/.local/bin/claude"
                  value={draft.claude.binary}
                  onInput={(e) => setDraft("claude", "binary", e.currentTarget.value)}
                />
              </Row>
              <Row label={t("prefs.claude.args")} hint={t("prefs.claude.argsHint")}>
                <LinesField
                  rows={4}
                  placeholder={"--model sonnet\n--effort high"}
                  value={draft.claude.args}
                  onChange={(v) => setDraft("claude", "args", v)}
                />
              </Row>
              <Row label={t("prefs.claude.bypassArgs")} hint={t("prefs.claude.bypassArgsHint")}>
                <LinesField
                  rows={3}
                  value={draft.claude.bypassArgs}
                  onChange={(v) => setDraft("claude", "bypassArgs", v)}
                />
              </Row>
              <Row label={t("prefs.claude.handoffTimeout")} hint={t("prefs.claude.handoffTimeoutHint")}>
                <input
                  type="number"
                  min={HANDOFF_TIMEOUT_MIN}
                  max={HANDOFF_TIMEOUT_MAX}
                  value={draft.claude.handoffTimeoutMin}
                  // Borné à la sortie du champ : effacer pour retaper ne ramène pas aussitôt 15.
                  onChange={(e) =>
                    setDraft(
                      "claude",
                      "handoffTimeoutMin",
                      clampHandoffTimeout(num(e.currentTarget.value, DEFAULT_HANDOFF_TIMEOUT_MIN)),
                    )
                  }
                />
              </Row>
              <Row label={t("prefs.claude.contextWindow")} hint={t("prefs.claude.contextWindowHint")}>
                <select
                  value={draft.claude.contextWindow}
                  onChange={(e) =>
                    setDraft("claude", "contextWindow", e.currentTarget.value as Settings["claude"]["contextWindow"])
                  }
                >
                  <option value="auto">{t("prefs.claude.contextWindowAuto")}</option>
                  <option value="200k">200k</option>
                  <option value="1m">1M</option>
                </select>
              </Row>
              <Row label={t("prefs.claude.handoffDocs")}>
                <button class="link-btn" onClick={() => setSection("plugins")}>
                  {t("prefs.claude.handoffDocsOpen")}
                </button>
              </Row>
              <div class="pref-note">
                <code>{commandPreview(false)}</code>
                <code class="bypass">{commandPreview(true)}</code>
                <span>
                  {t("prefs.claude.note")}{" "}
                  <button
                    class="link-btn"
                    disabled={JSON.stringify(draft.claude.bypassArgs) === JSON.stringify(DEFAULT_BYPASS_ARGS)}
                    onClick={() => setDraft("claude", "bypassArgs", [...DEFAULT_BYPASS_ARGS])}
                  >
                    {t("prefs.claude.resetBypass")}
                  </button>
                </span>
              </div>
            </Show>

            <Show when={section() === "security"}>
              <Row label={t("prefs.security.bypass")} hint={t("prefs.security.bypassHint")}>
                <input
                  type="checkbox"
                  checked={draft.security.bypassPermissions}
                  onChange={(e) => setDraft("security", "bypassPermissions", e.currentTarget.checked)}
                />
              </Row>
            </Show>

            <Show when={section() === "git"}>
              <Row label={t("prefs.git.commitModel")} hint={t("prefs.git.commitModelHint")}>
                <ChoiceField
                  value={draft.git.commitModel}
                  options={CLAUDE_MODELS}
                  onChange={(v) => setDraft("git", "commitModel", v)}
                />
              </Row>
              <Row label={t("prefs.git.autoFetch")} hint={t("prefs.git.autoFetchHint")}>
                <input
                  type="number"
                  min="0"
                  value={draft.git.autoFetchMinutes}
                  onInput={(e) =>
                    setDraft("git", "autoFetchMinutes", Math.max(0, parseInt(e.currentTarget.value, 10) || 0))
                  }
                />
              </Row>
              <div class="pref-block">
                <div class="pref-label">
                  {t("prefs.git.prompt")}
                  <span class="pref-hint">{t("prefs.git.promptHint")}</span>
                </div>
                <textarea
                  class="pref-prompt"
                  rows="8"
                  value={draft.git.commitPrompt}
                  onInput={(e) => setDraft("git", "commitPrompt", e.currentTarget.value)}
                />
                <button
                  class="link-btn"
                  disabled={draft.git.commitPrompt === DEFAULT_COMMIT_PROMPT}
                  onClick={() => setDraft("git", "commitPrompt", DEFAULT_COMMIT_PROMPT)}
                >
                  {t("prefs.git.resetPrompt")}
                </button>
              </div>
            </Show>

            <Show when={section() === "plugins"}>
              <PluginsSection
                disabled={draft.plugins.disabled}
                claudeEnabled={draft.plugins.claudeEnabled}
                onChange={(disabled) => setDraft("plugins", "disabled", disabled)}
                onClaudeToggle={(on) => setDraft("plugins", "claudeEnabled", on)}
              />
            </Show>

            <Show when={section() === "keys"}>
              <KeysSection keys={draft.keys} onChange={(keys) => setDraft("keys", keys)} />
            </Show>

            <Show when={section() === "tasks"}>
              <Row label={t("prefs.tasks.autoVerify")} hint={t("prefs.tasks.autoVerifyHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.autoVerify}
                  onChange={(e) => setDraft("tasks", "autoVerify", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.tasks.autoRepair")} hint={t("prefs.tasks.autoRepairHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.autoRepair}
                  onChange={(e) => setDraft("tasks", "autoRepair", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.tasks.maxAttempts")} hint={t("prefs.tasks.maxAttemptsHint")}>
                <input
                  type="number"
                  min="1"
                  max="10"
                  value={draft.tasks.maxAttempts}
                  onInput={(e) => setDraft("tasks", "maxAttempts", num(e.currentTarget.value, 3))}
                />
              </Row>
              <Row label={t("prefs.tasks.serialTests")} hint={t("prefs.tasks.serialTestsHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.serialTests}
                  onChange={(e) => setDraft("tasks", "serialTests", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.tasks.parallelGates")} hint={t("prefs.tasks.parallelGatesHint")}>
                <input
                  type="number"
                  min="1"
                  max="8"
                  disabled={draft.tasks.serialTests}
                  value={draft.tasks.parallelGates}
                  onInput={(e) => setDraft("tasks", "parallelGates", num(e.currentTarget.value, 2))}
                />
              </Row>
              <Row label={t("prefs.tasks.allowMcp")} hint={t("prefs.tasks.allowMcpHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.allowMcp}
                  onChange={(e) => setDraft("tasks", "allowMcp", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.tasks.review")} hint={t("prefs.tasks.reviewHint")}>
                <select
                  value={draft.tasks.review}
                  onChange={(e) => setDraft("tasks", "review", e.currentTarget.value as ReviewMode)}
                >
                  <For each={["off", "manual", "advisory", "blocking"] as const}>
                    {(m) => <option value={m}>{t(`prefs.tasks.reviewModes.${m}`)}</option>}
                  </For>
                </select>
              </Row>
              <Row label={t("prefs.tasks.reviewModel")} hint={t("prefs.tasks.reviewModelHint")}>
                <ChoiceField
                  value={draft.tasks.reviewModel}
                  options={CLAUDE_MODELS}
                  onChange={(v) => setDraft("tasks", "reviewModel", v)}
                />
              </Row>
              <Row label={t("prefs.tasks.agentModel")} hint={t("prefs.tasks.agentModelHint")}>
                <ChoiceField
                  value={draft.tasks.agentModel}
                  options={CLAUDE_MODELS}
                  onChange={(v) => setDraft("tasks", "agentModel", v)}
                />
              </Row>
              <Row label={t("prefs.tasks.plannerModel")} hint={t("prefs.tasks.plannerModelHint")}>
                <ChoiceField
                  value={draft.tasks.plannerModel}
                  options={CLAUDE_MODELS}
                  onChange={(v) => setDraft("tasks", "plannerModel", v)}
                />
              </Row>
              <Row label={t("prefs.tasks.autonomy")} hint={t("prefs.tasks.autonomyHint")}>
                <select
                  value={draft.tasks.autonomy}
                  onChange={(e) => setDraft("tasks", "autonomy", e.currentTarget.value as "auto" | "edits" | "bypass")}
                >
                  <For each={["auto", "edits", "bypass"] as const}>
                    {(a) => <option value={a}>{t(`tasks.autonomy.${a}`)}</option>}
                  </For>
                </select>
              </Row>
              <Row label={t("prefs.tasks.sharedBuildDir")} hint={t("prefs.tasks.sharedBuildDirHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.sharedBuildDir}
                  disabled={isWindows}
                  onChange={(e) => setDraft("tasks", "sharedBuildDir", e.currentTarget.checked)}
                />
                <Show when={draft.tasks.sharedBuildDir}>
                  <span class="pref-hint keys-clash">
                    {t(isWindows ? "prefs.tasks.sharedBuildDirWindows" : "prefs.tasks.sharedBuildDirWarning")}
                  </span>
                </Show>
              </Row>
              <Row label={t("prefs.tasks.buildDirMaxGb")} hint={t("prefs.tasks.buildDirMaxGbHint")}>
                <input
                  type="number"
                  min="0"
                  max="500"
                  value={draft.tasks.buildDirMaxGb}
                  disabled={!draft.tasks.sharedBuildDir}
                  onInput={(e) => setDraft("tasks", "buildDirMaxGb", num(e.currentTarget.value, 20))}
                />
              </Row>
              <Row label={t("prefs.tasks.slimRustProfile")} hint={t("prefs.tasks.slimRustProfileHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.slimRustProfile}
                  onChange={(e) => setDraft("tasks", "slimRustProfile", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.tasks.cargoBuildJobs")} hint={t("prefs.tasks.cargoBuildJobsHint")}>
                <input
                  type="number"
                  min="0"
                  max="256"
                  value={draft.tasks.cargoBuildJobs}
                  onInput={(e) => setDraft("tasks", "cargoBuildJobs", num(e.currentTarget.value, 0))}
                />
              </Row>
              <Row label={t("prefs.tasks.rustBuilds")} hint={t("prefs.tasks.rustBuildsHint")}>
                <input
                  type="number"
                  min="0"
                  max="64"
                  value={draft.tasks.rustBuilds}
                  onInput={(e) => setDraft("tasks", "rustBuilds", num(e.currentTarget.value, 2))}
                />
              </Row>
              <Row label={t("prefs.tasks.loopThreshold")} hint={t("prefs.tasks.loopThresholdHint")}>
                <input
                  type="number"
                  min="0"
                  max="20"
                  value={draft.tasks.loopThreshold}
                  onInput={(e) => setDraft("tasks", "loopThreshold", num(e.currentTarget.value, 3))}
                />
              </Row>
              <Row label={t("prefs.tasks.memoryMax")} hint={t("prefs.tasks.memoryMaxHint")}>
                <input
                  type="text"
                  class="mono"
                  value={draft.tasks.memoryMax}
                  placeholder={t("prefs.tasks.memoryMaxAuto")}
                  onInput={(e) => setDraft("tasks", "memoryMax", e.currentTarget.value.trim())}
                />
                <Show when={!validMemoryMax(draft.tasks.memoryMax)}>
                  <span class="pref-hint keys-clash">{t("prefs.tasks.memoryMaxInvalid")}</span>
                </Show>
              </Row>
              <Row label={t("prefs.tasks.memorySwap")} hint={t("prefs.tasks.memorySwapHint")}>
                <input
                  type="checkbox"
                  checked={draft.tasks.memorySwap}
                  onChange={(e) => setDraft("tasks", "memorySwap", e.currentTarget.checked)}
                />
              </Row>
              <Show when={state.project}>
                <div class="pref-block">
                  <button
                    class="link-btn"
                    onClick={() => {
                      setOpen(false);
                      void editGates();
                    }}
                  >
                    {t("tasks.gates.edit")}
                  </button>
                </div>
              </Show>
            </Show>

            <Show when={section() === "notifications"}>
              <For each={["desktop", "onDone", "onError", "onAction", "onlyUnfocused"] as const}>
                {(key) => (
                  <Row label={t(`prefs.notifications.${key}`)} hint={t(`prefs.notifications.${key}Hint`)}>
                    <input
                      type="checkbox"
                      checked={draft.notifications[key]}
                      disabled={key !== "desktop" && !draft.notifications.desktop}
                      onChange={(e) => setDraft("notifications", key, e.currentTarget.checked)}
                    />
                  </Row>
                )}
              </For>
            </Show>

            <Show when={section() === "languages"}>
              <Row label={t("prefs.languages.analysis")} hint={t("prefs.languages.analysisHint")}>
                <select
                  value={draft.analysis.mode}
                  onChange={(e) => setDraft("analysis", "mode", e.currentTarget.value as Settings["analysis"]["mode"])}
                >
                  <option value="on-demand">{t("prefs.languages.modeOnDemand")}</option>
                  <option value="auto">{t("prefs.languages.modeAuto")}</option>
                  <option value="off">{t("prefs.languages.modeOff")}</option>
                </select>
              </Row>
              <Row label={t("prefs.languages.idleStop")} hint={t("prefs.languages.idleStopHint")}>
                <input
                  type="number"
                  min="0"
                  value={draft.analysis.idleStopMinutes}
                  onInput={(e) =>
                    setDraft("analysis", "idleStopMinutes", Math.max(0, parseInt(e.currentTarget.value, 10) || 0))
                  }
                />
              </Row>
              <Row label={t("prefs.languages.index")} hint={t("prefs.languages.indexHint")}>
                <input
                  type="checkbox"
                  checked={draft.analysis.index}
                  onChange={(e) => setDraft("analysis", "index", e.currentTarget.checked)}
                />
              </Row>
              <Row label={t("prefs.languages.indexMax")} hint={t("prefs.languages.indexMaxHint")}>
                <input
                  type="number"
                  min="100"
                  step="1000"
                  disabled={!draft.analysis.index}
                  value={draft.analysis.indexMaxFiles}
                  onInput={(e) =>
                    setDraft("analysis", "indexMaxFiles", Math.max(100, parseInt(e.currentTarget.value, 10) || 100))
                  }
                />
              </Row>
              <LanguagesSection
                useSystem={(id) => !!draft.lsp?.[id]?.useSystem}
                systemPath={(id) => draft.lsp?.[id]?.systemPath ?? ""}
                setLsp={(id, v) =>
                  setDraft("lsp", id, Object.assign({ useSystem: false, systemPath: "" }, draft.lsp?.[id], v))
                }
              />
            </Show>

            <Show when={section() === "files"}>
              <Row label={t("prefs.files.watchExclude")} hint={t("prefs.files.watchExcludeHint")}>
                <LinesField
                  rows={6}
                  value={draft.files.watchExclude}
                  onChange={(v) => setDraft("files", "watchExclude", v)}
                />
              </Row>
            </Show>
          </div>
        </div>
        <footer class="modal-footer">
          <Show when={state.project}>
            <button
              class="link-btn"
              title={settingsPath()}
              onClick={() => {
                setOpen(false);
                openFile(settingsPath());
              }}
            >
              {t("prefs.openSettingsFile")}
            </button>
          </Show>
          <span class="spacer" />
          <button onClick={() => setOpen(false)}>{t("common.actions.cancel")}</button>
          <button
            class="primary"
            disabled={!validMemoryMax(draft.tasks.memoryMax)}
            title={validMemoryMax(draft.tasks.memoryMax) ? undefined : t("prefs.tasks.memoryMaxInvalid")}
            onClick={() => void save()}
          >
            {t("common.actions.save")}
          </button>
        </footer>
      </div>
    </div>
  );
}

export default function Preferences() {
  return (
    <Show when={open()}>
      <PreferencesDialog />
    </Show>
  );
}
