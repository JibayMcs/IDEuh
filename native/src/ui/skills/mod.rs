//! La page Skills, onglet du centre unique par projet : les skills que Claude y voit, à lire et à
//! modifier. Inventaire, lecture et écriture sont ceux du cœur (`ideuh_core::skills`), le texte et
//! l'aperçu ceux de l'éditeur.
//!
//! Un texte pas enregistré ne se perd jamais sans question : changement de skill (ici), fermeture de
//! l'onglet (`graph/tabs.rs`), du projet ou de l'application (`Workspace::set_draft`), changement
//! sur le disque (bandeau : recharger ou garder).
//!
//! Les skills de l'utilisateur et des plugins sont hors du projet, donc hors de sa surveillance :
//! tant que la page est affichée, elle relit le disque toutes les [`POLL`].

mod render;
#[cfg(all(test, unix))]
mod tests;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ScrollHandle, SharedString, Subscription, Task, Window,
};
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState, Rope};
use gpui_component::notification::Notification;
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::platform::Slash;
use ideuh_core::skills::{self, SkillEntry, SkillOrigin, SkillText, header};

use crate::app::Workspace;
use crate::editor::linked::{Link, Linked, Sides};
use crate::editor::{EditorView, SideText};
use crate::ui::git::Question;
use crate::ui::graph::pages::{OpenPage, PageShown, RenamePage};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::markdown::{self, Followed, Mode, Preview, images::Images, links::Place};

/// Clé de la page, une par projet.
pub const KEY: &str = "skills";
/// Délai entre deux relectures du disque.
const POLL: Duration = Duration::from_secs(2);

/// Demande d'ouvrir la page depuis une vue qui n'a pas l'éditeur du projet (les réglages).
#[derive(Debug, Clone, Copy)]
pub struct OpenSkills;

impl EventEmitter<OpenSkills> for Workspace {}

/// La page Skills du projet.
pub fn page(workspace: &Entity<Workspace>, editor: &Entity<EditorView>) -> OpenPage {
    let (workspace, editor) = (workspace.clone(), editor.clone());
    OpenPage {
        key: KEY.into(),
        title: t("native.skills.title"),
        icon: IconName::Sparkles,
        build: Rc::new(move |window, cx| {
            let (workspace, editor) = (workspace.clone(), editor.clone());
            let view = cx.new(|cx| SkillsPage::new(workspace, editor, window, cx));
            let focus = view.focus_handle(cx);
            (view.into(), focus)
        }),
        again: Rc::new(|view, _, cx| {
            if let Ok(view) = view.clone().downcast::<SkillsPage>() {
                view.update(cx, |page, cx| page.refresh(cx));
            }
        }),
    }
}

/// Ouvre la page, ou y revient.
pub fn open(workspace: &Entity<Workspace>, editor: &Entity<EditorView>, cx: &mut App) {
    let page = page(workspace, editor);
    workspace.update(cx, |_, cx| cx.emit(page));
}

/// Ce que le disque dit d'un texte modifié ici.
pub(crate) enum Disk {
    /// Il a changé : voici sa version.
    Changed(SkillText),
    /// Le skill n'y est plus, ou ne se lit plus.
    Gone,
}

/// Le skill affiché.
pub(crate) struct Open {
    pub entry: SkillEntry,
    /// L'éditeur, celui des fichiers.
    pub text: SideText,
    /// Version du disque dont part le texte.
    base: SkillText,
    /// Texte de l'éditeur quand il est celui de `base`.
    clean: SharedString,
    pub dirty: bool,
    pub disk: Option<Disk>,
    pub preview: Entity<Preview>,
    /// Défilement lié du texte et de l'aperçu.
    link: Link,
    /// Version livrée, montrée à côté.
    pub shipped: Option<SideText>,
    _events: [Subscription; 2],
}

/// Résultat d'une relecture : l'inventaire, et le texte du skill affiché.
type Read = (Vec<SkillEntry>, Option<Result<SkillText, String>>);

