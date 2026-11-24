import { createEffect, onCleanup, onMount } from "solid-js";

/** Pagination incrémentale : tranche affichée au départ puis agrandie quand on approche du bas. */
export const MEDIA_PAGE = 60;

/**
 * Sentinelle placée sous une liste : quand elle devient visible (défilement), `onMore` est appelé.
 * `count` (taille actuelle de la tranche) relance l'observation, pour enchaîner les tranches si
 * la sentinelle reste visible après l'ajout.
 */
export default function LoadMore(props: { count: number; onMore: () => void }) {
  let el!: HTMLDivElement;
  let io: IntersectionObserver | undefined;
  onMount(() => {
    if (typeof IntersectionObserver === "undefined") return;
    io = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && props.onMore(), {
      rootMargin: "240px",
    });
    io.observe(el);
  });
  createEffect(() => {
    void props.count;
    if (!io) return;
    io.unobserve(el);
    io.observe(el);
  });
  onCleanup(() => io?.disconnect());
  return <div ref={el} class="media-more" aria-hidden="true" />;
}
