//! Panneau des modifications, équivalent de `src/components/Changes.tsx` : fichiers à cocher pour
//! le prochain commit, message (écrit, repris ou rédigé par l'assistant), commit, dépôt distant et
//! mises de côté.
//!
//! Comme dans la version Tauri, « indexer » un fichier, c'est le cocher : le commit ne prend que les
//! fichiers cochés, et le cœur les indexe à ce moment-là. Rien n'est lu ni écrit sur le fil
//! principal ; les règles du commit sont celles du brouillon du cœur (`git_model::draft`).

mod actions;
mod filter;
pub(in crate::ui) mod render;
mod stash;
#[cfg(test)]
pub(super) mod tests;

use std::collections::BTreeSet;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Subscription, Task, UniformListScrollHandle, Window,
};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{InputEvent, TextareaState};
use ideuh_core::core::{CoreEvent, executor};
use ideuh_core::git_cli::git_generate_cancel;
use ideuh_core::git_model::draft::Draft;

pub use self::actions::ignored_notice;
use self::filter::Filter;
use self::stash::StashView;
use super::GitProject;
use super::branches::BranchButton;
use super::diff::margins::Margins;
use crate::app::{self, Workspace};
use crate::editor::EditorView;
use crate::ui::i18n::t;

/// Attente avant d'enregistrer le brouillon : pas une écriture par frappe.
const SAVE_DELAY: Duration = Duration::from_millis(300);

pub struct ChangesView {
    workspace: Entity<Workspace>,
    git: Entity<GitProject>,
    editor: Entity<EditorView>,
    /// Brouillon du dépôt affiché ; `None` tant qu'il n'est pas lu.
    draft: Option<Draft>,
    /// Dépôt dont le brouillon est en cours de lecture.
    loading: Option<String>,
    /// Fichiers en conflit à la dernière lecture de l'état.
    conflicted: BTreeSet<String>,
    /// Parmi eux, ceux que leur conflit a décochés : ils seront recochés une fois résolus.
    set_aside: BTreeSet<String>,
    /// Le brouillon a changé depuis son dernier enregistrement.
    unsaved: bool,
    saving: Option<Task<()>>,
    message: Entity<TextareaState>,
    /// Rédaction du message en cours, et son dépôt ; son numéro écarte le résultat d'une rédaction
    /// annulée.
    generating: Option<(u64, String)>,
    generations: u64,
    filter: Filter,
    branches: Entity<BranchButton>,
    /// Mises de côté, quand elles sont affichées.
    stash: Option<Entity<StashView>>,
    _margins: Entity<Margins>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 5],
}

