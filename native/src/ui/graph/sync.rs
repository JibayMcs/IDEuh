//! Lecture et enregistrement d'un graphe par le cœur, hors du fil principal.
//!
//! Une seule écriture à la fois, et jamais de lecture appliquée par-dessus une modification pas
//! encore enregistrée ou un geste en cours : elle ferait revenir l'affichage en arrière. Elle est
//! alors refaite ensuite.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use gpui::{Context, Task};
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, executor};
use ideuh_core::error::Result;
use ideuh_core::graph_model::edit::{self, Positions};
use ideuh_core::orchestrator::store::{
    graph_get, graph_positions, graph_rename, graph_save, graph_set_config,
};
use ideuh_core::orchestrator::{GraphConfig, NodeEdit, Planned};
use ideuh_core::{media, repos, scheduler};

use super::GraphView;
use super::look::Kept;
use super::state::{Board, Change};
use crate::ui::i18n::t;

/// Attente avant d'enregistrer : une suite de modifications part en une fois.
const SAVE_DELAY: Duration = Duration::from_millis(400);
/// Attente avant de relire : un graphe qui tourne s'annonce souvent plusieurs fois de suite.
const RELOAD_DELAY: Duration = Duration::from_millis(150);
const MEDIA_DELAY: Duration = Duration::from_millis(300);

/// Actions sur l'exécution. Elles partent après les modifications en attente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Exécuter, ou reprendre.
    Run,
    Pause,
    Cancel,
}

/// Modifications pas encore enregistrées.
#[derive(Default)]
struct Pending {
    structure: bool,
    /// « Appliquer » : l'utilisateur a demandé d'enregistrer les nœuds, même graphe en cours.
    applied: bool,
    positions: HashMap<String, (Option<f64>, Option<f64>)>,
    config: bool,
    names: bool,
}

impl Pending {
    fn is_empty(&self) -> bool {
        !self.structure && self.positions.is_empty() && !self.config && !self.names
    }
}

#[derive(Default)]
pub struct Sync {
    pending: Pending,
    /// Écriture (ou action) en cours.
    writing: bool,
    /// L'écriture en cours porte des nœuds que l'utilisateur n'a pas demandé d'enregistrer.
    auto_nodes: bool,
    action: Option<Action>,
    close_editing: bool,
    /// Lecture en cours ; `true` : à refaire à son arrivée.
    reading: Option<bool>,
    /// Une lecture a été écartée ou demandée pendant une écriture.
    stale: bool,
    /// Incrémenté à chaque écriture : une lecture lancée avant ne vaut plus rien à son arrivée.
    generation: u64,
    reading_media: Option<bool>,
    save_timer: Option<Task<()>>,
    reload_timer: Option<Task<()>>,
    media_timer: Option<Task<()>>,
}

impl Sync {
    pub fn record(&mut self, change: Change) {
        match change {
            Change::Structure => self.pending.structure = true,
            Change::Positions(positions) => {
                let positions = positions.into_iter().map(|(id, x, y)| (id, (x, y)));
                self.pending.positions.extend(positions);
            }
        }
    }

    pub fn rename(&mut self) {
        self.pending.names = true;
    }

    pub fn configure(&mut self) {
        self.pending.config = true;
    }

    /// Graphe en cours : les nœuds modifiés attendent « Appliquer ».
    pub fn hold(&mut self) {
        self.pending.structure = false;
        self.pending.applied = false;
        self.close_editing = false;
    }

    /// « Appliquer » : les nœuds partent à la prochaine écriture.
    pub fn apply(&mut self) {
        self.pending.structure = true;
        self.pending.applied = true;
    }

    /// L'édition se referme une fois les modifications appliquées.
    pub fn close_after_apply(&mut self) {
        self.close_editing = true;
    }

    pub fn writing(&self) -> bool {
        self.writing
    }

    /// Une action de l'utilisateur est en route.
    pub fn acting(&self) -> bool {
        self.action.is_some()
    }