pub struct SkillsPage {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    /// `None` : pas encore lu.
    pub(crate) entries: Option<Result<Vec<SkillEntry>, SharedString>>,
    pub(crate) search: Entity<InputState>,
    /// Ligne de la liste que le clavier désigne, parmi les skills montrés.
    pub(crate) cursor: usize,
    pub(crate) list_focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    pub(crate) open: Option<Open>,
    /// Lecture seule par défaut ; la même bascule que l'éditeur.
    pub(crate) mode: Mode,
    /// Skill en cours de lecture.
    pub(crate) loading: Option<String>,
    pub(crate) failed: Option<SharedString>,
    pub(crate) saving: bool,
    /// Change à chaque lecture demandée ou écriture : une relecture dépassée est ignorée.
    ticket: u64,
    visible: bool,
    refreshing: bool,
    /// Une relecture a été demandée pendant la précédente.
    again: bool,
    focus: FocusHandle,
    window: AnyWindowHandle,
    _polling: Task<()>,
    _subscriptions: [Subscription; 3],
}

impl Focusable for SkillsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Linked for SkillsPage {
    fn sides(&mut self) -> Option<Sides<'_>> {
        let open = self.open.as_mut()?;
        let state = open.text.state.clone();
        Some((&mut open.link, state, open.preview.clone()))
    }

    fn presentation(&self, _: &App) -> Mode {
        self.mode
    }

    fn line_height(&self, cx: &App) -> f32 {
        self.editor.read(cx).text_line_height()
    }
}

