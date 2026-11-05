import { createMemo, createSignal, For, Show } from "solid-js";
import { pluginCommands, runPluginCommand } from "../lib/plugins/host";
import { sendToClaude } from "../lib/claude";
import {
  abortOperation,
  commit,
  fetchAll,
  generateMessage,
  operationLabel,
  pull,
  pushBranch,
  stashPush,
} from "../lib/git";
import { activateFor, languageForMonaco, lsp, sleepLanguage } from "../lib/lsp/manager";
import { checkMcp } from "../lib/mcp";
import { t } from "../lib/i18n";
import { monaco } from "../lib/monaco";
import { settings, updateSettings, type AnalysisMode, type ThemeSetting } from "../lib/settings";
import { handoffDisabledReason, mentionInClaude, newConversation, startHandoff } from "../lib/conversations";
import { openTaskForm } from "./tasks/TaskForm";
import { openRunReview } from "./RunReview";
import { openOrchestrate } from "../lib/orchestrator";
import {
  resetLayout,
  setViewHidden,
  showView,
  toggleConversations,
  toggleEditor,
  togglePanel,
  toggleView,
  viewVisible,
} from "../lib/layout";
import { addTerminal, pickProject } from "../lib/project";
import { keyOf } from "../lib/keymap";
import { hasRepos, reportError, shortcutLabel, state, type ViewId, VIEWS } from "../lib/store";
import { activeTab, closeTab, saveActive } from "../lib/tabs";
import { openBranchMenu } from "./BranchMenu";
import { focusCommitMessage } from "./Changes";
import { openPreferences } from "./Preferences";
import { openQuickOpen } from "./QuickOpen";
import { focusSearch } from "./Search";
import { openSymbolSearch } from "./SymbolSearch";
import { openFileOutline } from "../lib/symbolIndex";
import { undoLastRefactor } from "../lib/refactor/apply";
import { dismissOnOutside } from "../lib/popover";
import { currentWebPage, toggleWebPage, webPages } from "../lib/browser";
import { openMovePrompt, openWebPrompt } from "./WebPage";

interface Command {
  category: string;
  title: string;
  shortcut?: string;
  /** Proposée seulement si vrai. */
  when?: () => boolean;
  run: () => unknown;
}

const viewTitle = (v: ViewId) => t(`common.views.${v}`);

/** Opérations Git annulables : libellé propre à chaque langue. */
const ABORT_KEY: Record<string, string> = {
  merge: "palette.cmd.abortMerge",
  rebase: "palette.cmd.abortRebase",
  "cherry-pick": "palette.cmd.abortCherryPick",
  revert: "palette.cmd.abortRevert",
};

const project = () => !!state.project;
const repo = () => !!state.project && state.git.isRepo;

/** Langage du fichier actif, pour les commandes d'analyse. */
const activeLanguage = () => {
  const tab = activeTab();
  const id = tab && monaco.editor.getModel(monaco.Uri.file(tab.path))?.getLanguageId();
  return id ? languageForMonaco(id) : undefined;
};

