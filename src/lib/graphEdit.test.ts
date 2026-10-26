import { describe, expect, it } from "vitest";
import type { GraphConfig } from "./api";
import {
  addLink,
  agentExecutor,
  agentModel,
  blankNode,
  duplicateNode,
  formatLocks,
  invalidNodes,
  linkRefusal,
  newNodeId,
  parseLocks,
  readOnlyRefusal,
  removeLink,
  removeNode,
  type EditNode,
} from "./graphEdit";

const node = (id: string, depends: string[] = []): EditNode => ({ ...blankNode("agent", id, id), depends });

describe("édition du graphe", () => {
  const nodes = [node("a"), node("b", ["a"]), node("c", ["b"])];

  it("ajoute des liens, sans boucle ni doublon", () => {
    expect(linkRefusal(nodes, "a", "a")).toBe("self");
    expect(linkRefusal(nodes, "a", "b")).toBe("exists");
    // c dépend déjà (indirectement) de a : a dépendant de c fermerait une boucle.
    expect(linkRefusal(nodes, "c", "a")).toBe("cycle");
    expect(linkRefusal(nodes, "a", "c")).toBeNull();
    expect(addLink(nodes, "a", "c").find((n) => n.id === "c")!.depends).toEqual(["b", "a"]);
    expect(addLink(nodes, "c", "a")).toBe(nodes);
    expect(removeLink(nodes, "a", "b").find((n) => n.id === "b")!.depends).toEqual([]);
  });

  it("supprime et duplique les nœuds", () => {
    const left = removeNode(nodes, "b");
    expect(left.map((n) => n.id)).toEqual(["a", "c"]);
    expect(left.find((n) => n.id === "c")!.depends).toEqual([]);
    const dup = duplicateNode([{ ...node("n1", ["a"]), y: 10 }], "n1", "(copie)");
    expect(dup[1]).toMatchObject({ id: "n2", title: "n1 (copie)", depends: ["a"], y: 120 });
    expect(newNodeId([{ id: "n1" }, { id: "n3" }])).toBe("n2");
  });

  it("lit et écrit les verrous", () => {
    const locks = parseLocks("src/api/**\n  package.json (partagé)\n\n", "partagé");
    expect(locks).toEqual([
      { pattern: "src/api/**", mode: "exclusive" },
      { pattern: "package.json", mode: "shared" },
    ]);
    expect(formatLocks(locks, "partagé")).toBe("src/api/**\npackage.json (partagé)");
  });

  it("repère les nœuds cités par les problèmes", () => {
    const errors = ["t2 dépend d'une tâche inconnue « t9 »", "dépendances circulaires : a → c → a", "t10 : titre vide"];
    expect([...invalidNodes(errors, ["t1", "t2", "a", "c", "t10"])].sort()).toEqual(["a", "c", "t10", "t2"]);
  });
});

describe("agent d'un nœud", () => {
  const config: GraphConfig = {
    plannerModel: "opus",
    agentModel: "sonnet",
    parallelism: 2,
    autonomy: "auto",
    pauseAt: 90,
    executor: "claude",
    plannerExecutor: "claude",
    escalate: false,
  };

  it("hérite du graphe, sauf alias de Claude pour un autre exécuteur", () => {
    expect(agentModel({ model: null, executor: null }, config)).toBe("sonnet");
    expect(agentExecutor({ executor: "codex" }, config)).toBe("codex");
    expect(agentModel({ model: null, executor: "codex" }, config)).toBeNull();
    expect(agentModel({ model: "gpt-5-codex", executor: "codex" }, config)).toBe("gpt-5-codex");
    expect(agentModel({ model: " ", executor: "local" }, { ...config, executor: "local" })).toBeNull();
  });
});

describe("dossiers en lecture seule", () => {
  it("refuse les caractères de motif", () => {
    for (const p of ["/a/b*", "/a/b?", "/a/[b]", "/a/{b}", "~/x[1]"]) expect(readOnlyRefusal(p, "/p")).toBe("pattern");
    expect(readOnlyRefusal("/home/u/autre", "/p")).toBeNull();
  });

  it("refuse le projet, ce qui le contient et ce qui s'y trouve", () => {
    const root = "/home/u/projet";
    expect(readOnlyRefusal("/home/u/projet/", root)).toBe("project");
    expect(readOnlyRefusal("/home/u", root)).toBe("project");
    expect(readOnlyRefusal("/home/u/projet/.ideuh/worktrees/.target", root)).toBe("project");
    expect(readOnlyRefusal("/home/u/projet/.agent-worktrees/tache/src", root)).toBe("project");
    expect(readOnlyRefusal("/home/u/projet/.ideuh/worktrees/tache/src", root)).toBe("project");
    // « .. » résolu : le détour mène bien au projet, et un voisin reste accepté.
    expect(readOnlyRefusal("/home/u/autre/../projet/docs", root)).toBe("project");
    expect(readOnlyRefusal("/home/u/projet/../autre", root)).toBeNull();
    expect(readOnlyRefusal("/home/u/projet-bis", root)).toBeNull();
    // Sous Windows : lecteur sans casse, barres obliques inverses.
    expect(readOnlyRefusal("C:\\Users\\u\\projet\\src", "c:/Users/u/projet")).toBe("project");
    // `~/…` et sans projet ouvert : laissés au backend.
    expect(readOnlyRefusal("~/projet", root)).toBeNull();
    expect(readOnlyRefusal("/home/u/projet", undefined)).toBeNull();
  });
});
