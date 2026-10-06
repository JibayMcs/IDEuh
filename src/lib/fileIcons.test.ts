import { describe, expect, it } from "vitest";
import { fileIconKey, hasIcon, mappedIcons } from "./fileIcons";
import { setSettingsStore } from "./settings";

const icon = fileIconKey;

describe("icônes de fichiers", () => {
  it("par extension, nom ou suffixe", () => {
    setSettingsStore("appearance", "theme", "light");
    expect(icon("store.ts")).toBe("typeScript");
    expect(icon("App.tsx")).toBe("react");
    expect(icon("vite-env.d.ts")).toBe("typeScript");
    expect(icon("Cargo.toml")).toBe("rust");
    expect(icon("Dockerfile.prod")).toBe("docker");
    expect(icon(".env.local")).toBe("properties");
    expect(icon("README")).toBe("text");
    expect(icon("archive.inconnue")).toBe("unknown");
    expect(icon("joueur.gd")).toBe("godot");
    expect(icon("project.godot")).toBe("godot");
  });

  it("dossiers comme dans JetBrains", () => {
    setSettingsStore("appearance", "theme", "light");
    expect(icon("src", true)).toBe("sourceRoot");
    expect(icon("tests", true)).toBe("testRoot");
    expect(icon("node_modules", true, true)).toBe("excludeRoot");
    expect(icon("docs", true)).toBe("folder");
  });

  it("chaque icône des correspondances existe bien dans src/assets/file-icons", () => {
    const missing = [...mappedIcons(), "folder", "excludeRoot", "unknown", "text"].filter((i) => !hasIcon(i));
    expect(missing).toEqual([]);
  });

  it("variante sombre quand elle existe", () => {
    setSettingsStore("appearance", "theme", "dark");
    expect(icon("store.ts")).toBe("typeScript_dark");
    // Pas de variante sombre pour React : la claire sert aux deux thèmes.
    expect(icon("App.tsx")).toBe("react");
  });
});
