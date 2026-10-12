import { createEffect, createSignal, getOwner, on, onCleanup, onMount, runWithOwner } from "solid-js";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import { api } from "../lib/api";
import { t } from "../lib/i18n";
import { effectiveTheme, monoFontStack, settings } from "../lib/settings";
import { reportError, shortcutLabel } from "../lib/store";
import { showContextMenu } from "./ContextMenu";
import { readClipboardForInsert, copyText } from "../lib/clipboard";

export interface TerminalProps {
  /** Commande à lancer (rappelée à chaque relance). `program` absent = shell utilisateur ;
   *  `cwd` remplace celui des propriétés (session d'une tâche, dans son worktree). */
  command: () => Promise<{
    program?: string;
    args?: string[];
    cwd?: string;
    env?: [string, string][];
    shellCommand?: string;
  }>;
  cwd: string;
  visible: boolean;
  /** Donner le focus au terminal dès qu'il devient visible. */
  autoFocus?: boolean;
  onExit?: (code: number | null) => void;
  /** Ne lance le process qu'au premier affichage (sessions restaurées en arrière-plan). */
  lazy?: boolean;
  /** Donne accès au terminal depuis l'extérieur (null au démontage). */
  expose?: (handle: { write: (text: string) => void; focus: () => void; kill: () => void } | null) => void;
  /** Processus lancé (aussi à chaque relance par Entrée). */
  onStart?: () => void;
}

const darkTheme = {
  background: "#1e1f22",
  foreground: "#bcbec4",
  cursor: "#ced0d6",
  selectionBackground: "#214283",
  black: "#1e1f22",
  red: "#f75464",
  green: "#5fb865",
  yellow: "#e0bb65",
  blue: "#548af7",
  magenta: "#c77dbb",
  cyan: "#2aacb8",
  white: "#bcbec4",
  brightBlack: "#6f737a",
  brightRed: "#fa6675",
  brightGreen: "#7ec482",
  brightYellow: "#f2c55c",
  brightBlue: "#6ba1ff",
  brightMagenta: "#d591c9",
  brightCyan: "#47c4cf",
  brightWhite: "#ffffff",
};

const lightTheme = {
  background: "#ffffff",
  foreground: "#1e1f22",
  cursor: "#1e1f22",
  selectionBackground: "#a6d2ff",
  black: "#000000",
  red: "#c4392c",
  green: "#3c8b3f",
  yellow: "#a67f00",
  blue: "#0a65d0",
  magenta: "#9b3fb5",
  cyan: "#00838f",
  white: "#8c8c8c",
  brightBlack: "#6c707e",
  brightRed: "#e0503f",
  brightGreen: "#4caf50",
  brightYellow: "#c79a00",
  brightBlue: "#3574f0",
  brightMagenta: "#b05cc9",
  brightCyan: "#0097a7",
  brightWhite: "#1e1f22",
};

/** Rendu WebGL, sur option (`terminal.webgl_renderer`) : sous WebKitGTK, mesuré à 0,1-0,65 s
 *  d'affichage figé sur les premières frappes, contre ~20 ms régulières pour le rendu DOM. */
function loadWebgl(term: XTerm): WebglAddon | null {
  try {
    const webgl = new WebglAddon();
    webgl.onContextLoss(() => webgl.dispose());
    term.loadAddon(webgl);
    return webgl;
  } catch (e) {
    console.warn("WebGL indisponible, rendu DOM", e);
    return null;
  }
}

/** Un terminal caché depuis ce délai est déchargé (rechargé à l'affichage). */
const UNLOAD_AFTER = 2 * 60_000;
/** Sortie gardée pour le rechargement : bornée, la fin seulement. */
const BACKLOG_MAX = 2_000_000;
const BACKLOG_KEEP = 1_500_000;