impl SkillsPage {
    fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("native.skills.searchPlaceholder"))
        });
        let subscriptions = [
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.cursor = 0;
                    cx.notify();
                }
            }),
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| match event {
                CoreEvent::Project {
                    event: ProjectEvent::FsChanged(_),
                    ..
                } if this.visible => this.refresh(cx),
                CoreEvent::SettingsChanged(_) => cx.notify(),
                _ => {}
            }),
            cx.subscribe(&workspace, |this, _, shown: &PageShown, cx| {
                let visible = shown.0.as_deref() == Some(KEY);
                if std::mem::replace(&mut this.visible, visible) != visible && visible {
                    this.refresh(cx);
                }
            }),
        ];
        let polling = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let alive = this.update(cx, |this, cx| {
                    if this.visible {
                        this.refresh(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // La page retirée, son brouillon ne protège plus rien.
        cx.on_release(|this, cx| {
            this.workspace
                .update(cx, |workspace, _| workspace.set_draft(None));
        })
        .detach();
        let mut page = Self {
            workspace,
            editor,
            entries: None,
            search,
            cursor: 0,
            list_focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            open: None,
            mode: Mode::Preview,
            loading: None,
            failed: None,
            saving: false,
            ticket: 0,
            visible: true,
            refreshing: false,
            again: false,
            focus: cx.focus_handle(),
            window: window.window_handle(),
            _polling: polling,
            _subscriptions: subscriptions,
        };
        page.refresh(cx);
        page
    }

    /// Un texte modifié attend d'être enregistré.
    pub fn is_dirty(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.dirty)
    }

    fn project(&self, cx: &App) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let root = workspace.root()?.slash();
        Some((workspace.core().clone(), root))
    }

    /// Relit l'inventaire et le skill affiché, hors du fil principal.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing || self.saving {
            self.again = true;
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.refreshing = true;
        let id = self.open.as_ref().map(|open| open.entry.id.clone());
        let ticket = self.ticket;
        let reading = executor::spawn(async move {
            let entries = skills::list(&core, &root).await?;
            let text = match id {
                Some(id) => Some(
                    skills::read(&core, &root, id)
                        .await
                        .map_err(|e| e.to_string()),
                ),
                None => None,
            };
            Ok::<Read, ideuh_core::error::Error>((entries, text))
        });
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let read = match reading.await {
                Ok(read) => read.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.refreshed(ticket, read, window, cx))
            });
        })
        .detach();
    }

    fn refreshed(
        &mut self,
        ticket: u64,
        read: Result<Read, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refreshing = false;
        // Un autre skill demandé ou un enregistrement depuis : ce texte est dépassé.
        if self.ticket == ticket {
            self.apply(read, window, cx);
        } else {
            self.again = true;
        }
        if std::mem::take(&mut self.again) {
            self.refresh(cx);
        }
    }

    fn apply(&mut self, read: Result<Read, String>, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, text) = match read {
            Ok(read) => read,
            Err(e) => {
                // La liste déjà lue reste : la prochaine relecture réessaie.
                if !matches!(self.entries, Some(Ok(_))) {
                    self.entries = Some(Err(e.into()));
                    cx.notify();
                }
                return;
            }
        };
        let mut changed = !matches!(&self.entries, Some(Ok(known)) if *known == entries);
        let found = self
            .open
            .as_ref()
            .and_then(|open| entries.iter().find(|e| e.id == open.entry.id))
            .cloned();
        self.entries = Some(Ok(entries));
        if let (Some(open), Some(text)) = (&mut self.open, text) {
            match (found, text) {
                (Some(entry), Ok(disk)) => {
                    if open.entry != entry {
                        open.entry = entry;
                        changed = true;
                    }
                    if disk.hash == open.base.hash {
                        changed |= open.disk.take().is_some();
                    } else if !open.dirty {
                        self.show_text(disk, window, cx);
                        changed = true;
                    } else if disk.content == open.text.state.read(cx).value().as_ref() {
                        // Écrit ailleurs avec le même texte : plus rien à enregistrer.
                        self.show_text(disk, window, cx);
                        changed = true;
                    } else {
                        let known = matches!(&open.disk, Some(Disk::Changed(t)) if *t == disk);
                        if !known {
                            open.disk = Some(Disk::Changed(disk));
                            changed = true;
                        }
                    }
                }
                (_, text) if open.dirty => {
                    if !matches!(open.disk, Some(Disk::Gone)) {
                        open.disk = Some(Disk::Gone);
                        changed = true;
                    }
                    drop(text);
                }
                (found, text) => {
                    self.failed = match (found, text) {
                        (Some(_), Err(e)) => Some(e.into()),
                        _ => Some(t("native.skills.gone")),
                    };
                    self.open = None;
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Remplace le texte de l'éditeur par celui du disque : plus rien de modifié.
    fn show_text(&mut self, text: SkillText, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let path = file_of(&open.entry);
        // Un rechargement garde la position de lecture ; l'éditeur, lui, la remet au début.
        let scroll = open.text.state.read(cx).scroll_offset();
        open.text.set_text(&path, text.content.clone(), window, cx);
        open.text
            .state
            .update(cx, |state, cx| state.set_scroll_offset(scroll, cx));
        open.clean = open.text.state.read(cx).value();
        open.base = text;
        open.disk = None;
        let preview = open.preview.clone();
        preview.update(cx, |preview, cx| {
            preview.set_text(preview_text(&open.base.content), cx);
        });
        self.set_dirty(false, cx);
    }

    fn set_dirty(&mut self, dirty: bool, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            self.declare(None, cx);
            return;
        };
        let changed = std::mem::replace(&mut open.dirty, dirty) != dirty;
        let file = dirty.then(|| file_of(&open.entry));
        self.declare(file, cx);
        if changed {
            cx.notify();
        }
    }

    /// Dit à la fermeture protégée et à l'onglet ce qui n'est pas enregistré.
    fn declare(&mut self, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let title = match file {
            Some(_) => t("native.skills.titleDirty"),
            None => t("native.skills.title"),
        };
        self.workspace.update(cx, |workspace, cx| {
            if workspace.draft() != file.as_deref() {
                workspace.set_draft(file);
                cx.emit(RenamePage {
                    key: KEY.into(),
                    title,
                });
            }
        });
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let value = open.text.state.read(cx).value();
        let dirty = value != open.clean;
        let text = preview_text(&value);
        open.preview
            .clone()
            .update(cx, |preview, cx| preview.set_text(text, cx));
        self.set_dirty(dirty, cx);
    }

    /// Affiche un skill ; un texte modifié demande d'abord confirmation.
    pub(crate) fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.entry.id == id) {
            // Une lecture d'un autre skill en cours est abandonnée.
            if self.loading.take().is_some() {
                self.ticket += 1;
                cx.notify();
            }
            return;
        }
        if !self.is_dirty() {
            self.load(id, window, cx);
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let question = Question::new(
            t("editor.unsaved.title"),
            t("native.skills.discard.switch"),
            t("editor.unsaved.ok"),
        );
        let this = cx.weak_entity();
        question.ask(window, cx, move |window, cx| {
            let (this, id) = (this.clone(), id.clone());
            // Une fois la boîte fermée : elle rend le focus à la page.
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.close_skill(cx);
                    this.load(id, window, cx);
                });
            });
        });
    }

    /// Retire le skill affiché, texte modifié compris : à n'appeler qu'une fois confirmé.
    pub(crate) fn close_skill(&mut self, cx: &mut Context<Self>) {
        self.set_dirty(false, cx);
        self.open = None;
        cx.notify();
    }

    fn load(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.ticket += 1;
        let ticket = self.ticket;
        self.loading = Some(id.clone());
        self.failed = None;
        cx.notify();
        let asked = id.clone();
        let reading = executor::spawn(async move { skills::read(&core, &root, asked).await });
        cx.spawn_in(window, async move |this, cx| {
            let read = match reading.await {
                Ok(read) => read.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                this.loading = None;
                let entry = match &this.entries {
                    Some(Ok(entries)) => entries.iter().find(|e| e.id == id).cloned(),
                    _ => None,
                };
                match (entry, read) {
                    // Modifié entre-temps (la frappe continue pendant la lecture) : rien ne bouge.
                    _ if this.is_dirty() => {}
                    (Some(entry), Ok(text)) => this.show(entry, text, window, cx),
                    (_, Err(e)) => {
                        this.open = None;
                        this.failed = Some(e.into());
                    }
                    (None, Ok(_)) => {
                        this.open = None;
                        this.failed = Some(t("native.skills.gone"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show(
        &mut self,
        entry: SkillEntry,
        text: SkillText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = file_of(&entry);
        let side = self
            .editor
            .update(cx, |editor, cx| editor.side_text(&path, window, cx));
        let root = self.workspace.read(cx).root().map(PathBuf::from);
        let workspace = self.workspace.clone();
        let images = cx.new(|cx| Images::of(&workspace, cx));
        let preview = cx.new(|_| Preview::new(Place::of(&path, root.as_deref()), images));
        let events = [
            cx.subscribe(&side.state, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.edited(cx);
                }
            }),
            cx.subscribe_in(
                &preview,
                window,
                |this, _, Followed(link): &Followed, window, cx| {
                    markdown::open(link, &this.workspace.clone(), window, cx);
                },
            ),
        ];
        self.mode = Mode::Preview;
        self.open = Some(Open {
            entry,
            text: side,
            base: text.clone(),
            clean: SharedString::default(),
            dirty: false,
            disk: None,
            preview,
            // L'en-tête, montré à part, n'est pas dans l'aperçu.
            link: Link::new(Mode::Preview).starting_at_top(),
            shipped: None,
            _events: events,
        });
        self.show_text(text, window, cx);
    }

    pub(crate) fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        match &self.open {
            Some(open) if mode != Mode::Preview => {
                open.text.state.focus_handle(cx).focus(window, cx);
            }
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Enregistre le texte affiché ; un en-tête incomplet est d'abord signalé.
    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if !open.dirty || !open.entry.editable || self.saving {
            return;
        }
        if let Some(disk) = &open.disk {
            let why = match disk {
                Disk::Changed(_) => t("native.skills.resolveFirst"),
                Disk::Gone => t("native.skills.disk.gone"),
            };
            window.push_notification(Notification::warning(why), cx);
            return;
        }
        if header(&open.text.state.read(cx).value()).is_valid() {
            self.write(window, cx);
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let key = match open.entry.origin {
            SkillOrigin::Ideuh => "native.skills.invalidHeader.shipped",
            _ => "native.skills.invalidHeader.message",
        };
        let question = Question::new(
            t("native.skills.invalidHeader.title"),
            t(key),
            t("native.skills.invalidHeader.ok"),
        );
        let (this, id) = (cx.weak_entity(), open.entry.id.clone());
        question.harmless().ask(window, cx, move |window, cx| {
            let (this, id) = (this.clone(), id.clone());
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.open.as_ref().is_some_and(|open| open.entry.id == id) {
                        this.write(window, cx);
                    }
                });
            });
        });
    }

    fn write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((core, root)), Some(open)) = (self.project(cx), &self.open) else {
            return;
        };
        if open.disk.is_some() || self.saving {
            return;
        }
        let (id, expected) = (open.entry.id.clone(), open.base.hash.clone());
        let value = open.text.state.read(cx).value();
        let content = value.to_string();
        self.saving = true;
        self.ticket += 1;
        cx.notify();
        let asked = id.clone();
        let writing =
            executor::spawn(
                async move { skills::write(&core, &root, asked, content, expected).await },
            );
        cx.spawn_in(window, async move |this, cx| {
            let written = match writing.await {
                Ok(written) => written.map_err(|e| (e.is_stale(), e.to_string())),
                Err(e) => Err((false, e.to_string())),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match written {
                    Ok(text) => {
                        let open = this.open.as_mut().filter(|open| open.entry.id == id);
                        if let Some(open) = open {
                            // La frappe a pu continuer pendant l'écriture.
                            open.base = text;
                            open.clean = value;
                            let dirty = open.text.state.read(cx).value() != open.clean;
                            this.set_dirty(dirty, cx);
                        }
                    }
                    // Changé ou disparu : la relecture le montre, avec le choix.
                    Err((stale, message)) => {
                        let message = match stale {
                            true => t("native.skills.stale"),
                            false => t_with("native.skills.saveFailed", &[("error", &message)]),
                        };
                        window.push_notification(Notification::error(message), cx);
                    }
                }
                this.again = false;
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Conflit : prend la version du disque, et abandonne le texte d'ici.
    pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        match open.disk.take() {
            Some(Disk::Changed(disk)) => self.show_text(disk, window, cx),
            Some(Disk::Gone) => self.close_skill(cx),
            None => {}
        }
        self.refresh(cx);
        cx.notify();
    }

    /// Conflit : garde le texte d'ici, qui remplacera la version du disque à l'enregistrement.
    pub(crate) fn keep(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        match open.disk.take() {
            Some(Disk::Changed(disk)) => {
                open.clean = disk.content.clone().into();
                open.base = disk;
                let dirty = open.text.state.read(cx).value() != open.clean;
                self.set_dirty(dirty, cx);
            }
            // Rien à remplacer : le bandeau reste.
            other => open.disk = other,
        }
        cx.notify();
    }

    /// Nouvelle version livrée : garde le texte de l'utilisateur, et retire le repère jusqu'à la
    /// suivante.
    pub(crate) fn keep_shipped_base(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((core, root)), Some(open)) = (self.project(cx), &self.open) else {
            return;
        };
        if self.saving {
            return;
        }
        let id = open.entry.id.clone();
        self.saving = true;
        self.ticket += 1;
        cx.notify();
        let asked = id.clone();
        let keeping = executor::spawn(async move { skills::keep_mine(&core, &root, asked).await });
        cx.spawn_in(window, async move |this, cx| {
            let kept = match keeping.await {
                Ok(kept) => kept.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match kept {
                    Ok(()) => {
                        if let Some(open) = this.open.as_mut().filter(|o| o.entry.id == id) {
                            open.shipped = None;
                        }
                    }
                    Err(e) => window.push_notification(Notification::error(e), cx),
                }
                this.again = false;
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Skill d'IDEuh : revient à la version livrée, après confirmation.
    pub(crate) fn ask_revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if window.has_active_dialog(cx) {
            return;
        }
        let question = Question::new(
            t("native.skills.revert.title"),
            t("native.skills.revert.message"),
            t("native.skills.revert.ok"),
        );
        let (this, id) = (cx.weak_entity(), open.entry.id.clone());
        question.ask(window, cx, move |window, cx| {
            let (this, id) = (this.clone(), id.clone());
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.revert(id, window, cx));
            });
        });
    }

    fn revert(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        if self.saving {
            return;
        }
        self.saving = true;
        self.ticket += 1;
        cx.notify();
        let asked = id.clone();
        let reverting = executor::spawn(async move { skills::revert(&core, &root, asked).await });
        cx.spawn_in(window, async move |this, cx| {
            let reverted = match reverting.await {
                Ok(reverted) => reverted.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match reverted {
                    Ok(text) => {
                        if let Some(open) = this.open.as_mut().filter(|o| o.entry.id == id) {
                            open.shipped = None;
                            this.show_text(text, window, cx);
                        }
                    }
                    Err(e) => window.push_notification(Notification::error(e), cx),
                }
                this.again = false;
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Montre ou masque la version livrée à côté de celle de l'utilisateur.
    pub(crate) fn toggle_shipped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        if open.shipped.take().is_none() {
            // Embarquée dans le programme : rien à lire sur le disque.
            match skills::shipped_text(&open.entry.id) {
                Ok(text) => {
                    let path = file_of(&open.entry);
                    let side = self
                        .editor
                        .update(cx, |editor, cx| editor.side_text(&path, window, cx));
                    side.set_text(&path, text.content, window, cx);
                    open.shipped = Some(side);
                }
                Err(e) => window.push_notification(Notification::error(e.to_string()), cx),
            }
        }
        cx.notify();
    }

    /// Les skills que la recherche retient, dans l'ordre de la liste.
    pub(crate) fn shown(&self, cx: &App) -> Vec<&SkillEntry> {
        let Some(Ok(entries)) = &self.entries else {
            return Vec::new();
        };
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut shown: Vec<_> = entries
            .iter()
            .filter(|entry| matches(entry, &query))
            .collect();
        shown.sort_by_key(|entry| group(&entry.origin));
        shown
    }
}

/// Groupes de la liste, dans l'ordre.
pub(crate) const GROUPS: [&str; 4] = ["ideuh", "user", "project", "plugins"];

pub(crate) fn group(origin: &SkillOrigin) -> usize {
    match origin {
        SkillOrigin::Ideuh => 0,
        SkillOrigin::User => 1,
        SkillOrigin::Project => 2,
        SkillOrigin::Plugin { .. } => 3,
    }
}

fn matches(entry: &SkillEntry, query: &str) -> bool {
    let plugin = match &entry.origin {
        SkillOrigin::Plugin { name } => name.as_str(),
        _ => "",
    };
    [&entry.name, &entry.description, plugin]
        .iter()
        .any(|text| text.to_lowercase().contains(query))
}

/// Fichier du skill ; un skill livré non modifié n'en a pas, son nom en tient lieu.
fn file_of(entry: &SkillEntry) -> PathBuf {
    match &entry.path {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(&entry.name).join("SKILL.md"),
    }
}

/// Texte donné à l'aperçu : l'en-tête, montré à part, y devient des lignes vides (les numéros de
/// ligne restent ceux du fichier).
fn preview_text(text: &str) -> Rope {
    let body = header(text).body;
    let skipped = text[..text.len() - body.len()].matches('\n').count();
    Rope::from(format!("{}{body}", "\n".repeat(skipped)).as_str())
}
