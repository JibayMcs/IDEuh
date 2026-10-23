import { describe, expect, it } from "vitest";
import { closeWebPage } from "../browser";
import { dispatch, setPlugins, type PluginInfo } from "./host";

const plugin = (id: string, permissions: string[]): PluginInfo => ({
  id,
  path: `/plugins/${id}`,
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
    // Le propriétaire peut le rouvrir ; une fois fermé, une autre extension peut le prendre.
    await dispatch("p1", "browser.open", ["https://example.test/b", { placement: "panel" }]);
    await dispatch("p1", "browser.close", [panel]);
    await expect(dispatch("p2", "browser.open", ["https://autre.test/", { placement: "panel" }])).resolves.toBe(panel);
    expect(await dispatch("p1", "browser.list", [])).not.toContainEqual(expect.objectContaining({ id: panel }));
    await dispatch("p2", "browser.close", [panel]);
  });

  it("une page fermée depuis l'IDE disparaît aussi de la liste de son extension", async () => {
    const page = (await dispatch("p1", "browser.open", ["https://example.test/"])) as string;
    closeWebPage(page);
    const ids = ((await dispatch("p1", "browser.list", [])) as { id: string }[]).map((p) => p.id);
    expect(ids).not.toContain(page);
    await expect(dispatch("p1", "browser.close", [page])).rejects.toThrow("page web inconnue");
  });
});
