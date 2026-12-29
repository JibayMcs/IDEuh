// Questions du cœur à l'utilisateur (crates/ideuh-core/src/core/question.rs) : confirmation d'une
// demande de Claude par le MCP, modifications locales à mettre de côté avant une fusion. Le cœur
// décide s'il faut demander (bypass) et combien de temps attendre ; ici, seulement l'affichage.
import type { AskOptions } from "./dialogs";
import { t } from "./i18n";

/** Demandes de Claude par le MCP. */
export type McpRequest =
  | {
      kind: "run";
      graphId: number;
      title: string;
      nodes: number;
      parallelism: number;
      agentModel: string;
      autonomy: string;
      executor: string;
    }
  | { kind: "merge"; cleanup: boolean; repo: string; branch: string; target: string }
  | { kind: "cleanup"; project: string; count: number; size: string; items: string[] };

export type Question = McpRequest | { kind: "localChanges"; files: string[] };

/** Question posée ; sans réponse au bout de `timeout` secondes, le cœur la referme. */
export type CoreAsk = Question & { id: number; timeout: number };

/** Boîte d'une demande de Claude : il faut choisir un bouton. */
const request = (okLabel: string): AskOptions => ({
  title: t("orchestrator.mcp.title"),
  okLabel,
  cancelLabel: t("orchestrator.mcp.refuse"),
  dismissible: false,
});

/** Texte et boutons de la boîte de confirmation d'une question. */
export function questionDialog(q: Question): { message: string; options: AskOptions } {
  switch (q.kind) {
    case "run":
      return {
        message: t("orchestrator.mcp.runConfirm", {
          title: q.title,
          count: q.nodes,
          parallelism: q.parallelism,
          model: q.executor === "claude" ? q.agentModel : `${q.executor} ${q.agentModel}`,
          autonomy: q.autonomy,
        }),
        options: request(t("orchestrator.mcp.run")),
      };
    case "merge":
      return {
        message: t("orchestrator.mcp.mergeConfirm", { branch: q.branch, target: q.target }),
        options: request(t("orchestrator.mcp.merge")),
      };
    case "cleanup":
      return {
        message: t("orchestrator.mcp.cleanupConfirm", {
          project: q.project,
          count: q.count,
          size: q.size,
          items: q.items.slice(0, 10).join("\n") + (q.items.length > 10 ? "\n…" : ""),
        }),
        options: request(t("orchestrator.mcp.cleanup")),
      };
    case "localChanges":
      return {
        message: t("tasks.run.localChanges", { count: q.files.length, files: q.files.slice(0, 10).join("\n") }),
        options: {
          title: t("tasks.run.title"),
          kind: "warning",
          okLabel: t("tasks.run.stashAndMerge"),
          cancelLabel: t("common.actions.cancel"),
        },
      };
  }
}

/** Message d'une demande de Claude acceptée sans confirmation (bypass des permissions). */
export function autoNotice(q: McpRequest): string {
  switch (q.kind) {
    case "run":
      return t("orchestrator.mcp.autoRun", { id: q.graphId });
    case "merge":
      return t("orchestrator.mcp.autoMerge");
    case "cleanup":
      return t("orchestrator.mcp.autoCleanup", { project: q.project });
  }
}
