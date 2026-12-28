import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { emit, mockBackend } from "../test/backend";
import { setState } from "../lib/store";
import LeaseBanner from "./LeaseBanner";

let root: HTMLDivElement;
let dispose: () => void;
const banner = () => root.querySelector(".lease-banner");

beforeEach(() => {
  vi.clearAllMocks();
  setState({ project: null });
  emit("lease:changed", null);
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
});