    /// Des modifications attendent encore d'être enregistrées.
    pub(super) fn unsaved(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Le cœur peut encore retenir des nœuds modifiés, si le graphe vient d'être repris.
    pub(super) fn may_hold(&self) -> bool {
        self.auto_nodes || self.pending.structure
    }

    /// Une écriture part : les lectures lancées jusque-là sont périmées.
    fn begin_write(&mut self) {
        self.writing = true;
        self.generation += 1;
    }

    /// Une lecture lancée à `started` a été doublée par une écriture depuis.
    fn superseded(&self, started: u64) -> bool {
        self.generation != started
    }

    #[cfg(all(test, unix))]
    pub fn idle(&self) -> bool {
        self.pending.is_empty() && !self.writing && self.reading.is_none() && !self.stale
    }
}

/// Ce qu'une écriture envoie au cœur.
struct Write {
    names: Option<(String, String)>,
    config: Option<GraphConfig>,
    /// Nœuds affichés, et ceux d'où partent leurs modifications.
    nodes: Option<(Vec<NodeEdit>, Vec<NodeEdit>)>,
    /// Nœuds enregistrés sans que l'utilisateur l'ait demandé : retenus si le graphe est en cours.
    auto: bool,
    positions: Positions,
    action: Option<Action>,
}

/// Ce que le cœur a fait d'une écriture.
struct Sent {
    /// Le graphe tel qu'enregistré, si ses nœuds l'ont été.
    saved: Option<Planned>,
    /// Nœuds retenus : le graphe est en cours, ils attendent « Appliquer ».
    held: bool,
}

impl Write {
    fn new(pending: Pending, action: Option<Action>, board: &Board) -> Self {
        let graph = board.graph();
        Self {
            names: pending
                .names
                .then(|| (graph.title.clone(), graph.objective.clone())),
            config: pending.config.then(|| graph.config.clone()),
            nodes: pending
                .structure
                .then(|| (edit::editable(&graph.nodes), board.saved().to_vec())),
            // Exécuter ou reprendre emporte ce qui est affiché, comme « Appliquer ».
            auto: !pending.applied && action != Some(Action::Run),
            positions: {
                let positions = pending.positions.into_iter();
                positions.map(|(id, (x, y))| (id, x, y)).collect()
            },
            action,
        }
    }

