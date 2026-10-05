// Fermeture des éléments flottants (menus, listes déroulantes, boîtes de recherche) :
// clic en dehors et touche Échap.
import { onCleanup, onMount } from "solid-js";

/** Élément ou sélecteur CSS dont les clics ne ferment pas l'élément flottant. */
type Inside = Element | string | null | undefined;

/**
 * Appelle `close` au clic en dehors des éléments `inside` (l'élément flottant, et en
 * général le bouton qui l'ouvre : sinon ce clic fermerait puis rouvrirait aussitôt),
 * et sur Échap (`escape: false` si le composant gère Échap lui-même). En phase de
 * capture, pour passer avant Monaco et xterm qui arrêtent parfois les événements.
 * À appeler dans le composant concerné : les écouteurs vivent autant que lui.
 */
export function dismissOnOutside(close: () => void, inside: () => Inside[], options: { escape?: boolean } = {}) {
  const onDown = (e: MouseEvent) => {
    const target = e.target as Element | null;
    if (!target) return;
    const hit = inside().some((i) => i && (typeof i === "string" ? target.closest?.(i) : i.contains(target)));
    if (!hit) close();
  };
  const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
  const escape = options.escape !== false;
  onMount(() => {
    document.addEventListener("mousedown", onDown, true);
    if (escape) window.addEventListener("keydown", onKey, true);
  });
  onCleanup(() => {
    document.removeEventListener("mousedown", onDown, true);
    if (escape) window.removeEventListener("keydown", onKey, true);
  });
}
