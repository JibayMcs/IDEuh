import { describe, expect, it } from "vitest";
import { closeWebPage } from "../browser";
import { dispatch, setPlugins, type PluginInfo } from "./host";

const plugin = (id: string, permissions: string[]): PluginInfo => ({
  id,
  path: `/plugins/${id}`,
  builtin: false,
  error: null,
  enabled: true,
  manifest: { name: id, version: "1.0.0", description: "", main: "main.js", permissions, panel: null },
});

describe("API browser des extensions", () => {
  setPlugins([plugin("p1", ["browser"]), plugin("p2", ["browser"]), plugin("sans", [])]);

  it("refuse toute adresse qui n'est pas http(s) complète", async () => {
    for (const url of ["file:///etc/passwd", "javascript:alert(1)", "ideuh://interne", "example.test/page"]) {
      await expect(dispatch("p1", "browser.open", [url])).rejects.toThrow("adresse http ou https attendue");
    }
  });

  it("sans permission browser, aucun appel n'aboutit", async () => {
    await expect(dispatch("sans", "browser.open", ["https://example.test/"])).rejects.toThrow(
      "permission « browser » absente",
    );
  });

  it("une page n'appartient qu'à l'extension qui l'a ouverte", async () => {
    const page = (await dispatch("p1", "browser.open", ["https://example.test/"])) as string;
    expect(await dispatch("p1", "browser.list", [])).toEqual([expect.objectContaining({ id: page })]);
    expect(await dispatch("p2", "browser.list", [])).toEqual([]);
    await expect(dispatch("p2", "browser.close", [page])).rejects.toThrow("page web inconnue");
    await expect(dispatch("p2", "browser.toggle", [page])).rejects.toThrow("page web inconnue");
  });

  it("le panneau web appartient à l'extension qui l'occupe", async () => {
    const panel = (await dispatch("p1", "browser.open", ["https://example.test/", { placement: "panel" }])) as string;
    await expect(dispatch("p2", "browser.open", ["https://autre.test/", { placement: "panel" }])).rejects.toThrow(
      "panneau web est occupé",
    );
    await expect(dispatch("p2", "browser.close", [panel])).rejects.toThrow("page web inconnue");
    await expect(dispatch("p2", "browser.toggle", [panel])).rejects.toThrow("page web inconnue");
    // Le propriétaire peut le rouvrir (même page) ; une fois fermé, une autre extension peut le
    // prendre, avec une nouvelle page.
    await expect(dispatch("p1", "browser.open", ["https://example.test/b", { placement: "panel" }])).resolves.toBe(
      panel,
    );
    await dispatch("p1", "browser.close", [panel]);
    const other = (await dispatch("p2", "browser.open", ["https://autre.test/", { placement: "panel" }])) as string;
    expect(other).not.toBe(panel);
    expect(await dispatch("p1", "browser.list", [])).not.toContainEqual(expect.objectContaining({ id: panel }));
    // Une page d'une autre extension ne peut pas être déplacée dans le panneau occupé.
    const tab = (await dispatch("p1", "browser.open", ["https://example.test/c"])) as string;
    await expect(dispatch("p1", "browser.move", [tab, "panel"])).rejects.toThrow("panneau web est occupé");
    await dispatch("p1", "browser.close", [tab]);
    await dispatch("p2", "browser.close", [other]);
  });

  it("accepte les trois emplacements et refuse les autres", async () => {
    await expect(dispatch("p1", "browser.open", ["https://example.test/", { placement: "ailleurs" }])).rejects.toThrow(
      "placement inconnu",
    );
    const page = (await dispatch("p1", "browser.open", ["https://example.test/", { placement: "window" }])) as string;
    expect(await dispatch("p1", "browser.list", [])).toContainEqual(
      expect.objectContaining({ id: page, placement: "window" }),
    );
    await dispatch("p1", "browser.close", [page]);
  });

  it("déplace ses pages d'un emplacement à l'autre, en gardant leur identifiant", async () => {
    const page = (await dispatch("p1", "browser.open", ["https://example.test/"])) as string;
    const placementOf = async () =>
      ((await dispatch("p1", "browser.list", [])) as { id: string; placement: string }[]).find((p) => p.id === page)
        ?.placement;
    expect(await placementOf()).toBe("tab");
    await dispatch("p1", "browser.move", [page, "panel"]);
    expect(await placementOf()).toBe("panel");
    await dispatch("p1", "browser.move", [page, "tab"]);
    expect(await placementOf()).toBe("tab");
    await expect(dispatch("p1", "browser.move", [page, "ailleurs"])).rejects.toThrow("placement inconnu");
    await expect(dispatch("p2", "browser.move", [page, "panel"])).rejects.toThrow("page web inconnue");
    await dispatch("p1", "browser.close", [page]);
  });

  it("une page fermée depuis l'IDE disparaît aussi de la liste de son extension", async () => {
    const page = (await dispatch("p1", "browser.open", ["https://example.test/"])) as string;
    closeWebPage(page);
    const ids = ((await dispatch("p1", "browser.list", [])) as { id: string }[]).map((p) => p.id);
    expect(ids).not.toContain(page);
    await expect(dispatch("p1", "browser.close", [page])).rejects.toThrow("page web inconnue");
  });
});
