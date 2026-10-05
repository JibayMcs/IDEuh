import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { sendToClaude } from "../lib/claude";
import { abortOperation, commit, fetchAll, generateMessage, operationLabel, pull, pushBranch, stashPush } from "../lib/git";
import { activateFor, languageForMonaco, lsp, sleepLanguage } from "../lib/lsp/manager";
import { checkMcp } from "../lib/mcp";
import { monaco } from "../lib/monaco";
import { settings, updateSettings, type AnalysisMode, type ThemeSetting } from "../lib/settings";
import {
  activeTab,
  addTerminal,
  closeTab,
  mentionInClaude,
  newConversation,
  pickProject,
  reportError,
  resetLayout,
  saveActive,
  setViewHidden,
  showView,
  state,
  togglePanel,
  toggleView,
  viewVisible,
  VIEWS,
  type ViewId,
} from "../lib/store";
import { openBranchMenu } from "./BranchMenu";
import { focusCommitMessage } from "./Changes";
import { openPreferences } from "./Preferences";
import { openQuickOpen } from "./QuickOpen";
import { focusSearch } from "./Search";
import { openSymbolSearch } from "./SymbolSearch";

interface Command {
  category: string;
  title: string;
  shortcut?: string;
  /** Proposée seulement si vrai. */
  when?: () => boolean;
  run: () => unknown;
}

