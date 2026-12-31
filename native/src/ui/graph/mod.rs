//! Un graphe de tâches ouvert dans l'éditeur : son en-tête (titre, avancement, décisions, actions),
//! son canevas et la liste de ses décisions.
//!
//! [`state::Board`] porte l'état et les gestes, sans affichage. Cette vue le lit et l'enregistre
//! par le cœur, hors du fil principal, et le tient à jour des événements du projet. Les onglets
//! sont dans [`tabs`].

mod camera;
mod canvas;
mod decisions;
mod export;
mod header;
mod links;
mod look;
mod media;
mod models;
mod node_work;
pub mod pages;
mod paint;
mod panel;
mod revision;
mod scene;
mod session;
mod settings;
pub mod state;
#[cfg(test)]
pub(super) mod state_tests;
mod stats;
mod sync;
pub mod tabs;
pub(super) mod timer;
mod view;
#[cfg(all(test, unix))]
pub(super) use view::view_file;
#[cfg(test)]
mod view_tests;
mod waiting;
mod zoombar;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, CursorStyle, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render, SharedString,
    Styled, Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::assistants::{self, AssistantInfo};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent};
use ideuh_core::graph_model::edit::{EditNode, LinkRefusal};
use ideuh_core::graph_model::layout::{MERGE, OBJECTIVE};
use ideuh_core::integration::MergeStep;
use ideuh_core::orchestrator::{GraphNode, GraphStatus, NodeKind, read_only_dirs};
use ideuh_core::platform::Slash;
use ideuh_core::power::format_at;

use self::decisions::Aside;
pub(super) use self::header::{AUTONOMIES, autonomy_key};
pub(super) use self::models::model_menu;
pub(super) use self::node_work::find_task;
pub use self::paint::kind_icon;
use self::panel::{Detached, PanelState};
use self::revision::Revision;
use self::scene::{CardText, Wraps};
use self::state::{Board, Change, Refusal};
use self::stats::Stats;
use self::sync::Sync;
pub(super) use self::sync::flatten;
pub(super) use self::waiting::translate_wait;
use super::i18n::{lang, t, t_with};
use super::media::lightbox::{self, Lightbox};
use super::node::actions::NodeActionId;
use super::node::form::to_lines;
use super::node::{Depend, Draft, NodeData, NodePanel, PanelTab, Place};
use super::orchestrate::planner::Planner;
use crate::app::{Status, Workspace};
use crate::ui::state_style;

