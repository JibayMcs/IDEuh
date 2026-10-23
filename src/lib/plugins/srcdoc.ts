// Document d'une extension : son script s'exécute dans une iframe sandboxée (origine
// opaque, sans accès à Tauri ni au reste de l'interface), avec un objet global `ideuh` qui
// relaie chaque appel à l'IDE par messages (voir host.ts).

/** Script d'amorçage placé avant celui de l'extension. */
const BOOTSTRAP = `
(() => {
  let seq = 0;
  const pending = new Map();
  const commands = new Map();
  const listeners = new Map();
  const post = (msg) => parent.postMessage({ ideuh: 1, ...msg }, "*");
  const call = (method, ...args) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      post({ type: "call", id, method, args });
    });
  addEventListener("message", (e) => {
    const m = e.data;
    if (!m || m.ideuh !== 1 || e.source !== parent) return;
    if (m.type === "reply") {
      const p = pending.get(m.id);
      if (!p) return;
      pending.delete(m.id);
      m.error ? p.reject(new Error(m.error)) : p.resolve(m.value);
    } else if (m.type === "command") {
      const run = commands.get(m.command);
      Promise.resolve()
        .then(() => run && run())
        .catch((err) => post({ type: "error", message: String(err && err.stack || err) }));
    } else if (m.type === "event") {
      for (const f of listeners.get(m.event) || []) {
        try { f(m.payload); } catch (err) { post({ type: "error", message: String(err && err.stack || err) }); }
      }
    }
  });
  addEventListener("error", (e) => post({ type: "error", message: String(e.error && e.error.stack || e.message) }));
  addEventListener("unhandledrejection", (e) => post({ type: "error", message: String(e.reason && e.reason.stack || e.reason) }));
  globalThis.ideuh = Object.freeze({
    notify: (message, kind) => call("notify", String(message), kind === "info" ? "info" : "error"),
    commands: {
      register: (c) => {
        commands.set(c.id, c.run);
        return call("commands.register", { id: String(c.id), title: String(c.title) });
      },
    },
    project: { root: () => call("project.root") },
    editor: {
      activeFile: () => call("editor.activeFile"),
      selection: () => call("editor.selection"),
      text: () => call("editor.text"),
      open: (path, line) => call("editor.open", path, line),
    },
    fs: {
      readFile: (path) => call("fs.readFile", path),
      listFiles: () => call("fs.listFiles"),
    },
    terminal: { run: (command, title) => call("terminal.run", command, title) },
    browser: {
      open: (url, options) => call("browser.open", String(url), options && { placement: options.placement, title: options.title }),
      move: (id, placement) => call("browser.move", id, placement),
      toggle: (id) => call("browser.toggle", id),
      close: (id) => call("browser.close", id),
      list: () => call("browser.list"),
    },
    storage: {
      get: (key) => call("storage.get", String(key)),
      set: (key, value) => call("storage.set", String(key), value),
    },
    panel: { show: () => call("panel.show") },
    events: {
      on: (event, f) => {
        if (!listeners.has(event)) {
          listeners.set(event, []);
          call("events.subscribe", event);
        }
        listeners.get(event).push(f);
      },
    },
  });
})();
`;

/** Variables de thème de l'IDE recopiées dans le document de l'extension. */
const THEME_VARS = [
  "--bg",
  "--bg-panel",
  "--bg-hover",
  "--text",
  "--text-dim",
  "--accent",
  "--border-soft",
  "--danger",
];

export function pluginDocument(code: string, theme: Record<string, string>): string {
  const vars = THEME_VARS.map((v) => `${v}: ${theme[v] ?? "inherit"};`).join(" ");
  // Un `</script>` dans le code fermerait la balise : on le neutralise.
  const safe = code.replace(/<\/script/gi, "<\\/script");
  return `<!doctype html><html><head><meta charset="utf-8"><style>
:root { ${vars} color-scheme: dark light; }
body { margin: 8px; font: 13px system-ui, sans-serif; color: var(--text); background: var(--bg-panel); }
a { color: var(--accent); }
button { font: inherit; color: var(--text); background: var(--bg-hover); border: 1px solid var(--border-soft); border-radius: 4px; padding: 3px 10px; }
</style></head><body><script>${BOOTSTRAP}</script><script type="module">${safe}</script></body></html>`;
}

export function currentTheme(): Record<string, string> {
  const style = getComputedStyle(document.documentElement);
  return Object.fromEntries(THEME_VARS.map((v) => [v, style.getPropertyValue(v).trim()]));
}
