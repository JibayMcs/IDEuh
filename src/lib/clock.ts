// Horloge partagée de l'interface, à la seconde : chronos des graphes et des nœuds en cours.
import { createRoot, createSignal } from "solid-js";

const seconds = () => Math.floor(Date.now() / 1000);

/** Heure courante en secondes Unix, mise à jour chaque seconde. */
export const nowSecs = createRoot(() => {
  const [now, setNow] = createSignal(seconds());
  setInterval(() => setNow(seconds()), 1000);
  return now;
});
