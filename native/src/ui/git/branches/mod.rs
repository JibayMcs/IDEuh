//! Menu des branches, équivalent de `src/components/BranchMenu.tsx` : branches locales et
//! distantes, bascule, création, renommage, suppression et fusion. [`BranchButton`] est la branche
//! courante d'une barre ; un clic ouvre le menu.
//!
//! Fetch, pull et push sont à côté, dans la barre du panneau Modifications.

mod render;
#[cfg(test)]
mod tests;

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, EventEmitter, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, UniformListScrollHandle, Window, px,
};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::popover::Popover;
use ideuh_core::core::executor;
use ideuh_core::git::{BranchInfo, git_branches};

use super::GitProject;
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Branche courante ; un clic ouvre [`BranchMenu`].
pub struct BranchButton {
    git: Entity<GitProject>,
    menu: Option<(Entity<BranchMenu>, Subscription)>,
    _changes: Subscription,
}

impl BranchButton {
    pub fn new(git: Entity<GitProject>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&git, |_, _, cx| cx.notify());
        Self {
            git,
            menu: None,
            _changes: changes,
        }
    }

    pub fn toggle(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = open.then(|| {
            let git = self.git.clone();
            let menu = cx.new(|cx| BranchMenu::new(git, window, cx));
            let filter = menu.read(cx).filter.focus_handle(cx);
            // Une fois le menu affiché, qui prend d'abord le focus.
            window.defer(cx, move |window, cx| filter.focus(window, cx));
            let closing = cx.subscribe(&menu, |this, _, _: &Close, cx| {
                this.menu = None;
                cx.notify();
            });
            (menu, closing)
        });
        cx.notify();
    }
}

impl Render for BranchButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.git.read(cx).status();
        let branch = status.branch.clone().unwrap_or_default();
        let (label, hint) = match &status.upstream {
            _ if status.detached => {
                let text = t_with("git.branchMenu.detached", &[("name", &branch)]);
                (text.clone(), text)
            }
            Some(upstream) => (
                branch.into(),
                t_with("git.branchMenu.currentTracking", &[("upstream", upstream)]),
            ),
            None => (branch.into(), t("git.branchMenu.currentNoUpstream")),
        };
        let view = cx.weak_entity();
        let menu = self.menu.as_ref().map(|(menu, _)| menu.clone());
        Popover::new("menu-des-branches")
            .open(menu.is_some())
            .on_open_change(move |open, window, cx| {
                let _ = view.update(cx, |this, cx| this.toggle(*open, window, cx));
            })
            .trigger(
                Button::new("branche")
                    .ghost()
                    .xsmall()
                    .max_w(px(220.))
                    .icon(IconName::GitBranch)
                    .label(label)
                    .tooltip(hint),
            )
            .when_some(menu, |popover, menu| popover.child(menu))
    }
}

/// Le menu a fini : une action est lancée.
struct Close;

/// Nom demandé avant d'agir.
#[derive(Debug, Clone, PartialEq)]
enum Form {
    /// `from` : la branche courante si absent.
    Create {
        from: Option<String>,
    },
    Rename {
        old: String,
    },
}

/// Ligne de la liste : le titre d'un groupe, ou l'indice d'une branche.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Local,
    Remote,
    None,
    Branch(usize),
}

/// Branches dont le nom contient `query`, locales puis distantes.
fn rows(branches: &[BranchInfo], query: &str) -> Vec<Row> {
    let query = query.trim().to_lowercase();
    let group = |remote: bool| {
        let found = branches.iter().enumerate();
        found
            .filter(move |(_, b)| b.remote == remote)
            .filter(|(_, b)| b.name.to_lowercase().contains(&query))
            .map(|(index, _)| Row::Branch(index))
            .collect::<Vec<_>>()
    };
    let (local, remote) = (group(false), group(true));
    let mut rows = vec![Row::Local];
    if local.is_empty() {
        rows.push(Row::None);
    }
    rows.extend(local);
    if !remote.is_empty() {
        rows.push(Row::Remote);
        rows.extend(remote);
    }
    rows
}

