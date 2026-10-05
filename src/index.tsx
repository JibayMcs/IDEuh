/* @refresh reload */
import { render } from "solid-js/web";
import "@fontsource-variable/jetbrains-mono";
import "./styles.css";
import App from "./App";

// xterm mesure la police une seule fois à l'ouverture : elle doit être chargée avant.
await document.fonts.load("13px 'JetBrains Mono Variable'").catch(() => undefined);

render(() => <App />, document.getElementById("root") as HTMLElement);
