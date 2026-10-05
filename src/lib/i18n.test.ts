import { afterEach, describe, expect, it } from "vitest";
import { lang, t } from "./i18n";
import { setSettingsStore } from "./settings";

const use = (language: "fr" | "en") => setSettingsStore("appearance", "language", language);

describe("traductions", () => {
  afterEach(() => use("fr"));

  it("suit la langue choisie", () => {
    use("fr");
    expect(lang()).toBe("fr");
    expect(t("common.views.changes")).toBe("Modifications");
    use("en");
    expect(t("common.views.changes")).toBe("Changes");
  });

  it("remplace les paramètres", () => {
    use("en");
    expect(t("common.time.minutesAgo", { n: 5 })).toBe("5 min ago");
  });

  it("accorde le pluriel selon la langue (0 est singulier en français)", () => {
    use("fr");
    expect(t("git.changes.filesToCommit", { count: 0, checked: 0 })).toMatch(/fichier /);
    expect(t("git.changes.filesToCommit", { count: 2, checked: 2 })).toMatch(/fichiers /);
    use("en");
    expect(t("git.changes.filesToCommit", { count: 0, checked: 0 })).toMatch(/files /);
    expect(t("git.changes.filesToCommit", { count: 1, checked: 1 })).toMatch(/file /);
  });

  it("rend la clé quand elle manque", () => {
    expect(t("nulle.part")).toBe("nulle.part");
  });
});