export default function Terminal(props: TerminalProps) {
  let host!: HTMLDivElement;
  let term: XTerm;
  let fit: FitAddon;
  let webgl: WebglAddon | null = null;
  let ptyId: number | null = null;
  let exited = false;
  let started = false;
  let spawnedAt = 0;
  let disposed = false;
  /** xterm créé : un terminal resté caché un moment est déchargé (sa mémoire et son DOM
   *  libérés), son processus continue. */
  let loaded = false;
  /** Fin de la sortie brute du processus, rejouée au rechargement. */
  let backlog = "";
  let unloadTimer: number | undefined;
  /** Accent en cours de composition (ibus) : la zone de saisie ne doit pas être touchée. */
  let composing = false;
  /** Taille connue du PTY : xterm peut changer de taille pendant le lancement (attente du
   *  backend), et un programme plein écran comme Claude qui se croit dans une autre taille
   *  redessine au mauvais endroit (lignes dupliquées, texte mélangé à chaque frappe). */
  let ptySize = "";
  /** Terminal ouvert (l'hôte doit être dans le document pour mesurer la police). */
  const [ready, setReady] = createSignal(false);
  let teardown: (() => void) | undefined;

  async function start() {
    started = true;
    exited = false;
    try {
      const cmd = await props.command();
      if (disposed) return;
      fitNow();
      const size = `${term.cols}x${term.rows}`;
      const id = await api.ptySpawn(
        {
          program: cmd.program,
          args: cmd.args ?? [],
          cwd: cmd.cwd ?? props.cwd,
          env: cmd.env,
          shellCommand: cmd.shellCommand,
          cols: term.cols,
          rows: term.rows,
        },
        (ev) => {
          if (ev.event === "output") {
            output(ev.data);
          } else {
            ptyId = null;
            exited = true;
            const code = ev.data.code;
            const message = code != null ? t("terminal.exitedCode", { code }) : t("terminal.exited");
            output(`\r\n\x1b[90m${message}\x1b[0m\r\n`);
            props.onExit?.(code);
          }
        },
      );
      if (disposed) {
        void api.ptyKill(id);
        return;
      }
      ptyId = id;
      spawnedAt = Date.now();
      props.onStart?.();
      ptySize = size;
      // Redimensionné pendant le lancement : on rattrape tout de suite.
      syncPtySize();
    } catch (e) {
      exited = true;
      output(`\r\n\x1b[31m${String(e)}\x1b[0m\r\n\x1b[90m${t("terminal.retry")}\x1b[0m\r\n`);
      reportError(e);
    }
  }

  /** Sortie du processus : affichée si le terminal est chargé, toujours gardée (bornée). */
  function output(data: string) {
    backlog += data;
    if (backlog.length > BACKLOG_MAX) {
      // Coupe à une fin de ligne : le rejeu ne commence pas au milieu d'une séquence.
      const cut = backlog.indexOf("\n", backlog.length - BACKLOG_KEEP);
      backlog = backlog.slice(cut < 0 ? backlog.length - BACKLOG_KEEP : cut + 1);
    }
    if (loaded) term.write(data);
  }

  function syncPtySize() {
    if (!loaded) return;
    const size = `${term.cols}x${term.rows}`;
    if (ptyId != null && size !== ptySize) {
      ptySize = size;
      void api.ptyResize(ptyId, term.cols, term.rows);
    }
  }

  function fitNow() {
    // Un panneau masqué (display: none) a une taille nulle : rien à ajuster.
    if (!loaded || !host.offsetWidth || !host.offsetHeight) return;
    fit.fit();
    syncPtySize();
    // Le rendu WebGL vide son canevas au redimensionnement (ou quand le panneau change de
    // zone) et n'attend que la prochaine sortie pour redessiner : on force le rendu.
    // Après le redimensionnement du canevas, qui a lieu à l'image suivante.
    requestAnimationFrame(() => requestAnimationFrame(() => !disposed && loaded && term.refresh(0, term.rows - 1)));
  }

  /**
   * Le contenu d'un panneau peut être créé avant d'être inséré dans la page (panneaux
   * déplaçables, zone masquée) : xterm ne sait pas mesurer ses caractères hors du document,
   * on attend donc que l'hôte y soit.
   */
  onMount(() => {
    const owner = getOwner();
    let raf = 0;
    const tryInit = () => {
      if (disposed) return;
      if (host.isConnected) runWithOwner(owner, init);
      else raf = requestAnimationFrame(tryInit);
    };
    tryInit();
    onCleanup(() => {
      cancelAnimationFrame(raf);
      disposed = true;
      teardown?.();
    });
  });

  /** Crée xterm dans l'hôte, avec ses raccourcis et sa saisie. */
  function createTerm() {
    term = new XTerm({
      theme: effectiveTheme() === "light" ? lightTheme : darkTheme,
      fontFamily: monoFontStack(),
      fontSize: settings.terminal.fontSize,
      lineHeight: 1.15,
      // Le clignotement repeint en continu : seulement quand IDEuh a le focus.
      cursorBlink: document.hasFocus(),
      scrollback: settings.terminal.scrollback,
      allowProposedApi: true,
    });
    fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    if (settings.terminal.webglRenderer) webgl = loadWebgl(term);
    loaded = true;

    // La zone de saisie cachée de xterm garde tout ce qui est tapé (WebKitGTK) : vidée après
    // chaque frappe, sinon elle grossit sans fin et chaque saisie ralentit.
    const area = term.textarea;
    area?.addEventListener("input", () => {
      if (!composing) setTimeout(() => !composing && area.value && (area.value = ""), 0);
    });

    // Copier/coller façon terminal Linux : Ctrl+Maj+C / Ctrl+Maj+V. Fichiers copiés et images
    // sont collés par leur chemin (Claude Code joint alors l'image au message).
    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type === "keydown" && ev.keyCode === 229 && !composing) return false;
      if (ev.type !== "keydown" || !ev.ctrlKey || !ev.shiftKey) return true;
      if (ev.code === "KeyC" && term.hasSelection()) {
        void copyText(term.getSelection());
        return false;
      }
      if (ev.code === "KeyV") {
        ev.preventDefault();
        readClipboardForInsert().then((t) => t && term.paste(t), reportError);
        return false;
      }
      return true;
    });

    term.onData((data) => {
      if (exited) {
        if (data === "\r") {
          term.reset();
          backlog = "";
          void start();
        }
        return;
      }
      // Signal de focus envoyé pendant que le programme démarre : le terminal n'est pas encore
      // en mode brut et le renverrait en écho (« ^[[I » affiché en haut de Claude).
      if ((data === "\x1b[I" || data === "\x1b[O") && Date.now() - spawnedAt < 1500) return;
      if (ptyId != null) void api.ptyWrite(ptyId, data);
    });
  }

  function init() {
    createTerm();

    const blink = (on: boolean) => () => loaded && (term.options.cursorBlink = on);
    const [onFocus, onBlur] = [blink(true), blink(false)];
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    onCleanup(() => {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
    });

    // Réglages appliqués à chaud.
    createEffect(
      on(
        () => [effectiveTheme(), monoFontStack(), settings.terminal.fontSize, settings.terminal.scrollback] as const,
        ([theme, fontFamily, fontSize, scrollback]) => {
          if (!loaded) return;
          term.options.theme = theme === "light" ? lightTheme : darkTheme;
          term.options.fontFamily = fontFamily;
          term.options.fontSize = fontSize;
          term.options.scrollback = scrollback;
          fitNow();
          // Le rendu WebGL ne repeint qu'à la prochaine sortie : on force pour le changement de thème.
          term.refresh(0, term.rows - 1);
        },
        { defer: true },
      ),
    );
    createEffect(
      on(
        () => settings.terminal.webglRenderer,
        (enabled) => {
          if (!loaded) return;
          if (enabled && !webgl) webgl = loadWebgl(term);
          if (!enabled && webgl) {
            webgl.dispose();
            webgl = null;
          }
        },
        { defer: true },
      ),
    );

    // Touches mortes (^ puis e) avec ibus sous WebKitGTK : la composition se termine sans
    // avoir commencé (pas de `compositionstart`). xterm relit alors sa zone de saisie depuis
    // une position périmée (à la fin de composition comme à la touche 229) et envoie des
    // caractères tapés plus tôt : « êé ê » pour « ê ». Dans ce cas, xterm ne voit ni la
    // touche ni la fin de composition, et seul le caractère composé part.
    host.addEventListener("compositionstart", () => (composing = true), true);
    host.addEventListener(
      "compositionend",
      (e) => {
        const started = composing;
        composing = false;
        if (started) return;
        e.stopPropagation();
        if (e.data && loaded) term.input(e.data, true);
      },
      true,
    );

    props.expose?.({
      write: (text) => {
        if (ptyId != null) void api.ptyWrite(ptyId, text);
      },
      focus: () => loaded && term.focus(),
      kill: () => {
        if (ptyId != null) void api.ptyKill(ptyId);
      },
    });

    const ro = new ResizeObserver(() => fitNow());
    ro.observe(host);
    fitNow();
    if (!props.lazy || props.visible) void start();

    teardown = () => {
      props.expose?.(null);
      ro.disconnect();
      if (ptyId != null) void api.ptyKill(ptyId);
      if (loaded) term.dispose();
    };
    setReady(true);
  }

  createEffect(() => {
    if (!ready()) return;
    if (props.visible) {
      clearTimeout(unloadTimer);
      unloadTimer = undefined;
      requestAnimationFrame(() => {
        if (disposed) return;
        if (!loaded) reload();
        fitNow();
        if (!started) void start();
        if (props.autoFocus) term.focus();
      });
    } else if (loaded && unloadTimer === undefined) {
      unloadTimer = window.setTimeout(unload, UNLOAD_AFTER);
    }
  });
  onCleanup(() => clearTimeout(unloadTimer));

  /** Caché depuis un moment : xterm (historique, DOM) libéré ; la sortie continue d'arriver
   *  dans `backlog`. */
  function unload() {
    unloadTimer = undefined;
    if (!loaded || props.visible || disposed) return;
    loaded = false;
    webgl = null;
    term.dispose();
    host.replaceChildren();
  }

  /** De nouveau affiché : xterm recréé, la sortie gardée rejouée, puis une taille un instant
   *  différente fait redessiner les programmes plein écran (Claude). */
  function reload() {
    createTerm();
    term.write(backlog);
    if (ptyId != null && term.rows > 2) {
      const id = ptyId;
      void api.ptyResize(id, term.cols, term.rows - 1).then(() =>
        setTimeout(() => {
          ptySize = "";
          syncPtySize();
        }, 60),
      );
    }
  }

  /** Clic droit : copier / coller façon terminal (le menu de WebKit est désactivé). */
  const onContextMenu = (e: MouseEvent) => {
    if (!loaded) return;
    showContextMenu(e, [
      {
        label: t("menu.terminal.copy"),
        hint: shortcutLabel("Ctrl+Shift+C"),
        disabled: !term.hasSelection(),
        action: () => void copyText(term.getSelection()),
      },
      {
        label: t("menu.terminal.paste"),
        hint: shortcutLabel("Ctrl+Shift+V"),
        action: () => readClipboardForInsert().then((text) => text && term.paste(text), reportError),
      },
      "separator",
      { label: t("menu.terminal.selectAll"), action: () => term.selectAll() },
      { label: t("menu.terminal.clear"), action: () => term.clear() },
    ]);
  };

  return (
    <div
      class="terminal-host"
      ref={host}
      style={{ display: props.visible ? "block" : "none" }}
      onContextMenu={onContextMenu}
    />
  );
}
