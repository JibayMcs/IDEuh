import { describe, expect, it } from "vitest";
import {
  isPageId,
  mergeWindowPages,
  newPageId,
  planMove,
  reorderIds,
  restoredProjectPages,
  savedProjectPages,
  type WebPage,
} from "./webPages";

const page = (id: string, placement: WebPage["placement"], extra: Partial<WebPage> = {}): WebPage => ({
  id,
  url: `https://${id}.test/`,
  placement,
  loading: false,
  ...extra,
});

describe("identifiants de page", () => {
  it("sont sûrs pour un nom de vue et ne viennent pas d'un compteur", () => {
    const a = newPageId();
    const b = newPageId();
    expect(isPageId(a)).toBe(true);
    expect(a).not.toBe(b);
    expect(newPageId(() => "1234-5678-abcd")).toBe("p12345678abcd");
  });
  it("refusent ce qui ne peut pas nommer une vue", () => {
    for (const bad of ["", "a b", "../x", "é", 3, null, "x".repeat(65)]) expect(isPageId(bad), String(bad)).toBe(false);
  });
});

describe("onglets globaux reçus de Rust", () => {
  it("ajoute ceux qui manquent, dans l'ordre de la barre, après les pages du projet", () => {
    const { pages, removed } = mergeWindowPages(
      [page("t", "tab")],
      [
        { id: "g2", url: "https://g2.test/", title: "Deux" },
        { id: "g1", url: "https://g1.test/", title: null },
      ],
    );
    expect(pages.map((p) => [p.id, p.placement])).toEqual([
      ["t", "tab"],
      ["g2", "window"],
      ["g1", "window"],
    ]);
    expect(pages[1].title).toBe("Deux");
    expect(pages[2].title).toBeUndefined();
    expect(removed).toEqual([]);
  });

  it("garde l'état local d'une page connue (titre, chargement)", () => {
    const local = page("g", "window", { title: "Titre local", loading: true });
    const { pages } = mergeWindowPages([local], [{ id: "g", url: "https://g.test/", title: "Ancien" }]);
    expect(pages).toEqual([local]);
  });

  it("rend ceux qui ont disparu (fermés ou déplacés depuis un autre onglet de projet)", () => {
    const { pages, removed } = mergeWindowPages(
      [page("g1", "window"), page("g2", "window")],
      [{ id: "g2", url: "https://g2.test/" }],
    );
    expect(pages.map((p) => p.id)).toEqual(["g2"]);
    expect(removed).toEqual(["g1"]);
  });

  it("laisse une page déjà déplacée ici, même si Rust la liste encore", () => {
    const { pages, removed } = mergeWindowPages([page("g", "tab")], [{ id: "g", url: "https://g.test/" }]);
    expect(pages).toEqual([page("g", "tab")]);
    expect(removed).toEqual([]);
  });
});

describe("déplacement", () => {
  it("change seulement l'emplacement : même identifiant, même adresse", () => {
    const before = [page("a", "window", { title: "A" }), page("b", "tab")];
    const { pages, displaced } = planMove(before, "a", "tab");
    expect(pages[0]).toEqual({ ...before[0], placement: "tab" });
    expect(pages[1]).toEqual(before[1]);
    expect(displaced).toBeNull();
    // Le registre d'origine n'est pas modifié.
    expect(before[0].placement).toBe("window");
  });

  it("le panneau garde une page : celle qui l'occupait part dans un onglet de l'éditeur", () => {
    const { pages, displaced } = planMove([page("a", "window"), page("p", "panel")], "a", "panel");
    expect(displaced).toBe("p");
    expect(pages.map((p) => [p.id, p.placement])).toEqual([
      ["a", "panel"],
      ["p", "tab"],
    ]);
  });

  it("une page déjà dans le panneau n'en déloge aucune", () => {
    expect(planMove([page("p", "panel")], "p", "panel").displaced).toBeNull();
  });
});

describe("pages enregistrées d'un projet", () => {
  it("n'enregistre pas les onglets globaux ni l'état de chargement", () => {
    const saved = savedProjectPages([
      page("g", "window"),
      page("t", "tab", { title: "T", loading: true }),
      page("p", "panel"),
    ]);
    expect(saved).toEqual([
      { id: "t", url: "https://t.test/", title: "T", placement: "tab" },
      { id: "p", url: "https://p.test/", title: undefined, placement: "panel" },
    ]);
  });

  it("relit une session : aller-retour sans perte", () => {
    const pages = [page("t", "tab", { title: "T" }), page("p", "panel")];
    expect(restoredProjectPages(JSON.parse(JSON.stringify(savedProjectPages(pages))))).toEqual(pages);
  });

  it("écarte les entrées invalides et garde une seule page dans le panneau", () => {
    const restored = restoredProjectPages([
      { id: "a", url: "https://a.test/", placement: "panel" },
      { id: "b", url: "https://b.test/", placement: "panel" },
      { id: "a", url: "https://autre.test/", placement: "tab" },
      { id: "../x", url: "https://x.test/", placement: "tab" },
      { id: "f", url: "file:///etc/passwd", placement: "tab" },
      { id: "g", url: "https://g.test/", placement: "window" },
      null,
    ]);
    expect(restored.map((p) => [p.id, p.placement])).toEqual([
      ["a", "panel"],
      ["b", "tab"],
    ]);
    expect(restoredProjectPages(undefined)).toEqual([]);
    expect(restoredProjectPages({})).toEqual([]);
  });
});

describe("ordre des onglets globaux", () => {
  it("dépose l'onglet glissé à la place de la cible", () => {
    expect(reorderIds(["a", "b", "c"], "a", "c")).toEqual(["b", "c", "a"]);
    expect(reorderIds(["a", "b", "c"], "c", "a")).toEqual(["c", "a", "b"]);
  });
  it("ne change rien pour un onglet inconnu ou déposé sur lui-même", () => {
    const ids = ["a", "b"];
    expect(reorderIds(ids, "a", "a")).toBe(ids);
    expect(reorderIds(ids, "x", "a")).toBe(ids);
  });
});
