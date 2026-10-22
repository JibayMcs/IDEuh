import { describe, expect, it } from "vitest";
import { dialogAnswer } from "./dialogs";

describe("dialogAnswer", () => {
  it("boîte refermable : clic sur le fond et Échap refusent, Entrée confirme (inchangé)", () => {
    for (const focused of ["ok", "cancel", "other"] as const) {
      expect(dialogAnswer("backdrop", { focused })).toBe(false);
      expect(dialogAnswer("escape", { focused })).toBe(false);
      expect(dialogAnswer("enter", { focused })).toBe(true);
    }
  });

  it("boîte non refermable : clic sur le fond et Échap ne répondent rien", () => {
    for (const focused of ["ok", "cancel", "other"] as const) {
      expect(dialogAnswer("backdrop", { dismissible: false, focused })).toBeUndefined();
      expect(dialogAnswer("escape", { dismissible: false, focused })).toBeUndefined();
    }
  });

  it("boîte non refermable : Entrée n'agit que sur le bouton qui a le focus", () => {
    expect(dialogAnswer("enter", { dismissible: false, focused: "ok" })).toBe(true);
    expect(dialogAnswer("enter", { dismissible: false, focused: "cancel" })).toBe(false);
    expect(dialogAnswer("enter", { dismissible: false, focused: "other" })).toBeUndefined();
  });
});