function commands(): Command[] {
  const cat = {
    file: t("palette.category.file"),
    claude: "Claude",
    git: "Git",
    view: t("palette.category.view"),
    terminal: t("common.views.terminal"),
    analysis: t("palette.category.analysis"),
  };
  const operation = state.git.operation ?? "";
  const list: Command[] = [
    // Fichiers
    { category: cat.file, title: t("palette.cmd.openFolder"), shortcut: keyOf("project.open"), run: pickProject },
    {
      category: cat.file,
      title: t("palette.cmd.findFile"),
      shortcut: keyOf("file.quickOpen"),
      when: project,
      run: openQuickOpen,
    },
    {
      category: cat.file,
      title: t("palette.cmd.findSymbol"),
      shortcut: keyOf("symbol.search"),
      when: project,
      run: openSymbolSearch,
    },
    {
      category: cat.file,
      title: t("prefs.keys.cmd.symbol.file"),
      shortcut: keyOf("symbol.file"),
      when: () => !!state.activeTab,
      run: openFileOutline,
    },
    {
      category: cat.file,
      title: t("refactor.undoCommand"),
      when: project,
      run: () => void undoLastRefactor(),
    },
    {
      category: cat.file,
      title: t("palette.cmd.findInFiles"),
      shortcut: keyOf("search.files"),
      when: project,
      run: focusSearch,
    },
    {
      category: cat.file,
      title: t("common.actions.save"),
      shortcut: keyOf("file.save"),
      when: () => !!activeTab(),
      run: saveActive,
    },
    {
      category: cat.file,
      title: t("palette.cmd.closeTab"),
      shortcut: keyOf("tab.close"),
      when: () => !!state.activeTab,
      run: () => closeTab(state.activeTab!),
    },
    {
      category: cat.file,
      title: t("palette.cmd.closeAllTabs"),
      when: () => state.tabs.length > 0,
      run: async () => {
        for (const tab of [...state.tabs]) await closeTab(tab.id);
      },
    },
    // Pages web natives
    {
      category: cat.view,
      title: t("web.openCmd"),
      shortcut: keyOf("web.open"),
      when: project,
      run: () => openWebPrompt(),
    },
    {
      category: cat.view,
      title: t("web.toggleCmd"),
      shortcut: keyOf("web.toggle"),
      when: () => project() && webPages.length > 0,
      run: () => toggleWebPage(),
    },
    {
      category: cat.view,
      title: t("web.moveCmd"),
      when: () => project() && !!currentWebPage(),
      run: () => {
        const id = currentWebPage();
        if (id) openMovePrompt(id);
      },
    },
    // Claude
    {
      category: cat.claude,
      title: t("palette.cmd.toggleConversations"),
      when: project,
      run: toggleConversations,
    },
    {
      category: cat.claude,
      title: t("palette.cmd.newConversation"),
      shortcut: keyOf("claude.new"),
      when: project,
      run: newConversation,
    },
    {
      category: cat.claude,
      title: t("palette.cmd.newTask"),
      when: () => project() && hasRepos(),
      run: () => {
        showView("tasks");
        openTaskForm();
      },
    },
    {
      category: cat.claude,
      title: t("palette.cmd.orchestrate"),
      shortcut: keyOf("orchestrator.open"),
      when: () => project() && hasRepos(),
      run: openOrchestrate,
    },
    {
      category: cat.claude,
      title: t("palette.cmd.reviewRun"),
      when: () => state.runs.length > 0,
      run: () => openRunReview(),
    },
    {
      category: cat.claude,
      title: t("palette.cmd.sendActiveFile"),
      when: () => !!activeTab(),
      run: () => mentionInClaude(activeTab()!.path),
    },
    {
      category: cat.claude,
      title: t("palette.cmd.compact"),
      when: () => !!state.activeClaude,
      run: () => sendToClaude(state.activeClaude!, "/compact"),
    },
    {
      category: cat.claude,
      title: t("palette.cmd.handoff"),
      when: () => !!state.activeClaude && !handoffDisabledReason(state.activeClaude),
      run: () => startHandoff(state.activeClaude!),
    },
    {
      category: cat.claude,
      title: t("palette.cmd.recheckMcp"),
      when: project,
      run: () => checkMcp(state.project!.root),
    },
    {
      category: cat.claude,
      title: settings.security.bypassPermissions ? t("palette.cmd.bypassOff") : t("palette.cmd.bypassOn"),
      run: () =>
        updateSettings((s) => (s.security.bypassPermissions = !s.security.bypassPermissions)).catch(reportError),
    },
    // Git
    { category: cat.git, title: t("palette.cmd.commit"), shortcut: "Ctrl+Enter", when: repo, run: focusCommitMessage },
    {
      category: cat.git,
      title: t("palette.cmd.generateMessage"),
      when: repo,
      run: () => {
        focusCommitMessage();
        return generateMessage();
      },
    },
    { category: cat.git, title: t("palette.cmd.commitAndPush"), when: repo, run: () => commit(true) },
    { category: cat.git, title: "Push", when: repo, run: () => pushBranch(false) },
    { category: cat.git, title: "Pull", when: () => repo() && !!state.git.upstream, run: pull },
    { category: cat.git, title: "Fetch", when: repo, run: fetchAll },
    { category: cat.git, title: t("palette.cmd.branches"), when: repo, run: openBranchMenu },
    {
      category: cat.git,
      title: t("palette.cmd.stash"),
      when: () => repo() && state.git.changes.length > 0,
      run: () => stashPush("", true),
    },
    { category: cat.git, title: t("palette.cmd.showHistory"), when: repo, run: () => showView("history") },
    {
      category: cat.git,
      title: ABORT_KEY[operation]
        ? t(ABORT_KEY[operation])
        : t("palette.cmd.abortOperation", { operation: operationLabel(operation) }),
      when: () => repo() && !!state.git.operation && state.git.operation !== "bisect",
      run: abortOperation,
    },
    // Affichage
    ...VIEWS.map<Command>((v) => ({
      category: cat.view,
      title: viewVisible(v)
        ? t("palette.cmd.collapseView", { view: viewTitle(v) })
        : t("palette.cmd.showView", { view: viewTitle(v) }),
      shortcut: { files: keyOf("view.files"), claude: keyOf("view.claude"), terminal: keyOf("view.terminal") }[
        v as string
      ],
      when: project,
      run: () => toggleView(v),
    })),
    ...VIEWS.map<Command>((v) => ({
      category: cat.view,
      title: t("palette.cmd.hideView", { view: viewTitle(v) }),
      when: () => project() && !state.layout.hidden[v],
      run: () => setViewHidden(v, true),
    })),
    { category: cat.view, title: t("palette.cmd.resetLayout"), when: project, run: resetLayout },
    { category: cat.view, title: t("palette.cmd.toggleEditor"), when: project, run: toggleEditor },
    { category: cat.view, title: t("palette.cmd.toggleLeft"), when: project, run: () => togglePanel("showLeft") },
    { category: cat.view, title: t("palette.cmd.toggleBottom"), when: project, run: () => togglePanel("showBottom") },
    { category: cat.view, title: t("palette.cmd.toggleRight"), when: project, run: () => togglePanel("showRight") },
    ...(["dark", "light", "system"] as ThemeSetting[]).map<Command>((theme) => ({
      category: cat.view,
      title: t("palette.cmd.theme", { theme: t(`palette.theme.${theme}`) }),
      when: () => settings.appearance.theme !== theme,
      run: () => updateSettings((s) => (s.appearance.theme = theme)).catch(reportError),
    })),
    {
      category: cat.view,
      title: t("palette.cmd.preferences"),
      shortcut: keyOf("app.preferences"),
      run: () => openPreferences(),
    },
    // Terminal
    {
      category: cat.terminal,
      title: t("palette.cmd.newTerminal"),
      shortcut: keyOf("terminal.new"),
      when: project,
      run: () => {
        addTerminal();
        showView("terminal");
      },
    },
    // Analyse du code
    {
      category: cat.analysis,
      title: t("palette.cmd.startAnalysis", { language: activeLanguage()?.name ?? "" }),
      when: () =>
        !!activeLanguage()?.installed &&
        settings.analysis.mode !== "off" &&
        lsp.status[activeLanguage()!.id]?.state !== "ready",
      run: () =>
        activateFor(monaco.editor.getModel(monaco.Uri.file(activeTab()!.path))?.getLanguageId(), "commandPalette"),
    },
    {
      category: cat.analysis,
      title: t("palette.cmd.sleepAll"),
      when: () => Object.values(lsp.status).some((s) => s?.state === "ready" || s?.state === "starting"),
      run: () => {
        for (const [id, s] of Object.entries(lsp.status))
          if (s?.state === "ready" || s?.state === "starting") sleepLanguage(id);
      },
    },
    ...(["on-demand", "auto", "off"] as AnalysisMode[]).map<Command>((mode) => ({
      category: cat.analysis,
      title: t("palette.cmd.analysisMode", { mode: t(`palette.analysisMode.${mode}`) }),
      when: () => settings.analysis.mode !== mode,
      run: () => updateSettings((s) => (s.analysis.mode = mode)).catch(reportError),
    })),
  ];
  for (const c of pluginCommands)
    list.push({ category: t("palette.category.plugins"), title: c.title, run: () => runPluginCommand(c) });
  return list.filter((c) => !c.when || c.when());
}

