/* @refresh reload */
import { render } from "solid-js/web";
import "@fontsource-variable/jetbrains-mono";
import "./styles/index.css";
import App from "./App";
import { loadSettings } from "./lib/settings";

// Réglages avant le premier rendu (thème, polices), et police chargée avant xterm
// qui ne mesure les glyphes qu'une fois, à l'ouverture.
await Promise.all([
  loadSettings().catch((e) => console.error("Réglages illisibles, valeurs par défaut", e)),
  document.fonts.load("13px 'JetBrains Mono Variable'").catch(() => undefined),
]);

render(() => <App />, document.getElementById("root") as HTMLElement);
