import { createEffect, onCleanup, onMount } from "solid-js";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import { api } from "../lib/api";
import { reportError } from "../lib/store";

export interface TerminalProps {
  /** Commande à lancer (rappelée à chaque relance). `program` absent = shell utilisateur. */
  command: () => Promise<{ program?: string; args?: string[] }>;
  cwd: string;
  visible: boolean;
  /** Donner le focus au terminal dès qu'il devient visible. */
  autoFocus?: boolean;
  onExit?: (code: number | null) => void;
}

const theme = {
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

/**
 * Le rendu WebGL est bien plus rapide, mais pas toujours fiable sous WebKitGTK :
 * `localStorage["ideeuh.webgl"] = "off"` force le rendu DOM.
 */
function tryWebgl(term: XTerm) {
  if (localStorage.getItem("ideeuh.webgl") === "off") return;
  try {
    const webgl = new WebglAddon();
    webgl.onContextLoss(() => webgl.dispose());
    term.loadAddon(webgl);
  } catch (e) {
    console.warn("WebGL indisponible, rendu DOM", e);
  }
}

export default function Terminal(props: TerminalProps) {
  let host!: HTMLDivElement;
  let term: XTerm;
  let fit: FitAddon;
  let ptyId: number | null = null;
  let exited = false;
  let disposed = false;

  async function start() {
    exited = false;
    try {
      const cmd = await props.command();
      if (disposed) return;
      const id = await api.ptySpawn(
        { program: cmd.program, args: cmd.args ?? [], cwd: props.cwd, cols: term.cols, rows: term.rows },
        (ev) => {
          if (ev.event === "output") {
            term.write(ev.data);
          } else {
            ptyId = null;
            exited = true;
            const code = ev.data.code;
            term.write(`\r\n\x1b[90m[processus terminé${code != null ? ` (code ${code})` : ""} - Entrée pour relancer]\x1b[0m\r\n`);
            props.onExit?.(code);
          }
        },
      );
      if (disposed) {
        void api.ptyKill(id);
        return;
      }
      ptyId = id;
    } catch (e) {
      exited = true;
      term.write(`\r\n\x1b[31m${String(e)}\x1b[0m\r\n\x1b[90m[Entrée pour réessayer]\x1b[0m\r\n`);
      reportError(e);
    }
  }

  function fitNow() {
    // Un panneau masqué (display: none) a une taille nulle : rien à ajuster.
    if (!host.offsetWidth || !host.offsetHeight) return;
    const before = `${term.cols}x${term.rows}`;
    fit.fit();
    if (ptyId != null && before !== `${term.cols}x${term.rows}`) {
      void api.ptyResize(ptyId, term.cols, term.rows);
    }
  }

  onMount(() => {
    term = new XTerm({
      theme,
      fontFamily: "'JetBrains Mono Variable', 'JetBrains Mono', 'DejaVu Sans Mono', monospace",
      fontSize: 13,
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 10000,
      allowProposedApi: true,
    });
    fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    tryWebgl(term);

    // Copier/coller façon terminal Linux : Ctrl+Maj+C / Ctrl+Maj+V.
    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== "keydown" || !ev.ctrlKey || !ev.shiftKey) return true;
      if (ev.code === "KeyC" && term.hasSelection()) {
        void navigator.clipboard.writeText(term.getSelection());
        return false;
      }
      if (ev.code === "KeyV") {
        ev.preventDefault();
        navigator.clipboard.readText().then((t) => term.paste(t), reportError);
        return false;
      }
      return true;
    });

    term.onData((data) => {
      if (exited) {
        if (data === "\r") {
          term.reset();
          void start();
        }
        return;
      }
      if (ptyId != null) void api.ptyWrite(ptyId, data);
    });

    const ro = new ResizeObserver(() => fitNow());
    ro.observe(host);
    fitNow();
    void start();

    onCleanup(() => {
      disposed = true;
      ro.disconnect();
      if (ptyId != null) void api.ptyKill(ptyId);
      term.dispose();
    });
  });

  createEffect(() => {
    if (props.visible) {
      requestAnimationFrame(() => {
        fitNow();
        if (props.autoFocus) term.focus();
      });
    }
  });

  return <div class="terminal-host" ref={host} style={{ display: props.visible ? "block" : "none" }} />;
}
