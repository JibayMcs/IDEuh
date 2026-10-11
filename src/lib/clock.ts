// Horloge partagée de l'interface, à la seconde : chronos des graphes et des nœuds en cours.
import { createRoot, createSignal } from "solid-js";

const seconds = () => Math.floor(Date.now() / 1000);

/** Heure courante en secondes Unix, mise à jour chaque seconde (pas dans un onglet caché :
 *  rien n'y est affiché, elle se recale quand il redevient visible). */
export const nowSecs = createRoot(() => {
  const [now, setNow] = createSignal(seconds());
  setInterval(() => !document.hidden && setNow(seconds()), 1000);
  document.addEventListener("visibilitychange", () => !document.hidden && setNow(seconds()));
  return now;
});
