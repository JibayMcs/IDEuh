import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  ACTIVE_STATES,
  modelSuggestions,
  type Executor,
  type GraphNode,
  type NodeKind,
  type TemplateScope,
} from "../lib/api";
import { NODE_H, NODE_W } from "../lib/graphLayout";
import { locale, t } from "../lib/i18n";
import { ask } from "../lib/dialogs";
import {
  addLink,
  blankNode,
  duplicateNode,
  editable,
  type EditNode,
  invalidNodes,
  linkRefusal,
  newNodeId,
  removeLink,
  removeNode,
} from "../lib/graphEdit";
import {
  applyEdits,
  canEdit,
  discardEdits,
  editingGraph,
  editNodes,
  nodeEditable,
  renameGraph,
  resetLayout,
  saveAsTemplate,
  setEditingGraph,
  cancelGraph,
  deleteGraph,
  graphs,
  loadGraph,
  pauseGraph,
  planning,
  replanGraph,
  runGraph,
  setGraphConfig,
  selection,
  setSelection,
  setFocusedNode,
  unapplied,
} from "../lib/orchestrator";
import { readOnly } from "../lib/lease";
import { showView } from "../lib/layout";
import { detachNode, isDetached, selectInWindow } from "../lib/nodeWindow";
import { notify, state } from "../lib/store";
import { runOf } from "../lib/tasks";
import { relativeTime } from "../lib/time";
import { openRunReview } from "./RunReview";
import ChatText from "./graph/ChatText";
import GraphNodeForm, { NODE_KINDS } from "./GraphNodeForm";
import LinesInput, { toLines } from "./graph/LinesInput";
import ReadOnlyErrors from "./graph/ReadOnlyErrors";
import { KindIcon } from "./graph/kinds";
import Canvas, { type CanvasApi } from "./graph/Canvas";
import { showContextMenu } from "./ContextMenu";
import NodePanel from "./graph/NodePanel";
import MediaOutput from "./graph/MediaOutput";
import { loadMedia, mediaCount, unseenCount } from "../lib/graphMedia";
import {
  graphLook,
  graphViewState,
  sectionOpen,
  setGraphLook,
  setGraphViewState,
  setSectionOpen,
} from "../lib/nodeView";
import GraphId from "./graph/GraphId";
import GraphStats from "./graph/GraphStats";
import AutonomyIcons from "./AutonomyIcons";
import {
  BookmarkPlus,
  Camera,
  Check,
  ImageDown,
  Network,
  Pause,
  Pencil,
  Play,
  Scaling,
  Sparkles,
  Stop,
  Trash,
} from "./Icon";
import ExecutorSelect, { executorIds, executorName } from "./ExecutorSelect";
import ChoiceField from "./ChoiceField";

/** « Enregistrer comme modèle » : nom, description, dans le projet ou pour tous les projets. */
function TemplateForm(props: { graph: number; name: string; onDone: () => void }) {
  const [name, setName] = createSignal(props.name);
  const [description, setDescription] = createSignal("");
  const [scope, setScope] = createSignal<TemplateScope>("project");
  return (
    <div class="banner template-form">
      <input
        value={name()}
        placeholder={t("orchestrator.templates.name")}
        onInput={(e) => setName(e.currentTarget.value)}
      />
      <input
        value={description()}
        placeholder={t("orchestrator.templates.description")}
        onInput={(e) => setDescription(e.currentTarget.value)}
      />
      <select value={scope()} onChange={(e) => setScope(e.currentTarget.value as TemplateScope)}>
        <option value="project">{t("orchestrator.templates.scope.project")}</option>
        <option value="global">{t("orchestrator.templates.scope.global")}</option>
      </select>
      <button
        class="primary"
        disabled={!name().trim()}
        onClick={() =>
          void saveAsTemplate(props.graph, name(), description(), scope()).then((ok) => ok && props.onDone())
        }
      >
        {t("common.actions.save")}
      </button>
      <button onClick={props.onDone}>{t("common.actions.cancel")}</button>
    </div>
  );
}

