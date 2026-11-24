// Mise à jour au plus une fois par image (requestAnimationFrame), pour les gestes de souris qui
// envoient plusieurs positions entre deux images.

/**
 * `schedule` programme `run` pour la prochaine image, sans rien ajouter si elle l'est déjà ;
 * `cancel` efface l'image prévue (fin du geste : la mise à jour finale est faite directement).
 */
export function frameScheduler(run: () => void) {
  let id = 0;
  return {
    schedule() {
      id ||= requestAnimationFrame(() => {
        id = 0;
        run();
      });
    },
    cancel() {
      if (id) cancelAnimationFrame(id);
      id = 0;
    },
  };
}
