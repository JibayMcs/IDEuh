/* @refresh reload */
// En premier : langue de Monaco, à fixer avant le chargement de l'éditeur.
import "./lib/monacoLocale";
import { render } from "solid-js/web";
import "@fontsource-variable/jetbrains-mono";
import "./styles/index.css";
import App from "./App";
import NodeWindow from "./components/NodeWindow";
import { isMainWindow } from "./lib/windowRole";
import { loadSettings } from "./lib/settings";
import { startPerfProbe } from "./lib/perf";
import { installLocalStoreMirror } from "./lib/localStoreMirror";
import { getCurrentWebview } from "@tauri-apps/api/webview";

// Erreurs non rattrapées : visibles dans le terminal de `tauri dev` (Vite relaie la console).
window.addEventListener("error", (e) => console.error("[ideuh] erreur non gérée", e.error ?? e.message));
window.addEventListener("unhandledrejection", (e) => console.error("[ideuh] promesse rejetée", e.reason));

startPerfProbe(getCurrentWebview().label);
// Copie du localStorage dans un fichier, pour la version native (voir lib/localStoreMirror.ts).
installLocalStoreMirror();

// Animations (pastilles, spinners, liens du graphe) en pause quand la fenêtre n'a pas le
// focus ou que l'onglet de projet est caché : sous WebKitGTK sans accélération, chacune
// repeint la page 60 fois par seconde, et l'IDE reste souvent ouvert des heures derrière
// d'autres fenêtres.
const syncAnimations = () =>
  document.documentElement.classList.toggle("anim-paused", document.hidden || !document.hasFocus());
window.addEventListener("focus", syncAnimations);
window.addEventListener("blur", syncAnimations);
document.addEventListener("visibilitychange", syncAnimations);
syncAnimations();

// Réglages avant le premier rendu (thème, polices), et police chargée avant xterm
// qui ne mesure les glyphes qu'une fois, à l'ouverture.
await Promise.all([
  loadSettings().catch((e) => console.error("Réglages illisibles, valeurs par défaut", e)),
  document.fonts.load("13px 'JetBrains Mono Variable'").catch(() => undefined),
]);

// Fenêtre détachée du panneau d'un nœud : seulement ce panneau (voir lib/windowRole.ts).
render(() => (isMainWindow ? <App /> : <NodeWindow />), document.getElementById("root") as HTMLElement);
