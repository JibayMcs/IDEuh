import { describe, expect, it } from "vitest";
import { parseConflicts, resolveIn } from "./conflicts";

const text = [
  "avant",
  "<<<<<<< HEAD",
  "nous",
  "=======",
  "eux",
  "eux 2",
  ">>>>>>> feature",
  "milieu",
  "<<<<<<< HEAD",
  "a",
  "||||||| base",
  "commun",
  "=======",
  "b",
  ">>>>>>> feature",
  "après",
].join("\n");

describe("conflits", () => {
  it("trouve les blocs, style diff3 compris", () => {
    expect(parseConflicts(text.split("\n"))).toEqual([
      { start: 2, mid: 4, end: 7 },
      { start: 9, base: 11, mid: 13, end: 15 },
    ]);
    expect(parseConflicts(["<<<<<<< x", "a", "fin"])).toEqual([]);
  });

  it("résout un bloc à la fois", () => {
    expect(resolveIn(text, 0, "theirs").split("\n").slice(0, 4)).toEqual(["avant", "eux", "eux 2", "milieu"]);
    const both = resolveIn(text, 1, "both").split("\n");
    expect(both.slice(-4)).toEqual(["milieu", "a", "b", "après"]);
    expect(parseConflicts(resolveIn(resolveIn(text, 1, "ours"), 0, "ours").split("\n"))).toEqual([]);
    expect(resolveIn("a\r\n<<<<<<< x\r\nn\r\n=======\r\ne\r\n>>>>>>> y\r\nb", 0, "ours")).toBe("a\r\nn\r\nb");
  });
});