    async fn send(self, core: &Core, root: &str, id: i64) -> Result<Sent> {
        if let Some((title, objective)) = self.names {
            graph_rename(core, root, id, title, objective).await?;
        }
        if let Some(config) = self.config {
            graph_set_config(core, root, id, config).await?;
        }
        let (saved, held) = match self.nodes {
            Some((nodes, base)) => {
                let saved = graph_save(core, root, id, nodes, Some(base), self.auto).await?;
                let held = saved.is_none();
                (saved, held)
            }
            None => (None, false),
        };
        // Le graphe entier contient déjà les positions.
        if saved.is_none() && !self.positions.is_empty() {
            graph_positions(core, root, id, self.positions).await?;
        }
        match self.action {
            Some(Action::Run) => scheduler::graph_run(core, root, id).await?,
            Some(Action::Pause) => scheduler::graph_pause(core, root, id).await?,
            Some(Action::Cancel) => scheduler::graph_cancel(core, root, id, None).await?,
            None => {}
        }
        Ok(Sent { saved, held })
    }
}

impl GraphView {
    pub(super) fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        self.sync.reload_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELOAD_DELAY).await;
            let _ = this.update(cx, |this, cx| this.reload(cx));
        }));
    }

    pub(super) fn schedule_media(&mut self, cx: &mut Context<Self>) {
        self.sync.media_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MEDIA_DELAY).await;
            let _ = this.update(cx, |this, cx| this.reload_media(cx));
        }));
    }

    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.sync.save_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        }));
    }

    /// Une relecture effacerait ce que l'utilisateur est en train de changer.
    fn busy(&self) -> bool {
        let gesture = self.board.as_ref().is_some_and(|b| b.gesture().is_some());
        gesture || self.sync.writing || !self.sync.pending.is_empty()
    }

    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.sync.reading {
            *again = true;
            return;
        }
        if self.busy() {
            self.sync.stale = true;
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.sync.stale = false;
        self.sync.reading = Some(false);
        let (id, started) = (self.id, self.sync.generation);
        // La présentation gardée se lit avec le graphe : il s'affiche tout de suite comme on l'a
        // laissé.
        let kept = self.board.is_none().then(|| Kept::files(&core, &root, id));
        let reading = executor::spawn(async move {
            let planned = graph_get(&core, &root, id).await?;
            let kept = match kept.flatten() {
                Some(files) => {
                    let created_at = planned.graph.created_at;
                    let reading = executor::spawn_blocking(move || files.read(created_at));
                    reading.await.ok()
                }
                None => None,
            };
            Ok((planned, kept))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                let again = this.sync.reading.take() == Some(true);
                if this.sync.superseded(started) {
                    // Une écriture a commencé pendant la lecture : ce qu'elle a lu peut être
                    // antérieur, il ne doit pas revenir à l'affichage. Refaite tout de suite.
                    this.reload(cx);
                } else {
                    match result {
                        // Modifié pendant la lecture : elle est déjà périmée.
                        Ok(_) if this.busy() => this.sync.stale = true,
                        Ok((planned, kept)) => {
                            if let Some(kept) = kept {
                                this.keep(kept, cx);
                            }
                            this.apply(planned, cx);
                        }
                        // Le graphe affiché reste à l'écran : l'erreur doit se voir.
                        Err(error) if this.board.is_some() => {
                            this.show(Notification::error(error), cx);
                        }
                        Err(error) => this.error = Some(error.into()),
                    }
                    if again {
                        this.reload(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply(&mut self, planned: Planned, cx: &mut Context<Self>) {
        match &mut self.board {
            Some(board) => board.apply(planned),
            None => {
                let mut board = Board::new(planned);
                board.set_read_only(self.locked(cx));
                if std::mem::take(&mut self.edit_wanted) {
                    board.set_editing(true);
                }
                if let Some(view) = self.views.read.take() {
                    board.restore(view);
                }
                self.views.start(board.view_revision());
                self.board = Some(board);
                // Arrivés avant le graphe, les médias n'avaient pas où se poser.
                self.reload_media(cx);
            }
        }
        self.error = None;
        self.names_stale = true;
        self.stats.stale = true;
        self.rewrite();
        cx.notify();
    }

    /// Reprend la relecture que le geste ou l'écriture qui vient de finir avait repoussée.
    pub(super) fn catch_up(&mut self, cx: &mut Context<Self>) {
        if self.sync.stale && !self.busy() {
            self.reload(cx);
        }
    }

    pub(super) fn reload_media(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.sync.reading_media {
            *again = true;
            return;
        }
        let Some((core, root)) = self.project(cx).filter(|_| self.board.is_some()) else {
            return;
        };
        self.sync.reading_media = Some(false);
        let id = self.id;
        let reading = executor::spawn(async move { media::graph_media(&core, &root, id).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                let again = this.sync.reading_media.take() == Some(true);
                match (result, &mut this.board) {
                    (Ok(items), Some(board)) => {
                        let paths = items.iter().filter_map(|item| item.thumb.as_deref());
                        this.thumbs.retain(&paths.collect(), cx);
                        board.set_media(items);
                    }
                    (Err(error), _) => eprintln!("[ideuh] médias du graphe : {error}"),
                    _ => {}
                }
                if again {
                    this.reload_media(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lance une action, après ce qui reste à enregistrer.
    pub(super) fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.sync.action.is_none() {
            self.sync.action = Some(action);
            self.save(cx);
            cx.notify();
        }
    }

    /// Enregistre tout de suite ce qui attend.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        self.sync.save_timer = None;
        if self.sync.writing {
            // Repris à la fin de l'écriture en cours.
            return;
        }
        let action = self.sync.action;
        if self.sync.pending.is_empty() && action.is_none() {
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            if self.sync.action.take().is_some() {
                let note = Notification::warning(t("native.graph.notReady"));
                self.show(note, cx);
                cx.notify();
            }
            return;
        };
        let Some(board) = &self.board else { return };
        let pending = std::mem::take(&mut self.sync.pending);
        let write = Write::new(pending, action, board);
        let sent = write.nodes.as_ref().map(|(nodes, _)| nodes.clone());
        let revision = board.revision();
        self.sync.begin_write();
        self.sync.auto_nodes = write.nodes.is_some() && write.auto;
        let id = self.id;
        let sending = executor::spawn(async move { write.send(&core, &root, id).await });
        // Onglet fermé entre-temps : la vue vit jusqu'à ce que tout soit enregistré.
        let view = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = flatten(sending.await);
            view.update(cx, |this, cx| {
                this.sync.writing = false;
                this.sync.auto_nodes = false;
                if action.is_some() {
                    this.sync.action = None;
                }
                match result {
                    Ok(Sent { held: true, .. }) => {
                        // Repris sans que l'affichage le sache encore : relu ensuite, sans perdre
                        // ces modifications.
                        if let Some(board) = &mut this.board {
                            board.hold();
                        }
                        this.sync.stale = true;
                    }
                    Ok(Sent { saved, .. }) => {
                        if let (Some(board), Some(sent)) = (&mut this.board, sent) {
                            // La suite part de ce qui vient d'être écrit.
                            board.rebase(sent);
                            if board.revision() == revision {
                                board.applied();
                                if std::mem::take(&mut this.sync.close_editing) {
                                    board.finish_editing();
                                    this.names_stale = true;
                                }
                            }
                        }
                        match saved {
                            Some(planned) if !this.busy() => this.apply(planned, cx),
                            // Modifié pendant l'écriture : relu ensuite.
                            Some(_) => this.sync.stale = true,
                            None => {}
                        }
                    }
                    Err(error) => {
                        this.show(Notification::error(error), cx);
                        this.sync.close_editing = false;
                        this.revision.after_save = None;
                        // L'affichage revient à ce qui est vraiment enregistré ; les modifications
                        // d'un graphe en cours restent, à corriger ou à abandonner.
                        this.sync.stale = true;
                    }
                }
                if !this.sync.pending.is_empty() || this.sync.action.is_some() {
                    this.save(cx);
                }
                this.saved(cx);
                this.catch_up(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Dépôt des nouveaux nœuds : celui de la racine, sinon le premier du projet.
    pub(super) fn find_repo(&mut self, cx: &mut Context<Self>) {
        let Some((_, root)) = self.project(cx) else {
            return;
        };
        let finding = executor::spawn_blocking(move || repos::ids(Path::new(&root)));
        cx.spawn(async move |this, cx| {
            let ids = finding.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.repos.clone_from(&ids);
                cx.notify();
                if !ids.iter().any(String::is_empty) {
                    this.repo = ids.into_iter().next().unwrap_or_default();
                }
            });
        })
        .detach();
    }

    /// Les médias de ce nœud ont été regardés.
    pub(in crate::ui) fn seen(&mut self, node: String, cx: &mut Context<Self>) {
        let fresh = |board: &Board| board.media(&node).iter().any(|item| !item.seen);
        let read_only = self
            .board
            .as_ref()
            .is_none_or(|b| b.read_only() || !fresh(b));
        let Some((core, root)) = self.project(cx).filter(|_| !read_only) else {
            return;
        };
        let id = self.id;
        let marking =
            executor::spawn(
                async move { media::graph_media_seen(&core, &root, id, Some(node)).await },
            );
        cx.spawn(async move |this, cx| {
            if let Err(error) = flatten(marking.await) {
                eprintln!("[ideuh] médias vus : {error}");
            }
            let _ = this.update(cx, |this, cx| this.reload_media(cx));
        })
        .detach();
    }
}

/// Un travail qui panique est un échec comme un autre.
pub(in crate::ui) fn flatten<T, E: std::fmt::Display>(
    joined: std::result::Result<Result<T>, E>,
) -> std::result::Result<T, String> {
    match joined {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::Sync;

    #[test]
    fn a_read_started_before_a_write_is_superseded() {
        let mut sync = Sync::default();
        let started = sync.generation;
        assert!(!sync.superseded(started));
        sync.begin_write();
        assert!(sync.writing);
        assert!(sync.superseded(started));
        // Une lecture lancée après cette écriture reste valable.
        assert!(!sync.superseded(sync.generation));
    }
}
