import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (p: string) => `asset://localhost${p}` }));

import { mediaKind, mediaSrc } from "./media";

describe("aperçu des médias", () => {
  it("reconnaît images, vidéos et sons à l'extension", () => {
    expect(mediaKind("/p/assets/Logo.PNG")).toBe("image");
    expect(mediaKind("/p/clip.webm")).toBe("video");
    expect(mediaKind("/p/son.ogg")).toBe("audio");
    expect(mediaKind("/p/icon.svg")).toBeNull();
    expect(mediaKind("/p/main.rs")).toBeNull();
    expect(mediaKind("/p/.png")).toBeNull();
    expect(mediaKind("/p/png")).toBeNull();
  });

  it("change d'adresse quand le fichier est modifié", () => {
    expect(mediaSrc("/p/a.png")).toBe("asset://localhost/p/a.png");
    expect(mediaSrc("/p/a.png", 42)).toBe("asset://localhost/p/a.png?v=42");
  });
});
