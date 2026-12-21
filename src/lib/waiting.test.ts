import { describe, expect, it } from "vitest";
import { t } from "./i18n";
import { translateWait } from "./waiting";

describe("translateWait", () => {
  it("traduit les attentes de ressources et laisse le reste", () => {
    expect(translateWait("en file d'attente (occupée par nœud n2, PID 7)")).toBe(
      t("tasks.wait.queue", { holders: "nœud n2, PID 7" }),
    );
    expect(translateWait("en file d'attente (une autre vérification tourne)")).toBe(t("tasks.wait.queueUnknown"));
    expect(translateWait("en attente de la ressource gpu")).toBe(t("tasks.wait.resource", { resource: "gpu" }));
    expect(translateWait("en attente des ressources db, gpu")).toBe(t("tasks.wait.resources", { resource: "db, gpu" }));
    expect(translateWait("en attente de la machine entière (les autres gates doivent finir)")).toBe(
      t("tasks.wait.machine"),
    );
    expect(translateWait("en attente de la fin d'une gate exclusive (toute la machine)")).toBe(t("tasks.wait.barrier"));
    expect(translateWait("Edit math.ts")).toBe("Edit math.ts");
  });
});
