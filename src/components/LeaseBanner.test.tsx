import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { emit, mockBackend } from "../test/backend";
import { setState } from "../lib/store";
import LeaseBanner from "./LeaseBanner";

let root: HTMLDivElement;
let dispose: () => void;
const banner = () => root.querySelector(".lease-banner");
const warning = () => root.querySelector(".lease-warning");

beforeEach(() => {
  vi.clearAllMocks();
  setState({ project: null });
  emit("lease:changed", null);
  emit("lease:warning", null);
  root = document.createElement("div");
  dispose = render(() => <LeaseBanner />, root);
});

afterEach(() => dispose());

describe("bandeau du bail", () => {
  it("absent quand le projet n'est pas piloté ailleurs", async () => {
    const backend = mockBackend({ project_lease: () => null });
    setState({ project: { root: "/p", name: "p" } });
    await vi.waitFor(() => expect(backend.argsOf("project_lease")).toHaveLength(1));
    expect(banner()).toBeNull();
  });

  it("affiche le PID de l'instance qui pilote, puis disparaît quand le bail est libéré", async () => {
    mockBackend({ project_lease: () => ({ pid: 4242, app: "IDEuh" }) });
    setState({ project: { root: "/p", name: "p" } });
    await vi.waitFor(() => expect(banner()?.textContent).toContain("4242"));
    expect(banner()?.getAttribute("role")).toBe("status");

    emit("lease:changed", { pid: 77, app: "IDEuh" });
    expect(banner()?.textContent).toContain("77");
    expect(banner()?.textContent).not.toContain("4242");

    emit("lease:changed", null);
    expect(banner()).toBeNull();
  });

  it("avertit quand le bail n'a pas pu être pris pour une autre raison, jusqu'à la prise suivante", async () => {
    mockBackend({
      project_lease: () => null,
      project_lease_warning: () => "Permission refusée (os error 13)",
    });
    setState({ project: { root: "/p", name: "p" } });
    await vi.waitFor(() => expect(warning()?.textContent).toContain("Permission refusée"));
    expect(banner()).toBeNull();
    expect(warning()?.getAttribute("role")).toBe("status");

    emit("lease:warning", null);
    expect(warning()).toBeNull();
  });
});
