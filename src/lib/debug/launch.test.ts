import { describe, expect, it } from "vitest";
import type { RunConfig } from "../api";
import { adapterFor, cargoPlan, launchArgs, splitCommand } from "./launch";

const config = (command: string): RunConfig => ({ id: "x", name: "x", command, cwd: "", env: {}, kind: "saved" });

describe("lancement du débogage", () => {
  it("découpe une commande", () => {
    expect(splitCommand(`cargo run --bin outil -- "un argument" 'b c' ""`)).toEqual([
      "cargo",
      "run",
      "--bin",
      "outil",
      "--",
      "un argument",
      "b c",
      "",
    ]);
  });

  it("choisit l'adaptateur", () => {
    expect(adapterFor(config("cargo run --bin x"))).toBe("codelldb");
    expect(adapterFor(config("cargo test"))).toBe("codelldb");
    expect(adapterFor(config("cargo build"))).toBeNull();
    expect(adapterFor(config("pnpm run dev"))).toBe("js-debug");
    expect(adapterFor(config("make build"))).toBeNull();
  });

  it("prépare la compilation Rust", () => {
    expect(cargoPlan("cargo run --bin outil -- --verbose")).toEqual({
      build: ["build", "--bin", "outil"],
      args: ["--verbose"],
    });
    expect(cargoPlan("cargo test parse --release")).toEqual({
      build: ["test", "--no-run", "--release"],
      args: ["parse"],
    });
  });

  it("construit la requête launch", () => {
    const rust = launchArgs(config("cargo run --bin outil -- a"), "codelldb", { cwd: "/p", program: "/p/target/x" });
    expect(rust).toMatchObject({ type: "lldb", program: "/p/target/x", args: ["a"], cwd: "/p" });
    const js = launchArgs(config("npm run dev"), "js-debug", { cwd: "/p", nodeBin: "/n/bin", path: "/n/bin:/usr/bin" });
    expect(js).toMatchObject({
      type: "pwa-node",
      runtimeExecutable: "/n/bin/npm",
      runtimeArgs: ["run", "dev"],
      env: { PATH: "/n/bin:/usr/bin" },
    });
    expect(launchArgs(config("pnpm run dev"), "js-debug", { cwd: "/p", nodeBin: "/n/bin" })).toMatchObject({
      runtimeExecutable: "pnpm",
    });
  });
});
