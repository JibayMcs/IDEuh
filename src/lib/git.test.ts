import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChangeKind, FileChange } from "./api";
import { mockBackend } from "../test/backend";

vi.mock("./dialogs", async (original) => ({
  ...(await original<typeof import("./dialogs")>()),
  ask: vi.fn(async () => true),
}));

const { ask } = await import("./dialogs");
const { t } = await import("./i18n");
const { setState, state } = await import("./store");
const git = await import("./git");

const change = (name: string, kind: ChangeKind = "modified"): FileChange => ({
  path: `/p/${name}`,
  relPath: name,
  kind,
  staged: false,
  oldPath: null,
});

/** État Git affiché, que relit aussi le rafraîchissement après chaque opération. */
function show(changes: FileChange[], operation: string | null = null) {
  const status = { ...state.git, isRepo: true, changes, operation };
  setState("git", status);
  return { git_status: () => status };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(ask).mockResolvedValue(true);
  setState({ project: { root: "/p", name: "p" } });
  git.setDraft({ message: "m", amend: false, excluded: {}, hunks: {} });
});

describe("commit", () => {
  it.each(["merge", "rebase", "cherry-pick", "revert"])("est refusé pendant : %s", async (operation) => {
    const backend = mockBackend({ ...show([change("a")], operation), git_commit: () => "abc m" });
    expect(git.commitBlocked()).toBe(t("git.commit.operationPending"));
    await git.commit();
    expect(backend.argsOf("git_commit")).toEqual([]);
    expect(git.draft.message).toBe("m");
  });

  it("est refusé si un fichier coché est en conflit", async () => {
    const backend = mockBackend({ ...show([change("a"), change("b", "conflicted")]), git_commit: () => "abc m" });
    expect(git.commitBlocked()).toBe(t("git.commit.conflicted"));
    await git.commit();
    expect(backend.argsOf("git_commit")).toEqual([]);
    git.setChecked("/p/b", false);
    expect(git.commitBlocked()).toBeNull();
    await git.commit();
    expect(backend.argsOf("git_commit")).toMatchObject([{ paths: ["/p/a"] }]);
    expect(git.draft.message).toBe("");
  });

  it("garde le message écrit pendant le commit", async () => {
    mockBackend({
      ...show([change("a")]),
      git_commit: () => {
        git.setDraft("message", "suivant");
        return "abc m";
      },
    });
    await git.commit();
    expect(git.draft.message).toBe("suivant");
  });
});

describe("prendre un côté d'un conflit", () => {
  const sides = { base: "b", ours: "o", theirs: null };
  const backend = () =>
    mockBackend({
      ...show([change("a", "conflicted")], "merge"),
      git_conflict_sides: () => sides,
      git_take_side: () => undefined,
    });

  it("annonce la suppression avant de l'autoriser", async () => {
    const calls = backend();
    await git.takeSide("/p/a", "theirs");
    expect(vi.mocked(ask).mock.calls[0][0]).toBe(t("conflicts.takeAllDelete.theirs", { name: "a" }));
    expect(calls.argsOf("git_take_side")).toMatchObject([{ side: "theirs", allowDelete: true }]);
  });

  it("n'autorise aucune suppression pour un côté qui a le fichier", async () => {
    const calls = backend();
    await git.takeSide("/p/a", "ours");
    expect(vi.mocked(ask).mock.calls[0][0]).toBe(t("conflicts.takeAllConfirm.ours", { name: "a" }));
    expect(calls.argsOf("git_take_side")).toMatchObject([{ side: "ours", allowDelete: false }]);
  });

  it("ne fait rien sans accord", async () => {
    vi.mocked(ask).mockResolvedValue(false);
    const calls = backend();
    await git.takeSide("/p/a", "theirs");
    expect(calls.argsOf("git_take_side")).toEqual([]);
  });
});
