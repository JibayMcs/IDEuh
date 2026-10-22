// Ressources de la machine (barre de titre, nœuds des graphes) : relevées toutes les deux
// secondes tant que quelqu'un les affiche, par l'onglet visible seulement.
import { createRoot, createSignal } from "solid-js";
import { api, type NodeUsage, type SystemStats } from "./api";
import { isActiveTab, thisTab } from "./projectTabs";
import { state } from "./store";

const PERIOD = 2000;

export const [system, setSystem] = createRoot(() => createSignal<SystemStats | null>(null));

let users = 0;
let timer: number | undefined;

async function tick() {
  timer = undefined;
  if (!users) return;
  const visible = document.visibilityState === "visible" && (!thisTab || isActiveTab());
  if (visible) {
    try {
      setSystem(await api.systemStats(state.project?.root ?? null));
    } catch {
      // Lecture manquée : la suivante rattrapera.
    }
  }
  timer = window.setTimeout(() => void tick(), PERIOD);
}

/** Démarre le relevé tant que la valeur rendue est utilisée ; renvoie de quoi l'arrêter. */
export function watchSystem(): () => void {
  users++;
  if (timer === undefined) void tick();
  return () => {
    users = Math.max(0, users - 1);
  };
}

/** Part d'un nœud en cours (processus dans son worktree), s'il consomme quelque chose. */
export const nodeUsage = (graph: number, node: string): NodeUsage | undefined =>
  system()?.nodes.find((n) => n.root === state.project?.root && n.graphId === graph && n.nodeId === node);

/** Niveau d'occupation d'un disque : avertissement au-delà de 85 %, critique au-delà de 95 %. */
export const diskLevel = (percent: number) => (percent > 95 ? "high" : percent > 85 ? "mid" : "low");

/** Niveau d'une charge en pourcentage, pour la couleur des barres. */
export const loadLevel = (percent: number) => (percent >= 85 ? "high" : percent >= 60 ? "mid" : "low");