const fold = (s: string) =>
  s
    .normalize("NFD")
    .replace(/\p{Diacritic}/gu, "")
    .toLowerCase();

const [open, setOpen] = createSignal(false);
export const openCommandPalette = () => setOpen(true);

/** Dernières commandes lancées, proposées en tête. */
const RECENT_KEY = "ideuh.recentCommands";
const recent = (): string[] => {
  try {
    return JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
  } catch {
    return [];
  }
};

function Palette() {
  const [query, setQuery] = createSignal("");
  const [selected, setSelected] = createSignal(0);
  // Liste figée à l'ouverture : les libellés (Afficher / Replier…) reflètent l'état de ce moment.
  const all = commands();
  const key = (c: Command) => `${c.category}: ${c.title}`;
  let list!: HTMLDivElement;

  const results = createMemo(() => {
    const words = fold(query()).split(/\s+/).filter(Boolean);
    if (!words.length) {
      const r = recent();
      return [...all].sort((a, b) => {
        const ia = r.indexOf(key(a));
        const ib = r.indexOf(key(b));
        return (ia < 0 ? 1e9 : ia) - (ib < 0 ? 1e9 : ib);
      });
    }
    return all
      .filter((c) => words.every((w) => fold(key(c)).includes(w)))
      .sort((a, b) => Number(!fold(a.title).startsWith(words[0])) - Number(!fold(b.title).startsWith(words[0])));
  });

  const run = (c: Command | undefined) => {
    if (!c) return;
    setOpen(false);
    localStorage.setItem(RECENT_KEY, JSON.stringify([key(c), ...recent().filter((k) => k !== key(c))].slice(0, 12)));
    try {
      const r = c.run();
      if (r instanceof Promise) r.catch(reportError);
    } catch (e) {
      reportError(e);
    }
  };

  const move = (delta: number) => {
    const n = results().length;
    if (!n) return;
    setSelected((s) => (s + delta + n) % n);
    requestAnimationFrame(() => list.querySelector(".qo-item.selected")?.scrollIntoView({ block: "nearest" }));
  };

  dismissOnOutside(
    () => setOpen(false),
    () => [".command-palette"],
    { escape: false },
  );

  return (
    <div class="quick-open command-palette">
      <input
        class="qo-input"
        placeholder={t("palette.placeholder")}
        value={query()}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          setSelected(0);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") move(1);
          else if (e.key === "ArrowUp") move(-1);
          else if (e.key === "Enter") run(results()[selected()]);
          else if (e.key === "Escape") setOpen(false);
          else return;
          e.preventDefault();
        }}
      />
      <div class="qo-list" ref={list}>
        <For each={results()} fallback={<div class="empty-hint">{t("palette.empty")}</div>}>
          {(c, i) => (
            <div
              class="qo-item palette-item"
              classList={{ selected: i() === selected() }}
              onMouseMove={() => setSelected(i())}
              onClick={() => run(c)}
            >
              <span class="tree-dim palette-category">{c.category}</span>
              <span class="qo-name">{c.title}</span>
              <Show when={c.shortcut}>
                <kbd class="palette-kbd">{shortcutLabel(c.shortcut!)}</kbd>
              </Show>
            </div>
          )}
        </For>
      </div>
    </div>
  );
}

/** Ctrl+Maj+P : toutes les actions d'IDEuh au clavier. */
export default function CommandPalette() {
  return (
    <Show when={open()}>
      <Palette />
    </Show>
  );
}
