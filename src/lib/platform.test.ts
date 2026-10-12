import { describe, expect, it } from "vitest";
import { windowsUriPath } from "./platform";

describe("windowsUriPath", () => {
  it("retire la barre initiale et met le lecteur en majuscule", () => {
    expect(windowsUriPath("/c:/Users/moi/a.ts")).toBe("C:/Users/moi/a.ts");
    expect(windowsUriPath("/D:/projet")).toBe("D:/projet");
    expect(windowsUriPath("/c:")).toBe("C:/");
  });

  it("laisse les chemins Unix intacts", () => {
    expect(windowsUriPath("/home/moi/a.ts")).toBe("/home/moi/a.ts");
    expect(windowsUriPath("/")).toBe("/");
  });
});
