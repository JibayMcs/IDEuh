// Modèle de la disposition des panneaux, sans dépendance : le store en a besoin à sa
// création, et layout.ts (actions) a besoin du store.

/** Zones d'ancrage des panneaux, autour de l'éditeur. */
export type ZoneId = "left" | "right" | "bottom";
/** Panneaux déplaçables d'une zone à l'autre. */
export type ViewId =
  | "files"
  | "changes"
  | "claude"
  | "tasks"
  | "terminal"
  | "problems"
  | "history"
  | "search"
  | "debug"
  | "extensions"
  | "node"
  | "web";
export const VIEWS: ViewId[] = [
  "files",
  "changes",
  "claude",
  "tasks",
  "terminal",
  "problems",
  "history",
  "search",
  "debug",
  "extensions",
  "node",
  "web",
];
/** Zone d'arrivée des panneaux ajoutés depuis l'enregistrement d'une disposition (en bas sinon). */
const NEW_VIEW_ZONE: Partial<Record<ViewId, ZoneId>> = {
  tasks: "right",
  extensions: "right",
  node: "left",
  web: "right",
};
/** Panneaux qui arrivent masqués : le détail d'un nœud ne s'affiche là qu'une fois ancré. */
const NEW_VIEW_HIDDEN: ViewId[] = ["node", "web"];
/** Parmi eux, ceux qui se placent en tête de leur zone (les autres à la fin). */
const NEW_VIEW_FIRST: ViewId[] = ["tasks"];
export const SHOW_KEY = { left: "showLeft", right: "showRight", bottom: "showBottom" } as const;
export interface Layout {
  left: number;
  right: number;
  bottom: number;
  showLeft: boolean;
  showRight: boolean;
  showBottom: boolean;
  /** Zone centrale (éditeur) affichée ; masquée, les panneaux latéraux prennent sa place. */
  showCenter: boolean;
  /** Panneaux de chaque zone, dans l'ordre d'affichage. */
  zones: Record<ZoneId, ViewId[]>;
  /** Panneaux masqués (menu Afficher) : ils gardent leur place dans `zones` pour y revenir. */
  hidden: Partial<Record<ViewId, boolean>>;
  collapsed: Partial<Record<ViewId, boolean>>;
  /** Part de l'espace de la zone occupée par chaque panneau déplié. */
  weights: Partial<Record<ViewId, number>>;
  /** Historique des conversations, en haut du panneau Claude, affiché à la demande. */
  conversationsHeight: number;
  conversationsOpen: boolean;
}

export const LAYOUT_KEY = "ideuh.layout";
export const defaultLayout = (): Layout => ({
  left: 280,
  right: 520,
  bottom: 240,
  showLeft: true,
  showRight: true,
  showBottom: true,
  showCenter: true,
  zones: {
    left: ["files", "changes", "search", "node"],
    right: ["tasks", "claude", "extensions", "web"],
    bottom: ["terminal", "debug", "problems", "history"],
  },
  hidden: { node: true, web: true },
  collapsed: { problems: true, history: true, search: true, debug: true, extensions: true },
  weights: { files: 2, changes: 1, tasks: 2, claude: 3 },
  conversationsHeight: 180,
  conversationsOpen: false,
});

/** Disposition enregistrée → disposition valide (panneaux ajoutés depuis, fichier abîmé…). */
export function normalizeLayout(saved: unknown): Layout {
  const base = defaultLayout();
  try {
    if (!saved || typeof saved !== "object") return base;
    const layout: Layout = { ...base, ...(saved as Partial<Layout>) };
    layout.hidden = { ...(layout.hidden ?? {}) };
    // Mise en page corrompue (panneau inconnu ou en double) : on repart de zéro.
    const placed = Object.values(layout.zones ?? {}).flat();
    if (placed.some((v) => !VIEWS.includes(v)) || new Set(placed).size !== placed.length) return base;
    // Panneaux ajoutés depuis : en tête de leur zone attitrée, sinon à la fin de la zone
    // basse, et repliés, sans toucher au reste.
    for (const v of VIEWS) {
      if (!placed.includes(v)) {
        const zone = NEW_VIEW_ZONE[v];
        layout.zones = !zone
          ? { ...layout.zones, bottom: [...layout.zones.bottom, v] }
          : NEW_VIEW_FIRST.includes(v)
            ? { ...layout.zones, [zone]: [v, ...layout.zones[zone]] }
            : { ...layout.zones, [zone]: [...layout.zones[zone], v] };
        if (NEW_VIEW_HIDDEN.includes(v)) layout.hidden = { ...layout.hidden, [v]: true };
        else layout.collapsed = { ...layout.collapsed, [v]: true };
      }
    }
    return layout;
  } catch {
    return base;
  }
}

export function loadLayout(): Layout {
  try {
    return normalizeLayout(JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "null"));
  } catch {
    return defaultLayout();
  }
}
