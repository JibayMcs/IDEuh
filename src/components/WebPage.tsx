import { createEffect, createSignal, onCleanup, onMount, Show } from "solid-js";
import {
  attachWebHost,
  closeWebPage,
  navigateWeb,
  openInSystemBrowser,
  openWebPage,
  PANEL_PAGE,
  webPage,
  webTitle,
} from "../lib/browser";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import { notify } from "../lib/store";
import { normalizeWebUrl } from "../lib/webUrl";
import { ChevronLeft, ChevronRight, Close, ExternalLink, Globe, Retry } from "./Icon";

/**
 * Page web native : barre minimale (retour, avant, recharger, adresse, navigateur du système)
 * et zone que la vue native recouvre exactement (voir lib/browser.ts).
 */
export default function WebPage(props: { id: string }) {
  const page = () => webPage(props.id);
  const [address, setAddress] = createSignal("");
  let editing = false;
  // L'adresse suit la navigation, sauf pendant la saisie.
  createEffect(() => {
    const url = page()?.url;
    if (url && !editing) setAddress(url);
  });
  let host!: HTMLDivElement;
  onMount(() => onCleanup(attachWebHost(props.id, host)));

  const go = () => {
    editing = false;
    navigateWeb(props.id, "go", address());
  };

  return (
    <div class="web-page">
      <div class="web-bar">
        <button class="icon-btn" title={t("web.back")} onClick={() => navigateWeb(props.id, "back")}>
          <ChevronLeft />
        </button>
        <button class="icon-btn" title={t("web.forward")} onClick={() => navigateWeb(props.id, "forward")}>
          <ChevronRight />
        </button>
        <button class="icon-btn" title={t("web.reload")} onClick={() => navigateWeb(props.id, "reload")}>
          <Retry />
        </button>
        <input
          class="web-address"
          classList={{ loading: !!page()?.loading }}
          spellcheck={false}
          value={address()}
          title={webTitle(props.id)}
          onFocus={(e) => {
            editing = true;
            e.currentTarget.select();
          }}
          onBlur={() => {
            editing = false;
            setAddress(page()?.url ?? "");
          }}
          onInput={(e) => setAddress(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") go();
            else if (e.key === "Escape") e.currentTarget.blur();
          }}
        />
        <button class="icon-btn" title={t("web.openExternal")} onClick={() => openInSystemBrowser(props.id)}>
          <ExternalLink />
        </button>
      </div>
      <div class="web-host" ref={host} />
    </div>
  );
}

/** Corps du panneau latéral : la page du panneau, ou une invite à en ouvrir une. */
export function WebPanelBody() {
  return (
    <Show
      when={webPage(PANEL_PAGE)}
      fallback={
        <div class="empty-hint web-empty">
          <Globe size={20} />
          <div>{t("web.panelEmpty")}</div>
          <button onClick={openWebPrompt}>{t("web.openCmd")}</button>
        </div>
      }
    >
      <WebPage id={PANEL_PAGE} />
    </Show>
  );
}

/** Barre du panneau : fermer la page. */
export function WebPanelActions() {
  return (
    <span class="bar-actions">
      <Show when={webPage(PANEL_PAGE)}>
        <button class="icon-btn" title={t("web.close")} onClick={() => closeWebPage(PANEL_PAGE)}>
          <Close />
        </button>
      </Show>
    </span>
  );
}

const [prompting, setPrompting] = createSignal(false);
/** « Ouvrir une page web… » : demande l'adresse puis l'ouvre dans un onglet de l'éditeur. */
export const openWebPrompt = () => setPrompting(true);

function WebPrompt() {
  const [value, setValue] = createSignal("");
  const submit = () => {
    const url = normalizeWebUrl(value());
    if (!url) return notify(t("web.invalidUrl", { url: value() }));
    setPrompting(false);
    openWebPage(url, { placement: "tab" });
  };
  dismissOnOutside(
    () => setPrompting(false),
    () => [".quick-open"],
    { escape: false },
  );
  return (
    <div class="quick-open web-prompt">
      <input
        class="qo-input"
        placeholder={t("web.prompt")}
        value={value()}
        spellcheck={false}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => setValue(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") submit();
          else if (e.key === "Escape") setPrompting(false);
          else return;
          e.preventDefault();
        }}
      />
    </div>
  );
}

export function WebPromptHost() {
  return (
    <Show when={prompting()}>
      <WebPrompt />
    </Show>
  );
}
