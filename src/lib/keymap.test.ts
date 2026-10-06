import { describe, expect, it } from "vitest";
import { commandFor, comboOf, conflicts, keymap, normalizeCombo } from "./keymap";

const ev = (key: string, code: string, mods: { ctrl?: boolean; alt?: boolean; shift?: boolean } = {}) => ({
  key,
  code,
  ctrlKey: !!mods.ctrl,
  altKey: !!mods.alt,
  shiftKey: !!mods.shift,
  metaKey: false,
});

describe("raccourcis", () => {
  it("lit les combinaisons, chiffres par position (AZERTY)", () => {
    expect(comboOf(ev("P", "KeyP", { ctrl: true, shift: true }))).toBe("Ctrl+Shift+P");
    expect(comboOf(ev("&", "Digit1", { alt: true }))).toBe("Alt+1");
    expect(comboOf(ev(",", "Comma", { ctrl: true }))).toBe("Ctrl+,");
    expect(comboOf(ev("F12", "F12", { alt: true }))).toBe("Alt+F12");
    expect(comboOf(ev("Control", "ControlLeft", { ctrl: true }))).toBeNull();
  });

  it("normalise ce qui est saisi", () => {
    expect(normalizeCombo("maj+ctrl+p")).toBe("Ctrl+Shift+P");
    expect(normalizeCombo("Ctrl++")).toBe("Ctrl++");
    expect(normalizeCombo("Hyper+P")).toBeNull();
  });

  it("réglages : remplacement, plusieurs combinaisons, désactivation, conflits", () => {
    const map = keymap({
      "file.save": "Ctrl+Alt+S Ctrl+S",
      "app.preferences": "Ctrl+, Alt+P",
      palette: "",
      "tab.close": "Ctrl+P",
    });
    expect(map["file.save"]).toEqual(["Ctrl+Alt+S", "Ctrl+S"]);
    expect(map["palette"]).toEqual([]);
    expect(map["app.preferences"]).toEqual(["Ctrl+,", "Alt+P"]);
    expect(commandFor("Ctrl+Shift+P", map)).toBeNull();
    expect(commandFor("Ctrl+Alt+S", map)).toBe("file.save");
    expect(commandFor("Alt+1", map)).toBe("view.files");
    expect(conflicts(map).get("Ctrl+P")).toEqual(["file.quickOpen", "tab.close"]);
    expect(conflicts(keymap({})).size).toBe(0);
  });
});