/** Onglet d'un graphe : en-tête d'approbation (réglages du run), graphe, détail du nœud. */
export default function GraphView(props: { id: number }) {
  const data = () => graphs[props.id];
  const selected = () => selection[props.id] ?? null;
  const docked = () => !state.layout.hidden.node;
  const setSelected = (id: string | null) => {
    setSelection(props.id, id);
    void selectInWindow(props.id, id);
    if (!id) return;
    setFocusedNode({ graph: props.id, node: id });
    // Détail ancré dans la barre latérale : il s'affiche (zone ouverte, panneau déplié).
    if (docked()) showView("node");
  };
  const [feedback, setFeedback] = createSignal<string | null>(null);
  const [saving, setSaving] = createSignal(false);
  onMount(() => {
    if (!data()) void loadGraph(props.id);
    void loadMedia(props.id);
  });
  // Panneau Sortie : gardé d'un onglet à l'autre.
  const output = () => !!graphViewState(props.id).output;
  const setOutput = (open: boolean) => setGraphViewState(props.id, { output: open });
  const [clock, setClock] = createSignal(Date.now());
  const tick = setInterval(() => setClock(Date.now()), 30_000);
  onCleanup(() => clearInterval(tick));
  const g = () => data()!.graph;
  /** Bandeau : devenir du travail une fois le graphe terminé (fusionné, run abandonné), sinon
   *  le message du graphe. */
  const banner = () => {
    const closed = g().status === "done" ? g().landings.filter((l) => l.status !== "open") : [];
    if (!closed.length) return g().message;
    // Plusieurs dépôts : chaque run est nommé par son dépôt.
    const named = g().landings.some((l) => l.repo);
    return closed
      .map((l) => {
        const text =
          l.status === "merged"
            ? t("orchestrator.landing.merged", { target: l.target, run: l.run })
            : t("orchestrator.landing.abandoned", { run: l.run });
        return named ? `${l.repo || "."} : ${text}` : text;
      })
      .join(" ");
  };
  /** Run ouvert où le travail de ce graphe attend sa fusion. */
  const waitingRun = () =>
    g().status === "done"
      ? g().landings.find((l) => l.status === "open" && runOf(l.repo)?.number === l.run)
      : undefined;
  const config = () => g().config;
  const update = (patch: Partial<ReturnType<typeof config>>) => setGraphConfig(props.id, { ...config(), ...patch });
  const draft = () => g().status === "draft";
  const node = () => g().nodes.find((n) => n.id === selected());
  const editing = () => !readOnly() && editingGraph() === props.id && canEdit(g().status);
  /** « Terminer » applique ce qui attend ; refusé par le cœur, l'édition reste ouverte. */
  const toggleEditing = async () => {
    if (editing() && unapplied[props.id] && !(await applyEdits(props.id))) return;
    setEditingGraph(editing() ? null : props.id);
  };
  /** Nœud modifiable en édition : formulaire sur le côté, sinon panneau accroché au nœud. */
  const formNode = () => {
    const n = node();
    return n && editing() && nodeEditable(g().status, n.state) ? n : undefined;
  };
  const panelNode = () => (formNode() || isDetached(props.id) || docked() ? undefined : node());
  const expanded = () => sectionOpen("panel:expanded", false);
  const count = (pred: (s: string) => boolean) => g().nodes.filter((n) => pred(n.state)).length;
  // Calculé avant même le chargement du graphe : rien à signaler tant qu'il n'est pas là.
  const invalid = createMemo(() => {
    const d = data();
    return d
      ? invalidNodes(
          d.errors,
          d.graph.nodes.map((n) => n.id),
        )
      : new Set<string>();
  });
  let canvas: CanvasApi = {
    center: () => ({ x: 0, y: 0 }),
    positions: () => new Map(),
    fitCards: () => {},
    exportPng: async () => {},
  };
  /**
   * Modification de la structure : les nœuds encore placés automatiquement reçoivent leur
   * position actuelle, sinon ils bougeraient tous au recalcul de la disposition.
   */
  const edit = (change: (nodes: EditNode[]) => EditNode[]) => {
    const placed = canvas.positions();
    editNodes(props.id, (nodes) =>
      change(nodes.map((n) => (n.x == null || n.y == null ? { ...n, ...(placed.get(n.id) ?? {}) } : n))),
    );
  };

  /** Disposition : sens, forme des liens, espacement, et retour à la disposition automatique. */
  const lookMenu = (e: MouseEvent) => {
    const l = graphLook(props.id);
    const option = <K extends keyof typeof l>(key: K, value: (typeof l)[K], label: string) => ({
      label: t(`orchestrator.look.${label}`),
      hint: l[key] === value ? t("orchestrator.look.current") : undefined,
      action: () => {
        setGraphLook(props.id, { [key]: value });
        // Les positions choisies à la main n'ont plus de sens dans l'autre sens.
        if (key === "dir") resetLayout(props.id);
      },
    });
    showContextMenu(e, [
      option("dir", "lr", "horizontal"),
      option("dir", "tb", "vertical"),
      "separator",
      option("edges", "curve", "curve"),
      option("edges", "step", "step"),
      "separator",
      option("spacing", "normal", "normal"),
      option("spacing", "wide", "wide"),
      "separator",
      {
        label: t(l.files ? "orchestrator.look.hideFiles" : "orchestrator.look.showFiles"),
        hint: undefined,
        action: () => setGraphLook(props.id, { files: !l.files }),
      },
      "separator",
      { label: t("orchestrator.relayout"), hint: undefined, action: () => resetLayout(props.id) },
    ]);
  };

  /** Le nœud peut-il encore changer ? Sinon, le dire. */
  const changeable = (id: string) => {
    const n = g().nodes.find((x) => x.id === id);
    if (n && nodeEditable(g().status, n.state)) return true;
    notify(t("orchestrator.form.lockedNode", { id }));
    return false;
  };
  const addNode = (kind: NodeKind) => {
    const id = newNodeId(g().nodes);
    // Au centre de la vue, décalé vers le bas tant qu'il chevaucherait un nœud.
    const taken = [...canvas.positions().values()];
    const at = canvas.center();
    at.x = Math.round(at.x / 8) * 8;
    at.y = Math.round(at.y / 8) * 8;
    while (taken.some((p) => Math.abs(p.x - at.x) < NODE_W && Math.abs(p.y - at.y) < NODE_H)) at.y += NODE_H + 24;
    edit((nodes) => [
      ...nodes,
      blankNode(
        kind,
        id,
        t(`orchestrator.newNode.${kind}`),
        { x: Math.round(at.x / 8) * 8, y: Math.round(at.y / 8) * 8 },
        // Dépôt du nœud sélectionné, sinon celui du panneau Git.
        g().nodes.find((n) => n.id === selected())?.repo ?? state.activeRepo,
      ),
    ]);
    setSelected(id);
  };
  const link = (from: string, to: string) => {
    if (!changeable(to)) return;
    const refusal = linkRefusal(editable(g().nodes), from, to);
    if (refusal) return notify(t(`orchestrator.form.refusal.${refusal}`, { from, to }));
    edit((nodes) => addLink(nodes, from, to));
  };
  const unlink = (from: string, to: string) => {
    if (changeable(to)) edit((nodes) => removeLink(nodes, from, to));
  };
  const deleteNode = async (id: string) => {
    if (!changeable(id)) return;
    const n = g().nodes.find((x) => x.id === id)!;
    const ok = await ask(t("orchestrator.form.deleteConfirm", { title: n.title || id }), {
      title: t("orchestrator.title"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
    edit((nodes) => removeNode(nodes, id));
    setSelected(null);
  };
  /** Suppression d'une sélection : une seule confirmation, seuls les nœuds modifiables partent. */
  const deleteNodes = async (ids: string[]) => {
    if (ids.length === 1) return deleteNode(ids[0]);
    const editableIds = ids.filter((id) => {
      const n = g().nodes.find((x) => x.id === id);
      return n && nodeEditable(g().status, n.state);
    });
    if (!editableIds.length) return notify(t("orchestrator.form.lockedNode", { id: ids[0] }));
    const ok = await ask(t("orchestrator.form.deleteManyConfirm", { count: editableIds.length }), {
      title: t("orchestrator.title"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
    edit((nodes) => editableIds.reduce((acc, id) => removeNode(acc, id), nodes));
    setSelected(null);
  };
  const duplicate = (id: string) => {
    const copy = newNodeId(g().nodes);
    edit((nodes) => duplicateNode(nodes, id, t("orchestrator.form.copySuffix")));
    setSelected(copy);
  };

  /** Panneau du nœud choisi, accroché au nœud. */
  const nodePanel = (n: () => GraphNode) => (
    <NodePanel
      graph={props.id}
      node={n()}
      mode={expanded() ? "expanded" : "compact"}
      onMode={(m) => setSectionOpen("panel:expanded", m === "expanded")}
      onDetach={() => void detachNode(props.id, n().id, g().title)}
      onDock={() => {
        setFocusedNode({ graph: props.id, node: n().id });
        showView("node");
      }}
      onClose={() => setSelected(null)}
    />
  );
  return (
    <Show when={data()} fallback={<div class="editor-placeholder">{t("editor.loading")}</div>}>
      <div class="graph-view">
        <header class="graph-header">
          <div class="graph-title-row">
            <Show when={editing()} fallback={<strong class="graph-title">{g().title}</strong>}>
              <input
                class="graph-title-input"
                value={g().title}
                onChange={(e) => void renameGraph(props.id, e.currentTarget.value, g().objective)}
              />
            </Show>
            <GraphId id={props.id} />
            <span class={`graph-status status-${g().status}`}>{t(`orchestrator.status.${g().status}`)}</span>
            <span class="tree-dim" title={new Date(g().createdAt * 1000).toLocaleString(locale())}>
              {t("orchestrator.createdAgo", { ago: relativeTime(g().createdAt, clock()) })}
            </span>
            <span class="spacer" />
            <div class="graph-acts">
              <Show when={canEdit(g().status) && !readOnly()}>
                <button
                  class="icon-btn graph-act"
                  classList={{ on: editing() }}
                  title={editing() ? t("orchestrator.editDone") : t("orchestrator.editHint")}
                  onClick={() => void toggleEditing()}
                >
                  {editing() ? <Check /> : <Pencil />}
                </button>
              </Show>
              <Show when={draft()}>
                <button
                  class="icon-btn graph-act"
                  classList={{ on: feedback() !== null }}
                  title={t("orchestrator.replan")}
                  disabled={!!planning() || readOnly()}
                  onClick={() => setFeedback(feedback() === null ? "" : null)}
                >
                  <Sparkles />
                </button>
              </Show>
              <button
                class="icon-btn graph-act"
                classList={{ on: output(), "np-has-new": unseenCount(props.id) > 0 }}
                title={`${t("orchestrator.media.title")} (${mediaCount(props.id)}) : ${t("orchestrator.media.outputHint")}`}
                onClick={() => setOutput(!output())}
              >
                <Camera />
                <Show when={mediaCount(props.id)}>
                  <span class="graph-act-count">{mediaCount(props.id)}</span>
                </Show>
              </button>
              <button
                class="icon-btn graph-act"
                classList={{ on: saving() }}
                title={`${t("orchestrator.templates.save")} : ${t("orchestrator.templates.saveHint")}`}
                onClick={() => setSaving(!saving())}
              >
                <BookmarkPlus />
              </button>
              <button
                class="icon-btn graph-act"
                title={`${t("orchestrator.look.fitCards")} : ${t("orchestrator.look.fitCardsHint")}`}
                onClick={() => canvas.fitCards()}
              >
                <Scaling />
              </button>
              <button
                class="icon-btn graph-act"
                title={`${t("orchestrator.look.exportPng")} : ${t("orchestrator.look.exportPngHint")}`}
                onClick={() => void canvas.exportPng(g().title)}
              >
                <ImageDown />
              </button>
              <button
                class="icon-btn graph-act"
                title={`${t("orchestrator.look.title")} : ${t("orchestrator.look.hint")}`}
                onClick={(e) => lookMenu(e)}
              >
                <Network />
              </button>
              <Show when={g().status === "running"}>
                <button
                  class="icon-btn graph-act"
                  title={t("orchestrator.pause")}
                  disabled={readOnly()}
                  onClick={() => void pauseGraph(props.id)}
                >
                  <Pause />
                </button>
              </Show>
              <Show when={g().status === "running" || g().status === "paused"}>
                <button
                  class="icon-btn graph-act danger"
                  title={t("orchestrator.cancel")}
                  disabled={readOnly()}
                  onClick={() => void cancelGraph(props.id)}
                >
                  <Stop />
                </button>
              </Show>
              <Show when={g().status !== "running"}>
                <button
                  class="icon-btn graph-act danger"
                  title={t("common.actions.delete")}
                  disabled={readOnly()}
                  onClick={() => void deleteGraph(props.id)}
                >
                  <Trash />
                </button>
              </Show>
            </div>
            <Show when={g().status === "draft" || g().status === "paused"}>
              <button
                class="primary graph-run-btn"
                disabled={!!data()!.errors.length || !!planning() || readOnly()}
                title={data()!.errors.length ? t("orchestrator.invalid") : t("orchestrator.run")}
                onClick={() => void runGraph(props.id)}
              >
                <Play /> {draft() ? t("orchestrator.runShort") : t("orchestrator.resume")}
              </button>
            </Show>
            {/* Seulement si le travail de ce graphe attend dans le run ouvert. */}
            <Show when={waitingRun()}>
              <button class="primary" onClick={() => openRunReview(waitingRun()!.repo)}>
                {t("tasks.run.review")}
              </button>
            </Show>
          </div>
          <Show when={banner()}>
            <div
              class="banner"
              classList={{ "banner-ok": !!g().landings.length && g().landings.every((l) => l.status === "merged") }}
            >
              {banner()}
            </div>
          </Show>
          <Show when={saving()}>
            <TemplateForm graph={props.id} name={g().title} onDone={() => setSaving(false)} />
          </Show>
          <div class="graph-progress-bar">
            <span class="ok" style={{ flex: count((s) => s === "merged" || s === "skipped" || s === "escalated") }} />
            <span class="run" style={{ flex: count((s) => ACTIVE_STATES.includes(s as never)) }} />
            <span class="wait" style={{ flex: count((s) => s === "blocked" || s === "failed") }} />
            <span class="idle" style={{ flex: count((s) => s === "pending" || s === "ready") }} />
          </div>
          <div class="graph-progress tree-dim">
            {t("orchestrator.progress", {
              merged: g().nodes.filter((n) => n.state === "merged" || n.state === "skipped").length,
              total: g().nodes.length,
              active: g().nodes.filter((n) => ACTIVE_STATES.includes(n.state)).length,
              blocked: g().nodes.filter((n) => n.state === "blocked").length,
            })}
          </div>
          <div class="graph-summary">{g().summary}</div>
          <GraphStats id={props.id} />
          <details class="graph-objective" open={editing() && !g().objective}>
            <summary>{t("orchestrator.objective")}</summary>
            <Show when={editing()} fallback={<ChatText class="graph-objective-text" text={g().objective} />}>
              <textarea
                class="commit-message graph-objective-input"
                value={g().objective}
                placeholder={t("orchestrator.placeholder")}
                onChange={(e) => void renameGraph(props.id, g().title, e.currentTarget.value)}
              />
            </Show>
          </details>
          <Show when={editing()}>
            <div class="graph-toolbar">
              <span class="tree-dim">{t("orchestrator.add")}</span>
              <For each={NODE_KINDS}>
                {(k) => (
                  <button title={t(`orchestrator.kindHint.${k}`)} onClick={() => addNode(k)}>
                    <KindIcon kind={k} /> {t(`orchestrator.kind.${k}`)}
                  </button>
                )}
              </For>
              <span class="spacer" />
              <span class="tree-dim graph-toolbar-hint">{t("orchestrator.editTips")}</span>
            </div>
          </Show>
          {/* Graphe en cours : rien ne part avant « Appliquer ». */}
          <Show when={unapplied[props.id]}>
            <div class="banner graph-unapplied">
              <span>{t("orchestrator.unapplied")}</span>
              <span class="spacer" />
              <button class="primary" disabled={readOnly()} onClick={() => void applyEdits(props.id)}>
                {t("orchestrator.apply")}
              </button>
              <button onClick={() => void discardEdits(props.id)}>{t("orchestrator.discard")}</button>
            </div>
          </Show>
          <Show when={feedback() !== null && !readOnly()}>
            <div class="graph-replan">
              <textarea
                class="commit-message"
                placeholder={t("orchestrator.feedbackPlaceholder")}
                value={feedback() ?? ""}
                onInput={(e) => setFeedback(e.currentTarget.value)}
              />
              <button
                class="primary"
                disabled={!feedback()?.trim() || !!planning()}
                onClick={() => {
                  const f = feedback()!;
                  setFeedback(null);
                  void replanGraph(props.id, f);
                }}
              >
                {t("orchestrator.replanSubmit")}
              </button>
            </div>
          </Show>
          <Show when={planning()}>
            <div class="banner">
              <span class="spin" /> {t("orchestrator.replanning")}
            </div>
          </Show>
          <Show when={data()!.errors.length}>
            <div class="banner graph-errors">
              <strong>{t("orchestrator.invalid")}</strong>
              <ul>
                <For each={data()!.errors}>{(e) => <li>{e}</li>}</For>
              </ul>
            </div>
          </Show>
          <Show when={data()!.warnings?.length}>
            <div class="banner graph-warnings">
              <strong>{t("orchestrator.warnings.title")}</strong>
              <ul>
                <For each={data()!.warnings}>
                  {(w) => (
                    <li>
                      {t("orchestrator.warnings.line", {
                        node: w.node,
                        fields: w.fields.join(", "),
                        reason: w.reason,
                      })}
                    </li>
                  )}
                </For>
              </ul>
            </div>
          </Show>
          <div class="graph-config">
            <fieldset class="ro-fieldset" disabled={readOnly()}>
              <label class="task-field" title={t("orchestrator.plannerExecutorHint")}>
                <span>{t("orchestrator.plannerExecutor")}</span>
                <ExecutorSelect
                  value={config().plannerExecutor ?? "claude"}
                  disabled={!draft()}
                  onChange={(plannerExecutor) => update({ plannerExecutor })}
                />
              </label>
              <label class="task-field" title={t("orchestrator.executor.hint")}>
                <span>{t("orchestrator.executor.label")}</span>
                <select
                  value={config().executor}
                  disabled={!draft()}
                  onChange={(e) => update({ executor: e.currentTarget.value as Executor })}
                >
                  <For each={executorIds(config().executor)}>{(x) => <option value={x}>{executorName(x)}</option>}</For>
                </select>
              </label>
              <label class="task-field" title={t("orchestrator.config.agentModelHint")}>
                <span>{t("orchestrator.config.agentModel")}</span>
                <ChoiceField
                  value={config().agentModel}
                  options={modelSuggestions(config().executor)}
                  empty={t("orchestrator.executor.defaultModel")}
                  placeholder={t("orchestrator.executor.defaultModel")}
                  disabled={!draft()}
                  onChange={(v) => update({ agentModel: v })}
                />
              </label>
              <label class="task-field" title={t("orchestrator.config.parallelismHint")}>
                <span>{t("orchestrator.config.parallelism")}</span>
                <input
                  type="number"
                  min="1"
                  max="8"
                  value={config().parallelism}
                  onInput={(e) =>
                    update({ parallelism: Math.max(1, Math.min(8, parseInt(e.currentTarget.value, 10) || 1)) })
                  }
                />
              </label>
              <label class="task-field task-check" title={t("orchestrator.config.escalateHint")}>
                <input
                  type="checkbox"
                  checked={config().escalate ?? false}
                  onChange={(e) => update({ escalate: e.currentTarget.checked })}
                />
                <span>{t("orchestrator.config.escalate")}</span>
              </label>
              <label class="task-field" title={t("orchestrator.config.pauseAtHint")}>
                <span>{t("orchestrator.config.pauseAt")}</span>
                <input
                  type="number"
                  min="0"
                  max="100"
                  value={config().pauseAt}
                  onInput={(e) =>
                    update({ pauseAt: Math.max(0, Math.min(100, parseInt(e.currentTarget.value, 10) || 0)) })
                  }
                />
              </label>
              <label class="task-field graph-read-only" title={t("orchestrator.config.readOnlyPathsHint")}>
                <span>{t("orchestrator.config.readOnlyPaths")}</span>
                <LinesInput
                  value={(config().readOnlyPaths ?? []).join("\n")}
                  parse={toLines}
                  same={(text) => JSON.stringify(toLines(text)) === JSON.stringify(config().readOnlyPaths ?? [])}
                  onChange={(text) => update({ readOnlyPaths: toLines(text) })}
                  disabled={!draft()}
                  rows={2}
                  placeholder="~/Programming/Rust/autre-projet"
                />
                <ReadOnlyErrors paths={config().readOnlyPaths ?? []} />
              </label>
              <div class="task-field">
                <span>{t("orchestrator.config.autonomy")}</span>
                <AutonomyIcons
                  value={config().autonomy}
                  disabled={!draft()}
                  onChange={(a) => update({ autonomy: a })}
                />
              </div>
              <div class="task-field graph-planner-model">
                <span>{t("orchestrator.planner")}</span>
                <span>{config().plannerModel}</span>
              </div>
            </fieldset>
          </div>
        </header>
        <div class="graph-body">
          <Canvas
            graphId={props.id}
            nodes={g().nodes}
            status={g().status}
            editing={editing()}
            invalid={invalid()}
            selected={selected()}
            onSelect={setSelected}
            config={config()}
            objective={g().objective}
            onLink={link}
            onUnlink={unlink}
            onDeleteNodes={(ids) => void deleteNodes(ids)}
            register={(c) => (canvas = c)}
            panel={<Show when={panelNode()}>{(n) => nodePanel(n)}</Show>}
          />
          <Show when={output()}>
            <MediaOutput graph={props.id} onClose={() => setOutput(false)} />
          </Show>
          <Show when={formNode()}>
            {(n) => (
              <GraphNodeForm
                graph={props.id}
                node={n()}
                config={config()}
                onDuplicate={() => duplicate(n().id)}
                onDelete={() => void deleteNode(n().id)}
                onClose={() => setSelected(null)}
              />
            )}
          </Show>
        </div>
      </div>
    </Show>
  );
}
