import { ErrorBoundary, onMount, Show } from "solid-js";
import ContextMenuHost from "./components/ContextMenu";
import OrchestrateDialog from "./components/OrchestrateDialog";
import DialogHost from "./components/DialogHost";
import RunReview from "./components/RunReview";
import MediaLightbox from "./components/MediaLightbox";
import Preferences from "./components/Preferences";
import QuickOpen from "./components/QuickOpen";
import RefactorPreview from "./components/RefactorPreview";
import RebaseDialog from "./components/RebaseDialog";
import CommandPalette from "./components/CommandPalette";
import SymbolSearch from "./components/SymbolSearch";
import TitleBar from "./components/TitleBar";
import Welcome from "./components/Welcome";
import WebPage, { WebPromptHost } from "./components/WebPage";
import { activeWindowPage } from "./lib/browser";
import Workbench from "./components/Workbench";
import { api } from "./lib/api";
import { initLayout } from "./lib/layout";
import { openProject } from "./lib/project";
import { t } from "./lib/i18n";
import { setState, state } from "./lib/store";
import { thisTab } from "./lib/projectTabs";

export default function App() {
  onMount(async () => {
    // Disposition des panneaux (layout.json) avant d'afficher l'espace de travail.
    await initLayout();
    // Onglet : son projet (aucun = accueil) ; sinon dossier passé en argument, ou le dernier
    // projet ouvert (comme JetBrains).
    const startup = thisTab ? thisTab.project : ((await api.startupProject()) ?? (await api.recentProjects())[0]);
    if (startup) await openProject(startup);
  });

  return (
    <div class="app">
      <TitleBar />
      {/* Une erreur de rendu ne doit pas effacer toute l'interface (écran blanc) : on l'affiche. */}
      <ErrorBoundary fallback={(err) => <Crash error={err} />}>
        {/* `keyed` : changer de projet remonte tout l'espace de travail (terminaux relancés dans le bon dossier). */}
        <Show when={state.project?.root} keyed fallback={<Welcome />}>
          {(_root) => <Workbench />}
        </Show>
        {/* Onglet global affiché : par-dessus le projet, qui reste monté (terminaux, éditeurs). */}
        <Show when={activeWindowPage()} keyed>
          {(id) => (
            <div class="window-page">
              <WebPage id={id} />
            </div>
          )}
        </Show>
      </ErrorBoundary>
      <Preferences />
      <RunReview />
      <DialogHost />
      <MediaLightbox />
      <OrchestrateDialog />
      <ContextMenuHost />
      <QuickOpen />
      <WebPromptHost />
      <SymbolSearch />
      <CommandPalette />
      <RefactorPreview />
      <RebaseDialog />
      <Show when={state.toast}>
        <div class="toast" classList={{ info: state.toastKind === "info" }} onClick={() => setState("toast", null)}>
          {state.toast}
          <Show when={state.toastAction}>
            {(action) => (
              <button
                class="toast-action"
                onClick={(e) => {
                  e.stopPropagation();
                  setState("toast", null);
                  action().run();
                }}
              >
                {action().label}
              </button>
            )}
          </Show>
        </div>
      </Show>
    </div>
  );
}

/** Erreur inattendue dans l'espace de travail : message, pile et rechargement. */
function Crash(props: { error: unknown }) {
  const err = props.error instanceof Error ? props.error : new Error(String(props.error));
  console.error("[ideuh] erreur de rendu", err);
  return (
    <div class="crash">
      <h2>{t("app.crash.title")}</h2>
      <pre>{`${err.message}\n\n${err.stack ?? ""}`}</pre>
      <button class="primary" onClick={() => location.reload()}>
        {t("app.crash.reload")}
      </button>
    </div>
  );
}
