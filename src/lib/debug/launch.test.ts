import { describe, expect, it } from "vitest";
import type { RunConfig } from "../api";
import { adapterFor, cargoPlan, dotnetPlan, launchArgs, pickAssembly, splitCommand } from "./launch";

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
    expect(adapterFor(config("dotnet build Aera.sln -v quiet && godot --path ."))).toBe("netcoredbg");
    expect(adapterFor(config("/opt/Godot_v4.7-stable_mono --path ."))).toBe("netcoredbg");
    expect(adapterFor(config("dotnet run --project src/Outil"))).toBe("netcoredbg");
    expect(adapterFor(config("dotnet test"))).toBeNull();
    expect(adapterFor(config("make && godot --path ."))).toBeNull();
  });

  it("prépare un jeu Godot ou un programme .NET", () => {
    expect(dotnetPlan("dotnet build Aera.sln -v quiet --nologo && godot --path . -- --workshop")).toEqual({
      build: ["build", "Aera.sln"],
      host: "godot",
      args: ["--path", ".", "--", "--workshop"],
    });
    expect(dotnetPlan("godot --path .")).toEqual({ build: null, host: "godot", args: ["--path", "."] });
    expect(dotnetPlan("dotnet run -p src/Outil/Outil.csproj -c Release --no-restore -- a b")).toEqual({
      build: ["build", "src/Outil/Outil.csproj", "-c", "Release"],
      project: "src/Outil/Outil.csproj",
      args: ["a", "b"],
    });
    const outputs = [
      { project: "Lib", path: "/p/Lib.dll" },
      { project: "Outil", path: "/p/Outil.dll" },
      { project: "Tests", path: "/p/Tests.dll" },
    ];
    expect(pickAssembly(outputs, "src/Outil/Outil.csproj")).toBe("/p/Outil.dll");
    expect(pickAssembly(outputs, "")).toBe("/p/Tests.dll");
    expect(pickAssembly([], "")).toBeNull();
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
    const godot = launchArgs(config("dotnet build A.sln && godot --path ."), "netcoredbg", {
      cwd: "/p",
      program: "/h/.local/bin/godot",
    });
    expect(godot).toMatchObject({ type: "coreclr", program: "/h/.local/bin/godot", args: ["--path", "."], cwd: "/p" });
    expect(launchArgs(config("pnpm run dev"), "js-debug", { cwd: "/p", nodeBin: "/n/bin" })).toMatchObject({
      runtimeExecutable: "pnpm",
    });
  });
});
