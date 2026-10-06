import { createEffect, createResource, createSignal, onCleanup, onMount, Show } from "solid-js";
import { api, basename, type ConflictSides } from "../lib/api";
import { parseConflicts } from "../lib/conflicts";
import { installConflictSupport } from "../lib/conflictEditor";
import { openDocument } from "../lib/documents";
import { markResolved, takeSide } from "../lib/git";
import { t } from "../lib/i18n";
import { editorOptions, monaco } from "../lib/monaco";
import { changeByPath, gitRootFor, state } from "../lib/store";

/**
 * Résolution d'un conflit à trois volets : version actuelle (HEAD) à gauche, version
 * entrante à droite, résultat au centre (le fichier lui-même, modifiable, avec ses blocs
 * de conflit et leurs actions). Enregistré comme un fichier ordinaire (Ctrl+S).
 */
export default function MergeView(props: { path: string }) {
  let oursHost!: HTMLDivElement;
  let resultHost!: HTMLDivElement;
  let theirsHost!: HTMLDivElement;
  const [remaining, setRemaining] = createSignal(0);
  /** Plus en conflit pour Git (résolu, ou fusion abandonnée). */
  const settled = () => changeByPath().get(props.path) !== "conflicted";
  const [sides] = createResource(
    () => [props.path, state.gitRevision] as const,
    ([path]): Promise<ConflictSides | null> => {
      const root = gitRootFor(path);
      return root ? api.gitConflictSides(root, path) : Promise.resolve(null);
    },
  );

  onMount(() => {
    installConflictSupport();
    const readOnly = { ...editorOptions(), readOnly: true, minimap: { enabled: false } };
    const ours = monaco.editor.create(oursHost, readOnly);
    const theirs = monaco.editor.create(theirsHost, readOnly);
    const result = monaco.editor.create(resultHost, { ...editorOptions(), minimap: { enabled: false } });
    const language = () => result.getModel()?.getLanguageId() ?? "plaintext";
    const side = (text: string | null | undefined, which: string) =>
      monaco.editor.createModel(
        text ?? "",
        language(),
        monaco.Uri.from({ scheme: `ideuh-${which}`, path: props.path }),
      );
    let models: monaco.editor.ITextModel[] = [];
    void openDocument(props.path).then((model) => {
      if (!model) return;
      result.setModel(model);
      const count = () => setRemaining(parseConflicts(model.getLinesContent()).length);
      count();
      const sub = model.onDidChangeContent(count);
      onCleanup(() => sub.dispose());
    });
    // Côtés relus après chaque changement Git (fusion abandonnée, côté pris…).
    createEffect(() => {
      const s = sides();
      if (s === undefined) return;
      for (const m of models) m.dispose();
      models = [side(s?.ours, "ours"), side(s?.theirs, "theirs")];
      ours.setModel(models[0]);
      theirs.setModel(models[1]);
    });
    onCleanup(() => {
      for (const m of models) m.dispose();
      ours.dispose();
      theirs.dispose();
      // Le modèle du résultat appartient au document : seul l'éditeur est libéré.
      result.setModel(null);
      result.dispose();
    });
  });

  return (
    <div class="merge-view">
      <div class="merge-bar">
        <strong>{basename(props.path)}</strong>
        <span class="tree-dim">{t("conflicts.remaining", { count: remaining() })}</span>
        <span class="spacer" />
        <Show when={!settled()}>
          <button onClick={() => void takeSide(props.path, "ours")}>{t("conflicts.takeAll.ours")}</button>
          <button onClick={() => void takeSide(props.path, "theirs")}>{t("conflicts.takeAll.theirs")}</button>
          <button class="primary" disabled={remaining() > 0} onClick={() => void markResolved(props.path)}>
            {t("conflicts.markResolved")}
          </button>
        </Show>
      </div>
      <div class="merge-panes">
        <div class="merge-pane">
          <div class="merge-pane-title">{t("conflicts.ours")}</div>
          <div class="monaco-host" ref={oursHost} />
        </div>
        <div class="merge-pane result">
          <div class="merge-pane-title">{t("conflicts.result")}</div>
          <div class="monaco-host" ref={resultHost} />
        </div>
        <div class="merge-pane">
          <div class="merge-pane-title">{t("conflicts.theirs")}</div>
          <div class="monaco-host" ref={theirsHost} />
        </div>
      </div>
      <Show when={settled()}>
        <div class="banner merge-settled">{t("conflicts.noSides")}</div>
      </Show>
    </div>
  );
}