impl ChangesView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let git = cx.new(|cx| GitProject::new(workspace.clone(), cx));
        let branches = cx.new(|cx| BranchButton::new(git.clone(), cx));
        let message =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(t("git.commit.placeholder")));
        let margins = cx.new(|cx| Margins::new(git.clone(), editor.clone(), window, cx));
        let state = app::state(cx);
        let subscriptions = [
            cx.observe_in(&git, window, |this, _, window, cx| {
                this.follow_repo(window, cx);
                this.follow_conflicts(cx);
                cx.notify();
            }),
            cx.subscribe_in(&message, window, Self::typed),
            cx.subscribe_in(&state, window, |this, _, event: &CoreEvent, window, cx| {
                // La langue a pu changer.
                if matches!(event, CoreEvent::SettingsChanged(_)) {
                    this.show_placeholder(window, cx);
                    cx.notify();
                }
            }),
            // Onglet fermé ou application quittée : ce qui attendait d'être enregistré l'est.
            cx.on_release(|this, cx| this.leave(cx)),
            cx.on_app_quit(|this, cx| {
                this.leave(cx);
                std::future::ready(())
            }),
        ];
        Self {
            workspace,
            git,
            editor,
            draft: None,
            loading: None,
            conflicted: BTreeSet::new(),
            set_aside: BTreeSet::new(),
            unsaved: false,
            saving: None,
            message,
            generating: None,
            generations: 0,
            filter: Filter::default(),
            branches,
            stash: None,
            _margins: margins,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// État Git du projet, partagé avec les autres vues Git.
    pub fn git(&self) -> &Entity<GitProject> {
        &self.git
    }

    // -----------------------------------------------------------------------
    // Brouillon
    // -----------------------------------------------------------------------

    /// Prend le brouillon du dépôt affiché quand celui-ci change.
    fn follow_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.git.read(cx).dir().map(String::from) else {
            return;
        };
        let current = self.draft.as_ref().map(Draft::root);
        if self
            .loading
            .as_ref()
            .map_or(current == Some(&dir), |l| *l == dir)
        {
            return;
        }
        self.loading = Some(dir.clone());
        let previous = self.kept_draft().filter(|_| self.unsaved);
        self.draft = None;
        self.conflicted.clear();
        self.set_aside.clear();
        self.unsaved = false;
        self.saving = None;
        self.show_message(window, cx);
        let core = self.git.read(cx).core(cx);
        let reading = executor::spawn_blocking({
            let dir = dir.clone();
            move || {
                if let Some(previous) = previous {
                    save(&previous, &core);
                }
                // Illisible : on repart d'un brouillon vide, comme la version Tauri.
                Draft::load(&core, &dir).unwrap_or_else(|_| Draft::empty(&dir))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let draft = reading.await.unwrap_or_else(|_| Draft::empty(&dir));
            let _ = this.update_in(cx, |this, window, cx| {
                // Un autre dépôt a été choisi entre-temps.
                if this.loading.as_deref() != Some(draft.root()) {
                    return;
                }
                this.loading = None;
                this.draft = Some(draft);
                this.follow_conflicts(cx);
                this.show_message(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Le brouillon à enregistrer : un fichier décoché par son seul conflit n'y est pas, sans quoi il
    /// le resterait, une fois résolu, à la session suivante.
    fn kept_draft(&self) -> Option<Draft> {
        let mut draft = self.draft.clone()?;
        for path in &self.set_aside {
            draft.set_checked(path, true);
        }
        Some(draft)
    }

    /// Change le brouillon, et l'enregistre un peu plus tard.
    fn edit(&mut self, change: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        change(draft);
        self.unsaved = true;
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                let Some(draft) = this.kept_draft().filter(|_| this.unsaved) else {
                    return;
                };
                this.unsaved = false;
                let core = this.git.read(cx).core(cx);
                executor::spawn_blocking(move || save(&draft, &core));
            });
        }));
        cx.notify();
    }

    /// Dernière chance d'enregistrer : tout de suite, sur ce fil. Une rédaction en cours n'a plus
    /// personne à qui servir.
    fn leave(&mut self, cx: &mut App) {
        if let Some(draft) = self.kept_draft().filter(|_| self.unsaved) {
            save(&draft, &self.git.read(cx).core(cx));
            self.unsaved = false;
        }
        if let Some((_, root)) = self.generating.take() {
            git_generate_cancel(&root);
        }
    }

    /// Met le message du brouillon dans le champ.
    fn show_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft.as_ref().map_or("", |d| &d.message).to_string();
        self.message.update(cx, |message, cx| {
            if message.value().as_ref() != text {
                message.set_value(text, window, cx);
            }
        });
    }

    fn show_placeholder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let text = t(if self.generating.is_some() {
            "git.commit.generatingPlaceholder"
        } else {
            "git.commit.placeholder"
        });
        self.message.update(cx, |message, cx| {
            message.set_placeholder(text, window, cx);
        });
    }

    fn typed(
        &mut self,
        message: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = message.read(cx).value().to_string();
                self.edit(|draft| draft.message = text, cx);
            }
            // Ctrl+Entrée : commit ; avec Maj, commit et push.
            InputEvent::PressEnter {
                secondary: true,
                shift,
            } if self.can_commit(cx) => self.commit(*shift, window, cx),
            _ => {}
        }
    }
}

fn save(draft: &Draft, core: &ideuh_core::core::Core) {
    if let Err(e) = draft.save(core) {
        eprintln!("[ideuh] brouillon de commit non enregistré : {e}");
    }
}

impl EventEmitter<PanelEvent> for ChangesView {}

impl Focusable for ChangesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for ChangesView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.changes"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ChangesView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.changes")
    }
}