pub struct GraphView {
    workspace: Entity<Workspace>,
    id: i64,
    /// `None` tant que le graphe n'est pas lu.
    board: Option<Board>,
    /// Lecture en échec.
    error: Option<SharedString>,
    texts: HashMap<String, CardText>,
    /// Dernière activité annoncée par l'agent de chaque nœud.
    activity: HashMap<String, SharedString>,
    thumbs: media::Thumbs,
    /// Textes répartis en lignes sur les cartes agrandies.
    wraps: Wraps,
    /// Visionneuse des médias d'un nœud, par-dessus toute la fenêtre.
    lightbox: Option<Entity<Lightbox>>,
    /// Relecture des journaux en cours, à la recherche de médias.
    scanning: bool,
    sync: Sync,
    title: Entity<InputState>,
    objective: Entity<TextareaState>,
    /// Titre et objectif lus du cœur, à recopier dans leurs champs.
    names_stale: bool,
    assistants: Vec<AssistantInfo>,
    /// Dépôts du projet.
    repos: Vec<String>,
    /// Dépôt donné aux nouveaux nœuds.
    repo: String,
    /// Dossiers en lecture seule du graphe, et pourquoi le cœur les refuse.
    read_only_dirs: Entity<TextareaState>,
    read_only_error: Option<SharedString>,
    window: AnyWindowHandle,
    /// Place du canevas dans la fenêtre, au dernier dessin.
    area: Bounds<Pixels>,
    /// Pointeur montré au-dessus du canevas.
    hovered: Option<CursorStyle>,
    /// Secondes dans le cycle des animations du canevas ; `None` : aucun nœud ne travaille.
    motion: Rc<Cell<Option<f64>>>,
    /// Carte sous le pointeur.
    hovered_card: Option<String>,
    /// Ce que le dernier clic a touché : le suivant d'un double-clic vise la même chose, même si le
    /// canevas a bougé entre les deux.
    pressed: Option<canvas::Press>,
    focus: FocusHandle,
    /// Panneau du nœud sélectionné, quand il n'y en a qu'un.
    panel: Option<Entity<NodePanel>>,
    /// Le focus passe au panneau au prochain dessin.
    enter_panel: bool,
    /// Liste des décisions, par-dessus le canevas.
    aside: Aside,
    /// Fenêtre à part où ce panneau s'est ouvert.
    detached: Option<Detached>,
    /// Saisie d'un panneau qui change de fenêtre, jusqu'à ce que le suivant la reprenne.
    moving: Option<Draft>,
    /// Nœuds dont une action est en route, une fois par action.
    working: Vec<String>,
    /// Place du panneau flottant pendant qu'on le redimensionne : elle ne bouge plus.
    resizing: Option<Bounds<Pixels>>,
    /// Vue du graphe à enregistrer.
    views: look::Views,
    /// Lien de fichiers sous le pointeur, expliqué.
    hint: Option<SharedString>,
    exporting: bool,
    /// Sessions reprises en main, par nœud : « Rendre la main » les ferme.
    taken: HashMap<String, String>,
    planner: Entity<Planner>,
    /// Replanification et enregistrement comme modèle.
    revision: Revision,
    stats: Stats,
    /// Passer en édition dès que le graphe est lu.
    edit_wanted: bool,
    _subscriptions: [Subscription; 11],
}

