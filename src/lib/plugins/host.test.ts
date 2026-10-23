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

  it("une page fermée depuis l'IDE disparaît aussi de la liste de son extension", async () => {
    const page = (await dispatch("p1", "browser.open", ["https://example.test/"])) as string;
    closeWebPage(page);
    const ids = ((await dispatch("p1", "browser.list", [])) as { id: string }[]).map((p) => p.id);
    expect(ids).not.toContain(page);
    await expect(dispatch("p1", "browser.close", [page])).rejects.toThrow("page web inconnue");
  });
});
