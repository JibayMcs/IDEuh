import { createEffect, createSignal, For, onCleanup, onMount, Show, type Component } from "solid-js";
import {
  attachWebHost,
  closeWebPage,
  moveWebPage,
  navigateWeb,
  openInSystemBrowser,
  openWebPage,
  panelPage,
  webPage,
  webTitle,
} from "../lib/browser";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import { notify } from "../lib/store";
import { PLACEMENTS, type WebPlacement } from "../lib/webPages";
import { normalizeWebUrl } from "../lib/webUrl";
import {
  AppWindow,
  ArrowRightLeft,
  Check,
  ChevronLeft,
  ChevronRight,
  Close,
  ExternalLink,
  Globe,
  type IconProps,
  PanelRight,
  Retry,
} from "./Icon";

/** Icône de chaque emplacement : onglet global, onglet de l'éditeur, panneau latéral. */
const PLACEMENT_ICON: Record<WebPlacement, Component<IconProps>> = {
  window: AppWindow,
  tab: Globe,
  panel: PanelRight,
};

/** « Déplacer vers… » : les trois emplacements, l'actuel coché. */
function MoveMenu(props: { id: string; onClose: () => void; button: HTMLElement }) {
  let el!: HTMLDivElement;
  dismissOnOutside(props.onClose, () => [el, props.button]);
  const current = () => webPage(props.id)?.placement;
  return (
    <div class="menu web-move-menu" ref={el}>
      <div class="menu-label">{t("web.move")}</div>
      <For each={PLACEMENTS}>
        {(p) => {
          const Icon = PLACEMENT_ICON[p];
          return (
            <div
              class="menu-item view-item"
              onClick={() => {
                props.onClose();
                moveWebPage(props.id, p);
              }}
            >
              <Icon size={14} />
              <span class="view-name">{t(`web.placement.${p}`)}</span>
              <Show when={current() === p}>
                <Check size={12} />
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}

/**
 * Page web native : barre minimale (retour, avant, recharger, adresse, navigateur du système,
 * déplacer) et zone que la vue native recouvre exactement (voir lib/browser.ts).
 */
export default function WebPage(props: { id: string }) {
  const page = () => webPage(props.id);
  const [address, setAddress] = createSignal("");
  const [moving, setMoving] = createSignal(false);
  let editing = false;
  // L'adresse suit la navigation, sauf pendant la saisie.
  createEffect(() => {
    const url = page()?.url;
    if (url && !editing) setAddress(url);
  });
  let host!: HTMLDivElement;
  let moveButton!: HTMLButtonElement;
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
        <span class="web-move-wrap">
          <button
            class="icon-btn"
            classList={{ on: moving() }}
            title={t("web.move")}
            ref={moveButton}
            onClick={() => setMoving(!moving())}
          >
            <ArrowRightLeft />
          </button>
          <Show when={moving()}>
            <MoveMenu id={props.id} button={moveButton} onClose={() => setMoving(false)} />
          </Show>
        </span>
      </div>
      <div class="web-host" ref={host} />
    </div>
  );
}

/** Corps du panneau latéral : la page du panneau, ou une invite à en ouvrir une. */
export function WebPanelBody() {
  return (
    <Show
      when={panelPage()?.id}
      keyed
      fallback={
        <div class="empty-hint web-empty">
          <Globe size={20} />
          <div>{t("web.panelEmpty")}</div>
          <button onClick={() => openWebPrompt("panel")}>{t("web.openCmd")}</button>
        </div>
      }
    >
      {(id) => <WebPage id={id} />}
    </Show>
  );
}

/** Barre du panneau : fermer la page. */
export function WebPanelActions() {
  return (
    <span class="bar-actions">
      <Show when={panelPage()?.id}>
        {(id) => (
          <button class="icon-btn" title={t("web.close")} onClick={() => closeWebPage(id())}>
            <Close />
          </button>
        )}
      </Show>
    </span>
  );
}

/**
 * Invite de la palette : adresse, puis emplacement (onglet global par défaut) ; ou seulement
 * l'emplacement, pour déplacer une page ouverte.
 */
type Prompt = { step: "url"; placement?: WebPlacement } | { step: "place"; url: string } | { step: "move"; id: string };

const [prompt, setPrompt] = createSignal<Prompt | null>(null);
/** « Ouvrir une page web… » : demande l'adresse, puis l'emplacement (sauf s'il est donné). */
export const openWebPrompt = (placement?: WebPlacement) => setPrompt({ step: "url", placement });
/** « Déplacer la page web vers… » : demande le nouvel emplacement de la page `id`. */
export const openMovePrompt = (id: string) => setPrompt({ step: "move", id });

function UrlStep(props: { placement?: WebPlacement }) {
  const [value, setValue] = createSignal("");
  const submit = () => {
    const url = normalizeWebUrl(value());
    if (!url) return notify(t("web.invalidUrl", { url: value() }));
    if (!props.placement) return setPrompt({ step: "place", url });
    setPrompt(null);
    openWebPage(url, { placement: props.placement });
  };
  return (
    <input
      class="qo-input"
      placeholder={t("web.prompt")}
      value={value()}
      spellcheck={false}
      ref={(el) => requestAnimationFrame(() => el.focus())}
      onInput={(e) => setValue(e.currentTarget.value)}
      onKeyDown={(e) => {
        if (e.key === "Enter") submit();
        else if (e.key === "Escape") setPrompt(null);
        else return;
        e.preventDefault();
      }}
    />
  );
}

/** Choix d'un emplacement au clavier (flèches, Entrée) ou à la souris. */
function PlaceStep(props: { label: string; current?: WebPlacement; choose: (p: WebPlacement) => void }) {
  const first = PLACEMENTS.findIndex((p) => p !== props.current);
  const [selected, setSelected] = createSignal(Math.max(0, first));
  const move = (delta: number) => setSelected((i) => (i + delta + PLACEMENTS.length) % PLACEMENTS.length);
  return (
    <div
      class="web-place"
      tabIndex={-1}
      ref={(el) => requestAnimationFrame(() => el.focus())}
      onKeyDown={(e) => {
        if (e.key === "ArrowDown") move(1);
        else if (e.key === "ArrowUp") move(-1);
        else if (e.key === "Enter") props.choose(PLACEMENTS[selected()]);
        else if (e.key === "Escape") setPrompt(null);
        else return;
        e.preventDefault();
      }}
    >
      <div class="menu-label">{props.label}</div>
      <div class="qo-list">
        <For each={PLACEMENTS}>
          {(p, i) => {
            const Icon = PLACEMENT_ICON[p];
            return (
              <div
                class="qo-item"
                classList={{ selected: i() === selected() }}
                onMouseMove={() => setSelected(i())}
                onClick={() => props.choose(p)}
              >
                <Icon size={14} />
                <span class="qo-name">{t(`web.placement.${p}`)}</span>
                <span class="tree-dim">{t(`web.placementHint.${p}`)}</span>
                <Show when={props.current === p}>
                  <Check size={12} />
                </Show>
              </div>
            );
          }}
        </For>
      </div>
    </div>
  );
}

function WebPrompt(props: { prompt: Prompt }) {
  dismissOnOutside(
    () => setPrompt(null),
    () => [".quick-open"],
    { escape: false },
  );
  const step = props.prompt;
  return (
    <div class="quick-open web-prompt">
      {step.step === "url" ? (
        <UrlStep placement={step.placement} />
      ) : step.step === "place" ? (
        <PlaceStep
          label={t("web.placementPrompt", { url: step.url })}
          choose={(placement) => {
            setPrompt(null);
            openWebPage(step.url, { placement });
          }}
        />
      ) : (
        <PlaceStep
          label={t("web.movePrompt", { title: webTitle(step.id) })}
          current={webPage(step.id)?.placement}
          choose={(placement) => {
            setPrompt(null);
            moveWebPage(step.id, placement);
          }}
        />
      )}
    </div>
  );
}

export function WebPromptHost() {
  return (
    <Show when={prompt()} keyed>
      {(p) => <WebPrompt prompt={p} />}
    </Show>
  );
}