impl GraphView {
    pub fn new(
        workspace: Entity<Workspace>,
        planner: Entity<Planner>,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx));
        let objective =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(t("orchestrator.placeholder")));
        let read_only_dirs = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t("native.graph.readOnlyExample"))
        });
        let aside = Aside::new(window, cx);
        let subscriptions = [
            cx.subscribe(
                &aside.filter,
                |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.filtered(cx),
                    InputEvent::PressEnter { .. } => this.accept_decision(cx),
                    _ => {}
                },
            ),
            cx.subscribe(&read_only_dirs, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.commit_read_only(cx);
                }
            }),
            cx.observe(&workspace, |this, _, cx| this.follow_lease(cx)),
            // Focus rendu : la durée se remet à avancer.
            cx.observe_window_activation(window, |_, _, cx| cx.notify()),
            // Seulement les événements de ce projet : la portée est déjà respectée.
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::Project { event, .. } = event {
                    this.received(event, cx);
                }
            }),
            cx.subscribe(&title, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_names(cx);
                }
            }),
            cx.subscribe(&objective, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.commit_names(cx);
                }
            }),
            cx.on_release(|this, cx| {
                this.thumbs.clear(cx);
                this.save_view_now(cx);
            }),
            cx.on_app_quit(|this, cx| {
                this.save_view_now(cx);
                std::future::ready(())
            }),
            cx.observe(&planner, |this, _, cx| this.follow_lock(cx)),
            cx.subscribe_in(&planner, window, Self::replanned),
        ];
        let assistants = assistants::list(workspace.read(cx).core());
        let mut this = Self {
            workspace,
            id,
            board: None,
            error: None,
            texts: HashMap::new(),
            activity: HashMap::new(),
            thumbs: media::Thumbs::default(),
            wraps: Wraps::default(),
            lightbox: None,
            scanning: false,
            sync: Sync::default(),
            title,
            objective,
            names_stale: false,
            assistants,
            repos: Vec::new(),
            repo: String::new(),
            read_only_dirs,
            read_only_error: None,
            window: window.window_handle(),
            area: Bounds::default(),
            hovered: None,
            motion: Rc::default(),
            hovered_card: None,
            pressed: None,
            focus: cx.focus_handle(),
            panel: None,
            enter_panel: false,
            aside,
            detached: None,
            moving: None,
            working: Vec::new(),
            resizing: None,
            views: look::Views::default(),
            hint: None,
            exporting: false,
            taken: HashMap::new(),
            planner,
            revision: Revision::new(window, cx),
            stats: Stats::default(),
            edit_wanted: false,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this.reload_media(cx);
        this.find_repo(cx);
        this
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    /// État du graphe ; `None` tant qu'il n'est pas lu.
    pub fn board(&self) -> Option<&Board> {
        self.board.as_ref()
    }

    pub(in crate::ui) fn repos(&self) -> &[String] {
        &self.repos
    }

    pub(in crate::ui) fn assistants(&self) -> &[AssistantInfo] {
        &self.assistants
    }

    /// Racine du projet.
    pub(in crate::ui) fn root(&self, cx: &App) -> Option<PathBuf> {
        let workspace = self.workspace.read(cx);
        workspace.root().map(Path::to_path_buf)
    }

    /// Cœur et racine du projet ; `None` tant qu'il n'est pas prêt.
    fn project(&self, cx: &App) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        let root = workspace.root().filter(|_| ready)?.slash();
        Some((workspace.core().clone(), root))
    }

    fn received(&mut self, event: &ProjectEvent, cx: &mut Context<Self>) {
        match event {
            ProjectEvent::GraphChanged { graph_id } if *graph_id == self.id => {
                self.schedule_reload(cx);
            }
            // Run fusionné ou abandonné : ce qu'il reste à relire a changé.
            ProjectEvent::RunMerge(MergeStep::Merged { .. } | MergeStep::Conflicts { .. })
            | ProjectEvent::TasksQueue => self.schedule_reload(cx),
            ProjectEvent::GraphTakenBack {
                graph_id, node_id, ..
            } if *graph_id == self.id => {
                self.taken.remove(node_id);
                self.schedule_reload(cx);
            }
            ProjectEvent::GraphMedia { graph_id } if *graph_id == self.id => {
                self.schedule_media(cx);
            }
            // Point de pause posé ou retiré à la fin d'un nœud : la relecture rapporte le nouvel état.
            ProjectEvent::GraphPauseAfter { graph_id, .. } if *graph_id == self.id => {
                self.schedule_reload(cx);
            }
            ProjectEvent::GraphActivity {
                graph_id,
                node_id,
                text,
            } if *graph_id == self.id => {
                let text = one_line(text);
                if self.activity.get(node_id) != Some(&text) {
                    self.activity.insert(node_id.clone(), text);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// Rien ne se modifie : une autre instance pilote le projet, ou le Planner revoit ce graphe (ses
    /// nœuds vont être remplacés).
    fn locked(&self, cx: &App) -> bool {
        self.workspace.read(cx).driven_elsewhere().is_some()
            || self.planner.read(cx).replanning(self.id)
    }

    fn follow_lock(&mut self, cx: &mut Context<Self>) {
        let read_only = self.locked(cx);
        if let Some(board) = &mut self.board
            && board.read_only() != read_only
        {
            board.set_read_only(read_only);
            self.names_stale = true;
        }
        cx.notify();
    }

    /// Une autre instance pilote le projet, ou l'a rendu.
    fn follow_lease(&mut self, cx: &mut Context<Self>) {
        self.follow_lock(cx);
        // Projet ouvert après cette vue.
        if self.board.is_none() && self.error.is_none() {
            self.reload(cx);
        }
    }

    pub(in crate::ui) fn select(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if let Some(board) = &mut self.board {
            board.select(ids);
            cx.notify();
        }
    }

    /// Une modification des réglages, comme depuis l'en-tête.
    #[cfg(all(test, unix))]
    fn configure_for_test(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(board) = &mut self.board else {
            return false;
        };
        let changed = board.configure(|config| config.parallelism = config.parallelism % 8 + 1);
        self.sync.configure();
        self.schedule_save(cx);
        changed
    }

    /// Panneau du nœud sélectionné.
    pub fn panel(&self) -> Option<&Entity<NodePanel>> {
        self.panel.as_ref()
    }

    /// Ce que le panneau montre d'un nœud ; `None` s'il n'existe plus.
    pub(in crate::ui) fn node_data(&self, id: &str) -> Option<NodeData> {
        let board = self.board.as_ref()?;
        let graph = board.graph();
        let mut node = board.node(id)?.clone();
        node.message = node
            .message
            .map(|message| translate_wait(&message.into()).to_string());
        Some(NodeData {
            applied: board.known(id),
            busy: self.working(id),
            editable: board.editing() && board.node_editable(id),
            can_edit: board.node_editable(id),
            status: graph.status,
            config: graph.config.clone(),
            dismissed: graph.dismissed.clone(),
            read_only: board.read_only(),
            run_open: board.open_landings().any(|l| l.repo == node.repo),
            activity: self.activity.get(id).map(translate_wait),
            taken: self.taken.get(id).cloned(),
            media: board.media(id).len(),
            depends: node
                .depends
                .iter()
                .map(|id| Depend {
                    id: id.clone(),
                    known: board.node(id).map(|n| (n.title.clone().into(), n.state)),
                })
                .collect(),
            fresh_media: board.media(id).iter().filter(|item| !item.seen).count(),
            node,
        })
    }

    /// Entrée sur le canevas : le clavier passe au panneau du nœud sélectionné.
    fn enter_node(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.key == "enter"
            && !key.modifiers.modified()
            && self.focus.is_focused(window)
            && let Some(panel) = &self.panel
        {
            cx.stop_propagation();
            panel.focus_handle(cx).focus(window, cx);
        }
    }

    pub(in crate::ui) fn taken_over(
        &mut self,
        node: String,
        session: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match session {
            Some(session) => self.taken.insert(node, session),
            None => self.taken.remove(&node),
        };
        cx.notify();
    }

    pub(in crate::ui) fn deselect(&mut self, cx: &mut Context<Self>) {
        if let Some(board) = &mut self.board {
            board.select(Vec::new());
            cx.notify();
        }
    }

    /// Va à un nœud : sélectionné, amené au milieu à une taille lisible, le focus dans son panneau.
    pub(in crate::ui) fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        self.aside.dismiss();
        if let Some(board) = self.board.as_mut().filter(|b| b.node(id).is_some()) {
            board.read_node(id);
            self.enter_panel = true;
            let panel = self.panel.clone();
            if let Some(panel) = panel.filter(|panel| panel.read(cx).node_id() == id) {
                panel.update(cx, |panel, cx| panel.show_tab(PanelTab::Detail, cx));
            }
        }
        cx.notify();
    }

    /// Revient d'une page ouverte depuis ce nœud : la vue n'a pas bougé, le focus y retourne.
    pub(super) fn back_to(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(board) = self.board.as_mut().filter(|b| b.node(id).is_some()) {
            if board.selected_nodes() != [id] {
                board.select(vec![id.to_string()]);
            }
            self.enter_panel = true;
            cx.notify();
        }
    }

    /// L'action est encore permise par l'état du nœud ; sinon, c'est dit et rien ne part.
    pub(in crate::ui) fn still(
        &self,
        node: &str,
        action: NodeActionId,
        cx: &mut Context<Self>,
    ) -> bool {
        let allowed = self.node_data(node).is_some_and(|data| data.allows(action));
        if !allowed {
            self.show(Notification::warning(t("native.node.changed")), cx);
        }
        allowed
    }

    /// Ouvre, change ou retire le panneau selon la sélection. Pas pendant un geste : le canevas
    /// changerait de taille sous le pointeur.
    fn follow_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        if board.gesture().is_some() {
            return;
        }
        // La fenêtre à part suit elle-même la sélection.
        if self.detached.is_some() {
            self.panel = None;
            self.enter_panel = false;
            return;
        }
        let selected = board.selected_nodes();
        let wanted = match &selected[..] {
            [id] => board.node(id).map(|node| (id.clone(), node.kind)),
            _ => None,
        };
        let shown = self.panel.as_ref().map(|panel| panel.read(cx).node_id());
        if shown != wanted.as_ref().map(|(id, _)| id.as_str()) {
            let view = cx.entity();
            self.panel = wanted.map(|(id, kind)| {
                let (workspace, graph) = (self.workspace.clone(), self.id);
                let draft = self.take_draft(&id);
                cx.new(|cx| {
                    let mut panel = NodePanel::new(workspace, &view, graph, id, kind, window, cx);
                    if let Some(draft) = draft {
                        panel.restore(draft, window, cx);
                    }
                    panel
                })
            });
        }
        let place = if PanelState::prefs(cx).floating {
            Place::Floating
        } else {
            Place::Docked
        };
        if let Some(panel) = &self.panel {
            panel.update(cx, |panel, cx| panel.set_place(place, cx));
        }
        if std::mem::take(&mut self.enter_panel)
            && let Some(panel) = &self.panel
        {
            let focus = panel.focus_handle(cx);
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
    }

    /// Prépare les textes des cartes après un changement du graphe.
    fn rewrite(&mut self) {
        let Some(board) = &self.board else { return };
        let graph = board.graph();
        self.wraps.clear();
        self.texts = graph
            .nodes
            .iter()
            .map(|node| (node.id.clone(), self.card_text(node, board)))
            .collect();
        let end = |id: &str, detail: SharedString| {
            let title = paint::end_label(id).map(t).unwrap_or_default();
            let text = CardText {
                title,
                detail,
                ..Default::default()
            };
            (id.to_string(), text)
        };
        let named = [&graph.objective, &graph.title];
        let goal = named.into_iter().find(|text| !text.trim().is_empty());
        let objective = end(
            OBJECTIVE,
            goal.map(|text| one_line(text)).unwrap_or_default(),
        );
        let landed = graph.landings.last();
        let merge = match landed.map(|landing| landing.target.clone()) {
            Some(target) if !target.is_empty() => end(MERGE, target.into()),
            _ => end(MERGE, t("native.graphView.integration")),
        };
        self.texts.extend([objective, merge]);
        // L'activité d'un nœud arrêté n'est plus d'actualité.
        let active = |id: &String| board.node(id).is_some_and(|n| n.state.is_active());
        self.activity.retain(|id, _| active(id));
    }

    fn card_text(&self, node: &GraphNode, board: &Board) -> CardText {
        let config = &board.graph().config;
        let model = match node.kind {
            kind if matches!(kind, NodeKind::Agent | NodeKind::Explore) || kind.is_review() => {
                node.agent_model(config).unwrap_or_else(|| {
                    let executor = node.executor_in(config);
                    executor.assistant().name().to_string()
                })
            }
            _ => String::new(),
        };
        let text = |text: &Option<String>| text.clone().filter(|text| !text.trim().is_empty());
        let message = text(&node.message);
        let detail = message
            .map(|message| translate_wait(&message.into()).to_string())
            .or_else(|| shutdown_when(node))
            .or_else(|| text(&node.command))
            .unwrap_or_else(|| node.goal.clone());
        let mut foot = model;
        if node.attempts > 1 {
            let attempts = t("orchestrator.card.attempts");
            let gap = if foot.is_empty() { "" } else { " · " };
            foot = format!("{foot}{gap}{attempts} {}", node.attempts);
        }
        let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
        CardText {
            kind: state_style::capitalized(&kind),
            id: node.id.clone().into(),
            state: state_style::node_of(node.kind, node.state).label(),
            title: one_line(&node.title),
            detail: excerpt(&detail, 2000),
            foot: one_line(&foot),
            when: shutdown_when(node).map(SharedString::from),
        }
    }

    // -----------------------------------------------------------------------
    // Édition
    // -----------------------------------------------------------------------

    /// Applique une modification du graphe, l'enregistre, ou explique son refus.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Board) -> Result<Option<Change>, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = &mut self.board else { return };
        match change(board) {
            Ok(None) => {}
            Ok(Some(change)) => {
                let running = board.graph().status == GraphStatus::Running;
                if running && change == Change::Structure {
                    self.sync.hold();
                } else {
                    self.sync.record(change);
                    self.schedule_save(cx);
                }
                self.rewrite();
            }
            Err(refusal) => {
                let note = Notification::warning(refusal_text(&refusal));
                self.show(note, cx);
            }
        }
        cx.notify();
    }

    pub fn set_editing(&mut self, editing: bool, cx: &mut Context<Self>) {
        self.commit_names(cx);
        self.commit_read_only(cx);
        if let Some(board) = &mut self.board {
            // « Terminer » applique d'abord ce qui attend ; refusé, l'édition reste ouverte.
            if !editing && board.editing() && board.unapplied() {
                self.sync.close_after_apply();
                self.apply_edits(cx);
                return;
            }
            board.set_editing(editing);
        }
        self.read_only_error = None;
        self.names_stale = true;
        cx.notify();
    }

    /// Graphe tout juste créé : il s'ouvre en édition.
    pub fn edit_once_read(&mut self, cx: &mut Context<Self>) {
        if self.board.is_some() {
            self.set_editing(true, cx);
        } else {
            self.edit_wanted = true;
        }
    }

    /// « Appliquer » : enregistre d'un coup les modifications d'un graphe en cours.
    pub fn apply_edits(&mut self, cx: &mut Context<Self>) {
        // Graphe terminé entre-temps : le cœur refuserait.
        let ready = |board: &Board| board.unapplied() && board.can_edit();
        if self.board.as_ref().is_some_and(ready) {
            self.sync.apply();
            self.save(cx);
            cx.notify();
        }
    }

    /// « Abandonner » : revient au graphe du cœur.
    pub fn discard_edits(&mut self, cx: &mut Context<Self>) {
        let Some(board) = &mut self.board else { return };
        board.discard();
        self.sync.hold();
        self.rewrite();
        self.reload(cx);
        cx.notify();
    }

    /// L'onglet se ferme : ce qui attend est enregistré tout de suite. Faux si des modifications
    /// restent non enregistrées (projet pas prêt) : la vue va être détruite avec elles.
    pub fn flush(&mut self, cx: &mut Context<Self>) -> bool {
        self.commit_names(cx);
        self.commit_read_only(cx);
        self.save(cx);
        self.save_view_now(cx);
        // Une écriture en cours garde la vue, et reprend le reste à sa fin.
        self.sync.writing() || !self.sync.unsaved()
    }

    fn add(&mut self, kind: NodeKind, cx: &mut Context<Self>) {
        let title = t(&format!("orchestrator.newNode.{}", kind_key(kind)));
        let repo = self.repo.clone();
        self.change(|board| Ok(board.add(kind, &title, &repo)), cx);
    }

    /// Une saisie dans le formulaire d'un nœud.
    pub(in crate::ui) fn update_node(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut EditNode),
        cx: &mut Context<Self>,
    ) {
        self.change(|board| board.update_node(id, change), cx);
    }

    pub(in crate::ui) fn duplicate(&mut self, cx: &mut Context<Self>) {
        let suffix = t("orchestrator.form.copySuffix");
        self.change(|board| Ok(board.duplicate(&suffix)), cx);
    }

    /// Ctrl+Z : la dernière intercalation.
    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        self.change(Board::undo, cx);
    }

    /// Suppr : le lien sélectionné tout de suite, les nœuds après confirmation.
    pub(in crate::ui) fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = self.board.as_ref().filter(|board| board.editing()) else {
            return;
        };
        if board.removable_link().is_some() {
            self.change(Board::unlink, cx);
            return;
        }
        let ids = board.selected_nodes();
        if ids.is_empty() {
            return;
        }
        // Refusé avant de demander, pas après.
        if board.editable(&ids).is_err() {
            self.change(|board| board.remove(&ids), cx);
            return;
        }
        let question = match &ids[..] {
            [id] => {
                let title = board.node(id).map(|n| n.title.clone()).unwrap_or_default();
                t_with("orchestrator.form.deleteConfirm", &[("title", &title)])
            }
            _ => {
                let count = ids.len().to_string();
                t_with("orchestrator.form.deleteManyConfirm", &[("count", &count)])
            }
        };
        let accept = t("common.actions.delete");
        super::tasks::confirm(question, accept, cx.weak_entity(), window, cx, {
            move |this: &mut Self, _, cx| {
                let ids = ids.clone();
                this.change(|board| board.remove(&ids), cx);
            }
        });
    }

    /// Reprend le titre et l'objectif des champs.
    fn commit_names(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.board.as_mut().filter(|board| board.editing()) else {
            return;
        };
        let title = self.title.read(cx).value();
        let objective = self.objective.read(cx).value();
        if board.rename(&title, &objective) {
            self.sync.rename();
            self.rewrite();
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Reprend les dossiers en lecture seule du graphe (brouillon seulement), avec la validation
    /// du cœur : un dossier refusé n'est pas enregistré.
    fn commit_read_only(&mut self, cx: &mut Context<Self>) {
        let root = self.root(cx);
        let Some(board) = self.board.as_mut().filter(|board| board.editing()) else {
            return;
        };
        if board.graph().status != GraphStatus::Draft {
            return;
        }
        let paths = to_lines(&self.read_only_dirs.read(cx).value());
        if paths == board.graph().config.read_only_paths {
            self.read_only_error = None;
            cx.notify();
            return;
        }
        let refused = root.and_then(|root| read_only_dirs(&root, &paths, &[]).err());
        if let Some(error) = refused {
            let error = error.to_string();
            self.read_only_error = Some(error.clone().into());
            self.show(Notification::warning(error), cx);
        } else if board.configure(|config| config.read_only_paths = paths) {
            self.read_only_error = None;
            self.sync.configure();
            self.schedule_save(cx);
        }
        cx.notify();
    }

    /// Recopie le titre et l'objectif dans leurs champs, sauf pendant qu'on y écrit.
    fn fill_names(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = self.board.as_ref().filter(|_| self.names_stale) else {
            return;
        };
        let title: SharedString = board.graph().title.clone().into();
        let objective: SharedString = board.graph().objective.clone().into();
        let paths = board.graph().config.read_only_paths.join("\n");
        // Un texte refusé reste à l'écran, à corriger.
        if self.read_only_error.is_none()
            && !self.read_only_dirs.focus_handle(cx).is_focused(window)
        {
            self.read_only_dirs
                .update(cx, |input, cx| input.set_value(paths, window, cx));
        }
        if !self.title.focus_handle(cx).is_focused(window) {
            self.title
                .update(cx, |input, cx| input.set_value(title, window, cx));
        }
        if !self.objective.focus_handle(cx).is_focused(window) {
            self.objective
                .update(cx, |input, cx| input.set_value(objective, window, cx));
        }
        self.names_stale = false;
    }

    /// Notification dans la fenêtre du projet, d'où que vienne l'appel.
    fn show(&self, note: Notification, cx: &mut Context<Self>) {
        let window = self.window;
        cx.defer(move |cx| {
            // Fenêtre déjà fermée : plus personne à prévenir.
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        });
    }
}

/// Une ligne, sans retour ni blancs répétés.
fn one_line(text: &str) -> SharedString {
    // Seul le début se voit sur une carte.
    excerpt(text, 400)
}

fn excerpt(text: &str, length: usize) -> SharedString {
    let start: String = text.chars().take(length).collect();
    start
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

/// Quand éteindra une extinction encore en attente ; `None` pour les autres nœuds.
pub(in crate::ui) fn shutdown_when(node: &GraphNode) -> Option<String> {
    if node.kind != NodeKind::Shutdown || !node.state.is_editable() {
        return None;
    }
    let key = |name: &str| format!("orchestrator.card.shutdown.{name}");
    let waited = [
        (node.power_off.after_merge, "afterMerge"),
        (!node.depends.is_empty(), "afterLinks"),
    ];
    let after: Vec<String> = waited
        .into_iter()
        .filter(|(wanted, _)| *wanted)
        .map(|(_, name)| t(&key(name)).to_string())
        .collect();
    let and = t(&key("and")).to_string();
    let mut when = after.join(and.as_str());
    if let Some(at) = node.power_off.at {
        let at = format_at(at, lang());
        if when.is_empty() {
            when = t_with(&key("at"), &[("at", &at)]).to_string();
        } else {
            let not_before = t_with(&key("notBefore"), &[("at", &at)]);
            when = format!("{when}, {not_before}");
        }
    }
    (!when.is_empty()).then(|| t_with(&key("when"), &[("when", &when)]).to_string())
}

/// Nom d'un type de nœud dans les clés de traduction.
pub(super) fn kind_key(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Agent => "agent",
        NodeKind::Shell => "shell",
        NodeKind::Human => "human",
        NodeKind::Approval => "approval",
        NodeKind::Check => "check",
        NodeKind::Test => "test",
        NodeKind::Review => "review",
        NodeKind::Security => "security",
        NodeKind::Explore => "explore",
        NodeKind::Notify => "notify",
        NodeKind::Shutdown => "shutdown",
    }
}

fn refusal_text(refusal: &Refusal) -> SharedString {
    match refusal {
        Refusal::Locked(id) => t_with("orchestrator.form.lockedNode", &[("id", id)]),
        Refusal::Link { reason, from, to } => {
            // La fusion n'est pas un nœud : son nom, pas son identifiant.
            let from = match paint::end_label(from) {
                Some(key) => t(key).to_string(),
                None => from.clone(),
            };
            let values = [("from", from.as_str()), ("to", to.as_str())];
            match reason {
                LinkRefusal::SelfLink => t("orchestrator.form.refusal.self"),
                LinkRefusal::Exists => t_with("orchestrator.form.refusal.exists", &values),
                LinkRefusal::Cycle => t_with("orchestrator.form.refusal.cycle", &values),
                LinkRefusal::AfterShutdown => t("orchestrator.form.refusal.afterShutdown"),
                LinkRefusal::AfterMerge => t("orchestrator.form.refusal.afterMerge"),
            }
        }
    }
}

impl Focusable for GraphView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GraphView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fill_names(window, cx);
        let body = v_flex().size_full().text_sm();
        if self.board.is_none() {
            let (muted, danger) = (cx.theme().muted_foreground, cx.theme().danger);
            return body
                .items_center()
                .justify_center()
                .child(match &self.error {
                    Some(error) => div().p_4().text_color(danger).child(error.clone()),
                    None => h_flex()
                        .gap_2()
                        .text_color(muted)
                        .child(Spinner::new().small())
                        .child(t("editor.loading")),
                });
        }
        self.follow_selection(window, cx);
        self.follow_stats(cx);
        self.follow_view(cx);
        let docked = self.panel.clone();
        let docked = docked.filter(|_| !PanelState::prefs(cx).floating);
        // L'en-tête et les alertes sont au-dessus du canevas seul : le panneau du nœud prend toute la
        // hauteur, ses actions restent à l'écran dans une fenêtre basse.
        let graph = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(self.header(window, cx))
            .children(self.alerts(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_key_down(cx.listener(Self::enter_node))
                    .child(self.canvas(cx))
                    .child(self.corner(cx))
                    .children(self.floating(cx))
                    .children(self.aside(cx)),
            );
        body.text_base()
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(graph)
                    .when_some(docked, |row, panel| row.child(panel)),
            )
            .children(
                self.lightbox
                    .clone()
                    .map(|view| lightbox::overlay(view, window)),
            )
    }
}
