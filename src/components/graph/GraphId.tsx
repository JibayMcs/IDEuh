import { t } from "../../lib/i18n";
import { copyText } from "../../lib/clipboard";
import { notify, reportError } from "../../lib/store";

/** Identifiant du graphe en petite pastille « #12 » (celui dont parle Claude par le MCP) : un clic le copie. */
export default function GraphId(props: { id: number }) {
  return (
    <span
      class="graph-id"
      title={t("orchestrator.look.idCopy", { id: props.id })}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        copyText(String(props.id))
          .then(() => notify(t("orchestrator.look.idCopied", { id: props.id }), "info"))
          .catch(reportError);
      }}
    >
      #{props.id}
    </span>
  );
}