const VIEW_TITLE: Record<ViewId, string> = {
  files: "Files",
  changes: "Changes",
  claude: "Claude",
  terminal: "Terminal",
  problems: "Problèmes",
  history: "Historique Git",
  search: "Recherche",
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
  const list: Command[] = [
    // Fichiers
    { category: "Fichier", title: "Ouvrir un dossier…", shortcut: "Ctrl+O", run: pickProject },
    { category: "Fichier", title: "Rechercher un fichier", shortcut: "Ctrl+P", when: project, run: openQuickOpen },
    { category: "Fichier", title: "Rechercher un symbole", shortcut: "Ctrl+T", when: project, run: openSymbolSearch },
    { category: "Fichier", title: "Rechercher dans les fichiers", shortcut: "Ctrl+Maj+F", when: project, run: focusSearch },
    { category: "Fichier", title: "Enregistrer", shortcut: "Ctrl+S", when: () => !!activeTab(), run: saveActive },
    { category: "Fichier", title: "Fermer l'onglet", shortcut: "Ctrl+W", when: () => !!state.activeTab, run: () => closeTab(state.activeTab!) },
    {
      category: "Fichier",
      title: "Fermer tous les onglets",
      when: () => state.tabs.length > 0,
      run: async () => {
        for (const t of [...state.tabs]) await closeTab(t.id);
      },
    },
    // Claude
    { category: "Claude", title: "Nouvelle conversation", shortcut: "Ctrl+Maj+N", when: project, run: newConversation },
    { category: "Claude", title: "Envoyer le fichier actif à Claude", when: () => !!activeTab(), run: () => mentionInClaude(activeTab()!.path) },
    {
      category: "Claude",
      title: "Compacter la conversation active (/compact)",
      when: () => !!state.activeClaude,
      run: () => sendToClaude(state.activeClaude!, "/compact"),
    },
    { category: "Claude", title: "Revérifier les serveurs MCP", when: project, run: () => checkMcp(state.project!.root) },
    {
      category: "Claude",
      title: settings.security.bypassPermissions ? "Désactiver le mode Bypass" : "Activer le mode Bypass",
      run: () => updateSettings((s) => (s.security.bypassPermissions = !s.security.bypassPermissions)).catch(reportError),
    },
    // Git
    { category: "Git", title: "Commit…", shortcut: "Ctrl+Entrée", when: repo, run: focusCommitMessage },
    {
      category: "Git",
      title: "Générer le message de commit",
      when: repo,
      run: () => {
        focusCommitMessage();
        return generateMessage();
      },
    },
    { category: "Git", title: "Commit et push", when: repo, run: () => commit(true) },
    { category: "Git", title: "Push", when: repo, run: () => pushBranch(false) },
    { category: "Git", title: "Pull", when: () => repo() && !!state.git.upstream, run: pull },
    { category: "Git", title: "Fetch", when: repo, run: fetchAll },
    { category: "Git", title: "Branches : basculer, créer, fusionner…", when: repo, run: openBranchMenu },
    {
      category: "Git",
      title: "Stash : mettre de côté les modifications",
      when: () => repo() && state.git.changes.length > 0,
      run: () => stashPush("", true),
    },
    { category: "Git", title: "Afficher l'historique", when: repo, run: () => showView("history") },
    {
      category: "Git",
      title: `Abandonner ${operationLabel(state.git.operation ?? "")} en cours`,
      when: () => repo() && !!state.git.operation && state.git.operation !== "bisect",
      run: abortOperation,
    },
    // Affichage
    ...VIEWS.map<Command>((v) => ({
      category: "Affichage",
      title: `${viewVisible(v) ? "Replier" : "Afficher"} le panneau ${VIEW_TITLE[v]}`,
      shortcut: { files: "Alt+1", claude: "Alt+2", terminal: "Alt+3" }[v as string],
      when: project,
      run: () => toggleView(v),
    })),
    ...VIEWS.map<Command>((v) => ({
      category: "Affichage",
      title: `Masquer complètement le panneau ${VIEW_TITLE[v]}`,
      when: () => project() && !state.layout.hidden[v],
      run: () => setViewHidden(v, true),
    })),
    { category: "Affichage", title: "Réinitialiser la disposition", when: project, run: resetLayout },
    { category: "Affichage", title: "Afficher / masquer la zone gauche", when: project, run: () => togglePanel("showLeft") },
    { category: "Affichage", title: "Afficher / masquer la zone basse", when: project, run: () => togglePanel("showBottom") },
    { category: "Affichage", title: "Afficher / masquer la zone droite", when: project, run: () => togglePanel("showRight") },
    ...(["dark", "light", "system"] as ThemeSetting[]).map<Command>((t) => ({
      category: "Affichage",
      title: `Thème : ${{ dark: "sombre", light: "clair", system: "système" }[t]}`,
      when: () => settings.appearance.theme !== t,
      run: () => updateSettings((s) => (s.appearance.theme = t)).catch(reportError),
    })),
    { category: "Affichage", title: "Préférences", shortcut: "Ctrl+,", run: () => openPreferences() },
    // Terminal
    {
      category: "Terminal",
      title: "Nouveau terminal",
      shortcut: "Ctrl+Maj+T",
      when: project,
      run: () => {
        addTerminal();
        showView("terminal");
      },
    },
    // Analyse du code
    {
      category: "Analyse",
      title: `Démarrer l'analyse (${activeLanguage()?.name ?? ""})`,
      when: () => !!activeLanguage()?.installed && settings.analysis.mode !== "off" && lsp.status[activeLanguage()!.id]?.state !== "ready",
      run: () => activateFor(monaco.editor.getModel(monaco.Uri.file(activeTab()!.path))?.getLanguageId(), "palette de commandes"),
    },
    {
      category: "Analyse",
      title: "Mettre en veille tous les serveurs de langage",
      when: () => Object.values(lsp.status).some((s) => s?.state === "ready" || s?.state === "starting"),
      run: () => {
        for (const [id, s] of Object.entries(lsp.status)) if (s?.state === "ready" || s?.state === "starting") sleepLanguage(id);
      },
    },
    ...(
      [
        ["on-demand", "à la demande"],
        ["auto", "automatique"],
        ["off", "désactivée"],
      ] as Array<[AnalysisMode, string]>
    ).map<Command>(([mode, label]) => ({
      category: "Analyse",
      title: `Mode d'analyse : ${label}`,
      when: () => settings.analysis.mode !== mode,
      run: () => updateSettings((s) => (s.analysis.mode = mode)).catch(reportError),
    })),
  ];
  return list.filter((c) => !c.when || c.when());
}

const fold = (s: string) => s.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase();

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

  const onDown = (e: MouseEvent) => !(e.target as HTMLElement).closest(".command-palette") && setOpen(false);
  onMount(() => document.addEventListener("mousedown", onDown));
  onCleanup(() => document.removeEventListener("mousedown", onDown));

  return (
    <div class="quick-open command-palette">
      <input
        class="qo-input"
        placeholder="Commande…"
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
        <For each={results()} fallback={<div class="empty-hint">Aucune commande</div>}>
          {(c, i) => (
            <div class="qo-item palette-item" classList={{ selected: i() === selected() }} onMouseMove={() => setSelected(i())} onClick={() => run(c)}>
              <span class="tree-dim palette-category">{c.category}</span>
              <span class="qo-name">{c.title}</span>
              <Show when={c.shortcut}>
                <kbd class="palette-kbd">{c.shortcut}</kbd>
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