pub struct BranchMenu {
    git: Entity<GitProject>,
    branches: Vec<BranchInfo>,
    rows: Vec<Row>,
    /// Dépôt et lecture de l'état auxquels correspond `branches`.
    read: Option<(Option<String>, u64)>,
    loaded: bool,
    error: Option<SharedString>,
    filter: Entity<InputState>,
    /// Branche dont les actions sont affichées.
    selected: Option<String>,
    form: Option<Form>,
    name: Entity<InputState>,
    /// Basculer sur la branche créée.
    switch: bool,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Close> for BranchMenu {}

impl BranchMenu {
    fn new(git: Entity<GitProject>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |key, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(t(key)))
        };
        let filter = input("git.branchMenu.filterPlaceholder", window, cx);
        let name = input("git.branch.namePlaceholder", window, cx);
        let subscriptions = [
            cx.observe(&git, |this, _, cx| {
                this.reload(cx);
                cx.notify();
            }),
            cx.subscribe(&filter, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.arrange(cx);
                }
            }),
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let mut this = Self {
            git,
            branches: Vec::new(),
            rows: Vec::new(),
            read: None,
            loaded: false,
            error: None,
            filter,
            selected: None,
            form: None,
            name,
            switch: true,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.rows = rows(&self.branches, &self.filter.read(cx).value());
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let wanted = (git.dir().map(String::from), git.revision());
        if self.read.as_ref() == Some(&wanted) {
            return;
        }
        self.read = Some(wanted.clone());
        let Some(dir) = wanted.0.clone().filter(|_| git.status().is_repo) else {
            self.branches.clear();
            self.loaded = true;
            return self.arrange(cx);
        };
        let core = git.core(cx);
        let reading = executor::spawn(async move { git_branches(&core, &dir).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie.
                if this.read.as_ref() != Some(&wanted) {
                    return;
                }
                this.loaded = true;
                match result {
                    Ok(branches) => {
                        this.branches = branches;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                this.arrange(cx);
            });
        })
        .detach();
    }

    fn selected(&self) -> Option<&BranchInfo> {
        let name = self.selected.as_ref()?;
        self.branches.iter().find(|b| b.name == *name)
    }

    /// Montre ou cache les actions d'une branche.
    fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        let shown = self.selected.as_deref() == Some(name);
        self.selected = (!shown).then(|| name.to_string());
        cx.notify();
    }

    /// Ferme le menu, puis lance l'action sur le dépôt.
    fn act(
        &mut self,
        action: impl FnOnce(&mut GitProject, &mut Window, &mut Context<GitProject>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(Close);
        self.git.update(cx, |git, cx| action(git, window, cx));
    }

    /// Bascule sur une branche, ou suit la tâche dont c'est la branche ; rien si c'est la courante.
    /// Le worktree d'une tâche suivie garde sa branche.
    fn checkout(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.branches.iter().find(|b| b.name == name && !b.current) else {
            return;
        };
        let (name, remote) = (branch.name.clone(), branch.remote);
        let git = self.git.read(cx);
        let task = git.task_of_branch(&name).filter(|_| !remote);
        if let Some(task) = task.map(|task| task.task.clone()) {
            let follow =
                move |git: &mut GitProject, _: &mut Window, cx: &mut Context<GitProject>| {
                    git.focus_task(Some(&task), cx);
                };
            return self.act(follow, window, cx);
        }
        if git.focused().is_some() {
            return;
        }
        self.act(
            move |git, window, cx| git.checkout(name, remote, window, cx),
            window,
            cx,
        );
    }

    fn start(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        let text = match &form {
            Form::Create { .. } => String::new(),
            Form::Rename { old } => old.clone(),
        };
        self.form = Some(form);
        self.name.update(cx, |name, cx| {
            name.set_value(text, window, cx);
            name.focus(window, cx);
        });
        cx.notify();
    }

    fn typed_name(&self, cx: &Context<Self>) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_string();
        (!name.is_empty()).then_some(name)
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(name), Some(form)) = (self.typed_name(cx), self.form.clone()) else {
            return;
        };
        let switch = self.switch;
        self.act(
            move |git, window, cx| match form {
                Form::Create { from } => git.create_branch(name, from, switch, window, cx),
                Form::Rename { old } if old != name => git.rename_branch(old, name, window, cx),
                Form::Rename { .. } => {}
            },
            window,
            cx,
        );
    }
}
