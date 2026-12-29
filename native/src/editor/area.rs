//! Fichiers ouverts d'un projet : un onglet et un `EditorState` par fichier, et le lien avec le
//! disque. L'état des tampons est tenu par `ideuh_core::documents` ; les lectures et écritures se
//! font hors du fil principal.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle,
    SharedString, Subscription, Task, WeakEntity, Window, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{
    EditorState, GutterDecorationCollection, InputEditsEvent, InputEvent, Rope,
};
use gpui_component::notification::Notification;
use ideuh_core::core::{Confirm, Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::documents::{DiskChange, Documents, Status as DocStatus};
use ideuh_core::error::{Error, Result};
use ideuh_core::fs;
use ideuh_core::local_store::EditorTabs;
use ideuh_core::lsp_client::{self, Encoding};
use ideuh_core::platform::Slash;
use ideuh_core::settings::Settings;

use super::gutter::{Annotation, Edit, FileMarks, GutterArea, Layer, LineMark, Provider};
use super::lsp::Problems;
use super::markdown::{Leader, Pane};
use super::panel::{self, GoToLine};
use super::providers::{self, SharedPath};
use super::tabs::{Side, Tabs, renamed};
use super::{languages, large, lines, syntax, text};
use crate::app::{self, Workspace};
use crate::ui::git::changes::ChangesView;
use crate::ui::i18n::{t, t_with};
use crate::ui::lsp::LspProject;
use crate::ui::markdown::{self, ModeState};
use crate::ui::media::{self, MediaKind, MediaView};

/// Lignes gardées visibles autour du curseur.
const SURROUNDING_LINES: usize = 3;

/// Un fichier introuvable est relu après ce délai : certains outils le suppriment puis le recréent.
const MISSING_DELAY: Duration = Duration::from_millis(200);

/// Un fichier a été demandé à l'éditeur : ce qui l'affiche le montre, même s'il était déjà ouvert.
pub struct Requested;

/// Vie des fichiers ouverts, pour les fonctions qui s'y ajoutent (serveurs de langage, blame,
/// marges Git, débogage).
#[derive(Debug, Clone, PartialEq)]
pub enum EditorEvent {
    /// Le texte est dans l'éditeur : [`EditorView::state`] le donne.
    Loaded {
        path: PathBuf,
    },
    /// Le texte a changé (frappe, annulation, rechargement).
    Edited {
        path: PathBuf,
    },
    Saved {
        path: PathBuf,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Closed {
        path: PathBuf,
    },
    /// Clic gauche dans la marge ; `line` est à partir de 1.
    GutterClicked {
        path: PathBuf,
        line: u32,
        area: GutterArea,
    },
    /// La frappe a déplacé des marques : [`EditorView::marks`] donne leurs lignes.
    MarksMoved {
        path: PathBuf,
        layer: Layer,
    },
}

impl EventEmitter<Requested> for EditorView {}
impl EventEmitter<EditorEvent> for EditorView {}

/// Endroit d'un fichier : ligne et colonne à partir de 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub start: (u32, u32),
    /// Fin de la sélection ; `None` : le curseur seul.
    pub end: Option<(u32, u32)>,
    /// Unité des colonnes : UTF-16 pour la recherche et l'index, octets pour les serveurs de
    /// langage.
    pub unit: Encoding,
}

impl Target {
    /// Plage donnée par un serveur de langage : sélectionnée, ou le curseur seul si elle est vide.
    pub fn from_lsp(range: lsp_client::Range) -> Self {
        let at = |p: lsp_client::Position| (p.line + 1, p.column.saturating_add(1));
        Self {
            start: at(range.start),
            end: (range.end != range.start).then(|| at(range.end)),
            unit: Encoding::Utf8,
        }
    }
}

impl From<(u32, u32)> for Target {
    fn from(start: (u32, u32)) -> Self {
        Self {
            start,
            end: None,
            unit: Encoding::Utf16,
        }
    }
}

/// Ce que lance le bouton d'une [`Notice`].
pub type NoticeAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Bandeau posé au-dessus d'un fichier par une autre fonction, avec son bouton.
#[derive(Clone)]
pub struct Notice {
    pub text: SharedString,
    pub button: SharedString,
    pub action: NoticeAction,
}

/// Texte en lecture seule affiché hors des onglets, à dessiner par [`EditorView::surface`].
pub struct SideText {
    pub state: Entity<EditorState>,
    marks: Rc<RefCell<FileMarks>>,
}

impl SideText {
    /// Remplace le texte affiché, sans analyse s'il est gros. `path` donne le langage.
    pub fn set_text(&self, path: &Path, text: String, window: &mut Window, cx: &mut App) {
        let language = languages::of(path);
        self.state.update(cx, |state, cx| {
            // Le mode précédent n'est pas retenu : le langage est reposé à chaque texte.
            state.set_highlighter(language, cx);
            large::adapt(state, &text, false, language, window, cx);
            state.set_value(text, window, cx);
        });
    }

    /// Remplace les marques d'une couche.
    pub fn set_marks(&self, layer: Layer, marks: Vec<LineMark>, cx: &mut App) {
        self.marks.borrow_mut().set(layer, marks);
        self.state.update(cx, |_, cx| cx.notify());
    }

    #[cfg(test)]
    pub fn marks(&self, layer: Layer) -> Vec<LineMark> {
        self.marks.borrow().get(layer)
    }
}

/// Un fichier ouvert dans un onglet.
pub(super) struct File {
    pub state: Entity<EditorState>,
    pub language: &'static str,
    /// Trop gros pour l'analyse syntaxique et les plis (`large.rs`).
    pub large: bool,
    /// Modifications non enregistrées.
    pub dirty: bool,
    /// Le fichier a été supprimé ou renommé sur le disque : l'onglet est gardé à cause de ses
    /// modifications, et « Enregistrer » le recrée.
    pub gone: bool,
    /// Change à chaque lecture ou écriture : le résultat d'une lecture dépassée est ignoré.
    ticket: u64,
    writing: bool,
    /// Enregistrement demandé pendant une écriture.
    write_again: bool,
    /// Où aller une fois le fichier lu.
    target: Option<Target>,
    /// Sélection à montrer une fois l'éditeur dessiné : avant, il ne sait pas défiler.
    pub reveal: Option<Range<usize>>,
    /// Marques données à l'éditeur, aussi dans [`EditorView::marks`].
    marks: Rc<RefCell<FileMarks>>,
    strips: GutterDecorationCollection,
    /// Ouvert par un geste, et non par la session : l'analyse de son langage peut démarrer.
    pub asked: bool,
    /// Chemin de l'onglet, pour les fournisseurs de l'éditeur.
    path: SharedPath,
    pub problems: Problems,
    /// Vue d'un fichier qui ne se montre pas en texte, ou pas seulement (SVG, PDF).
    pub media: Option<MediaView>,
    /// Le texte est montré, bien qu'une vue existe.
    pub source: bool,
    /// Aperçu d'un fichier Markdown.
    pub markdown: Option<Pane>,
    _events: [Subscription; 3],
}

/// Réglages de l'éditeur, dans les mêmes bornes que le panneau des réglages.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Options {
    pub font_size: f32,
    pub line_height: f32,
    tab_size: usize,
    word_wrap: bool,
}

impl Options {
    pub fn tab_size(&self) -> usize {
        self.tab_size
    }

    fn new(settings: &Settings) -> Self {
        let editor = &settings.editor;
        let font_size = (editor.font_size as f32).clamp(8., 32.);
        Self {
            font_size,
            line_height: (editor.line_height as f32).clamp(font_size, 60.),
            tab_size: (editor.tab_size as usize).clamp(1, 8),
            word_wrap: editor.word_wrap,
        }
    }
}

pub struct EditorView {
    pub(super) workspace: Entity<Workspace>,
    pub(super) core: Core,
    pub(super) lsp: Entity<LspProject>,
    /// Reçoit le focus quand aucun texte n'est affiché.
    pub(super) focus: FocusHandle,
    pub(super) tabs: Tabs<File>,
    pub(super) docs: Documents<Rope>,
    /// Marques par chemin, onglet ouvert ou non.
    marks: HashMap<String, Rc<RefCell<FileMarks>>>,
    /// Bandeaux par chemin.
    notices: HashMap<String, Notice>,
    pub(super) options: Options,
    pub(super) bar_scroll: ScrollHandle,
    pub(super) going: Option<GoToLine>,
    /// Onglets modifiés à fermer : une confirmation à la fois.
    to_close: VecDeque<u64>,
    /// Onglet dont la confirmation est affichée.
    pub(super) asking: Option<u64>,
    // Session, voir `session.rs`.
    pub(super) restoring: Option<Task<()>>,
    pub(super) restored: bool,
    pub(super) saved: EditorTabs,
    pub(super) saving: Option<Task<()>>,
    /// Panneau des modifications, qui sait lesquelles ont un diff à montrer.
    changes: Option<WeakEntity<ChangesView>>,
    _subscriptions: [Subscription; 6],
}

impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match (self.active_media(), self.drawn_state(cx)) {
            (Some(media), _) => media.focus_handle(cx),
            (None, Some(state)) => state.focus_handle(cx),
            (None, None) => self.focus.clone(),
        }
    }
}

impl EditorView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        languages::init(cx);
        let core = workspace.read(cx).core().clone();
        let lsp = cx.new(|cx| LspProject::new(workspace.clone(), cx));
        let this = cx.entity();
        let subscriptions = [
            cx.observe_global_in::<ModeState>(window, |this, window, cx| {
                this.markdown_mode_changed(window, cx);
            }),
            cx.subscribe_in(&lsp, window, |this, _, update, window, cx| {
                this.lsp_updated(update, window, cx);
            }),
            // Ses propres événements, comme les autres fonctions qui suivent les fichiers.
            cx.subscribe(&this, |this, _, event: &EditorEvent, cx| {
                this.tell_lsp(event, cx);
            }),
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.restore(window, cx)
            }),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &CoreEvent, window, cx| {
                    if let CoreEvent::Project {
                        event: ProjectEvent::FsChanged(change),
                        ..
                    } = event
                    {
                        this.disk_changed(&change.paths, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &app::state(cx),
                window,
                |this, _, event: &CoreEvent, window, cx| {
                    if let CoreEvent::SettingsChanged(settings) = event {
                        this.set_options(Options::new(settings), window, cx);
                    }
                },
            ),
        ];
        markdown::load_mode(&core, cx);
        let options = Options::new(&core.settings.get());
        let mut this = Self {
            workspace,
            core,
            lsp,
            focus: cx.focus_handle(),
            tabs: Tabs::default(),
            docs: Documents::default(),
            marks: HashMap::new(),
            notices: HashMap::new(),
            options,
            bar_scroll: ScrollHandle::new(),
            going: None,
            to_close: VecDeque::new(),
            asking: None,
            restoring: None,
            restored: false,
            saved: EditorTabs::default(),
            saving: None,
            changes: None,
            _subscriptions: subscriptions,
        };
        this.restore(window, cx);
        this
    }

    // -----------------------------------------------------------------------
    // État
    // -----------------------------------------------------------------------

    /// Fichier affiché.
    pub fn path(&self) -> Option<&Path> {
        self.tabs.active().map(|tab| tab.path.as_path())
    }

    /// Le fichier affiché a des modifications non enregistrées.
    pub fn is_modified(&self) -> bool {
        self.tabs.active().is_some_and(|tab| tab.data.dirty)
    }

    /// Fichiers ouverts, dans l'ordre des onglets.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.tabs.iter().map(|tab| tab.path.as_path())
    }

    /// `path` est ouvert et a des modifications non enregistrées.
    pub fn is_dirty(&self, path: &Path) -> bool {
        self.tabs.find(path).is_some_and(|tab| tab.data.dirty)
    }

    /// Nombre de fichiers non enregistrés parmi `path` et ce qu'il contient.
    pub fn unsaved_under(&self, path: &Path) -> usize {
        let tabs = self.tabs.iter();
        tabs.filter(|tab| tab.data.dirty && tab.path.starts_with(path))
            .count()
    }

    /// Le fichier a changé sur le disque alors qu'il est modifié ici : à l'utilisateur de trancher.
    pub fn has_conflict(&self, path: &Path) -> bool {
        self.docs.has_conflict(&path.slash())
    }

    /// Éditeur d'un fichier ouvert, une fois son texte lu.
    pub fn state(&self, path: &Path) -> Option<&Entity<EditorState>> {
        self.docs.text(&path.slash())?;
        self.tabs.find(path).map(|tab| &tab.data.state)
    }

    /// Éditeur du fichier affiché, une fois son texte lu.
    pub fn active_state(&self) -> Option<&Entity<EditorState>> {
        self.state(self.path()?)
    }

    pub fn set_changes(&mut self, changes: WeakEntity<ChangesView>) {
        self.changes = Some(changes);
    }

    /// Le fichier a des modifications à montrer par [`Self::show_diff`].
    pub fn has_diff(&self, path: &Path, cx: &App) -> bool {
        let changes = self.changes.as_ref().and_then(WeakEntity::upgrade);
        changes.is_some_and(|changes| {
            let git = changes.read(cx).git().read(cx);
            git.change(&path.slash()).is_some()
        })
    }

    /// Ouvre le diff du fichier avec HEAD, s'il est modifié.
    pub fn show_diff(&self, path: &Path, cx: &mut App) {
        if let Some(changes) = &self.changes {
            let _ = changes.update(cx, |changes, cx| changes.show_diff(&path.slash(), cx));
        }
    }

    // -----------------------------------------------------------------------
    // Images et autres médias
    // -----------------------------------------------------------------------

    /// Vue affichée à la place du texte, si le fichier de l'onglet actif en a une.
    pub fn active_media(&self) -> Option<&MediaView> {
        let tab = self.tabs.active()?;
        let media = tab.data.media.as_ref()?;
        let shown = match self.docs.status(&tab.path.slash()) {
            Some(DocStatus::Ready) => !tab.data.source,
            Some(DocStatus::Error { .. }) => false,
            // Relecture : la vue reste en place.
            _ => true,
        };
        shown.then_some(media)
    }

    /// Le fichier affiché se montre au choix en texte ou en image : le texte est-il montré ?
    pub(super) fn source_choice(&self) -> Option<bool> {
        let tab = self.tabs.active()?;
        let ready = self.docs.status(&tab.path.slash()) == Some(DocStatus::Ready);
        (ready && tab.data.media.is_some()).then_some(tab.data.source)
    }

    /// Montre le texte du fichier affiché, ou son aperçu.
    pub(super) fn show_source(
        &mut self,
        source: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.source_choice().is_none_or(|now| now == source) {
            return;
        }
        let id = self.tabs.active().map(|tab| tab.id);
        if let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) {
            tab.data.source = source;
            let id = tab.id;
            self.follow_media(id, cx);
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Crée, met à jour ou retire la vue d'un fichier, selon ce que la lecture en a dit.
    fn follow_media(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(id) else { return };
        let path = tab.path.clone();
        let wanted = match self.docs.status(&path.slash()) {
            Some(DocStatus::Ready) => media::is_also_text(&path),
            Some(DocStatus::Binary) => true,
            Some(DocStatus::TooLarge { .. }) => MediaKind::of(&path) != MediaKind::Unknown,
            _ => return,
        };
        // L'aperçu d'un fichier modifié montre ce qui sera enregistré.
        let text = (tab.data.dirty && wanted && !tab.data.source)
            .then(|| tab.data.state.read(cx).text().to_string());
        let media = match &tab.data.media {
            _ if !wanted => None,
            Some(media) => {
                // Le texte est montré : l'aperçu sera relu quand on y reviendra.
                if !tab.data.source {
                    media.reload(text, cx);
                }
                cx.notify();
                return;
            }
            None => Some(MediaView::new(&self.core, &path, text, cx)),
        };
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.data.media = media;
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Ouverture
    // -----------------------------------------------------------------------

    /// Affiche un fichier, dans son onglet s'il est déjà ouvert, et lui donne le focus.
    pub fn request_open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_at(path, None, window, cx);
    }

    /// Comme [`Self::request_open`], à un endroit du fichier.
    pub fn open_at(
        &mut self,
        path: PathBuf,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.tab_for(path, window, cx);
        if let Some(tab) = self.tabs.get_mut(id)
            && target.is_some()
        {
            tab.data.target = target;
            // Un endroit du texte est demandé : c'est lui qu'il faut montrer.
            tab.data.source = true;
        }
        self.asked(id, cx);
        self.going = None;
        self.activate(id, window, cx);
        self.go_to_target(id, cx);
        self.focus_active(window, cx);
        cx.emit(Requested);
    }

    /// Ouvre un fichier dans un onglet sans l'afficher ni prendre le focus, et le lit.
    pub fn load(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.state(&path).is_some() {
            return;
        }
        let id = self.tab_for(path, window, cx);
        self.refresh(id, window, cx);
        self.changed(cx);
    }

    /// L'utilisateur a demandé ce fichier : son serveur de langage peut démarrer.
    pub(super) fn asked(&mut self, id: u64, cx: &App) {
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.data.asked = true;
            self.lsp.read(cx).interacted(&tab.path);
        }
    }

    pub(super) fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(media) = self.active_media() {
            media.focus_handle(cx).focus(window, cx);
            return;
        }
        match self.drawn_state(cx).cloned() {
            Some(state) => state.update(cx, |state, cx| state.focus(window, cx)),
            None => self.focus.focus(window, cx),
        }
    }

    /// Onglet d'un fichier, créé au besoin, sans l'activer ni lire le fichier.
    pub(super) fn tab_for(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        if let Some(tab) = self.tabs.find(&path) {
            return tab.id;
        }
        let file = self.file(&path, window, cx);
        self.tabs.push(path, file)
    }

    /// Éditeur vide d'un fichier, prêt à recevoir son texte.
    fn file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> File {
        let language = languages::of(path);
        let options = self.options;
        let marks = self.marks.entry(path.slash()).or_default().clone();
        let mut strips = None;
        let shared = SharedPath::new(RefCell::new(path.to_path_buf()));
        let (lsp, view) = (self.lsp.downgrade(), cx.weak_entity());
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .soft_wrap(options.word_wrap)
                .cursor_surrounding_lines(Some(SURROUNDING_LINES));
            state.set_highlighter_factory(syntax::factory(), cx);
            state.create_line_decorations_collection(Rc::new(Provider(marks.clone())), cx);
            providers::install(&mut state, shared.clone(), lsp, view);
            strips = Some(state.create_gutter_decorations_collection(Vec::new(), cx));
            state
        });
        let events = [
            cx.subscribe_in(
                &state,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.edited(state, window, cx);
                    }
                },
            ),
            cx.subscribe(&state, |this, state, event: &InputEditsEvent, cx| {
                this.follow_edits(&state, event, cx);
            }),
            // La barre d'état suit le curseur, les annotations suivent le défilement.
            cx.observe(&state, |_, _, cx| cx.notify()),
        ];
        File {
            state,
            language,
            large: false,
            dirty: false,
            gone: false,
            ticket: 0,
            writing: false,
            write_again: false,
            target: None,
            reveal: None,
            marks,
            strips: strips.expect("créée avec l'éditeur"),
            asked: false,
            path: shared,
            problems: Problems::default(),
            media: None,
            source: false,
            markdown: None,
            _events: events,
        }
    }

    /// Prépare l'affichage d'un autre texte que celui d'un onglet (une version d'un fichier),
    /// coloré comme `path`.
    pub fn side_text(&self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> SideText {
        let language = languages::of(path);
        let marks = Rc::<RefCell<FileMarks>>::default();
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .soft_wrap(self.options.word_wrap)
                .cursor_surrounding_lines(Some(SURROUNDING_LINES));
            state.set_highlighter_factory(syntax::factory(), cx);
            state.create_line_decorations_collection(Rc::new(Provider(marks.clone())), cx);
            state
        });
        SideText { state, marks }
    }

    /// Montre une ligne (à partir de 1) d'un texte dessiné, près du haut. Le curseur est posé juste
    /// au-dessus : le fond de sa ligne cacherait celui d'une marque.
    pub fn show_line(&self, state: &Entity<EditorState>, line: u32, cx: &mut App) {
        let Options {
            line_height,
            word_wrap,
            ..
        } = self.options;
        state.update(cx, |state, cx| {
            let offset = text::offset(state.text(), line.saturating_sub(1), 1, Encoding::Utf8);
            state.set_selected_range(offset..offset, cx);
            // Avec le retour à la ligne, la hauteur du texte au-dessus n'est pas connue : montrer le
            // curseur suffit.
            if !word_wrap {
                let above = (line as usize).saturating_sub(1 + SURROUNDING_LINES);
                let mut scroll = state.scroll_offset();
                scroll.y = -px(line_height * above as f32);
                state.set_scroll_offset(scroll, cx);
            }
        });
    }

    /// Montre un onglet, et relit son fichier s'il a changé sur le disque.
    pub(super) fn activate(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.activate(id);
        if let Some(index) = self.tabs.index(id) {
            self.bar_scroll.scroll_to_item(index);
        }
        self.refresh(id, window, cx);
        self.changed(cx);
    }

    /// Place la sélection là où l'ouverture l'a demandé, si le texte est lu.
    fn go_to_target(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if self.docs.text(&tab.path.slash()).is_none() {
            return;
        }
        let Some(target) = tab.data.target.take() else {
            return;
        };
        let file = &mut tab.data;
        if let Some(pane) = &mut file.markdown {
            pane.restart(Leader::Source);
        }
        file.reveal = Some(file.state.update(cx, |state, cx| {
            let at = |(line, column)| text::offset(state.text(), line, column, target.unit);
            let start = at(target.start);
            let range = start..target.end.map_or(start, at).max(start);
            state.set_selected_range(range, cx);
            state.selected_range()
        }));
    }

    /// Va à une ligne et une colonne, à partir de 1, du fichier affiché.
    pub fn go_to(&mut self, line: u32, column: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.path().map(Path::to_path_buf) {
            self.open_at(path, Some((line, column).into()), window, cx);
        }
    }

    // -----------------------------------------------------------------------
    // Disque
    // -----------------------------------------------------------------------

    /// Lit le fichier d'un onglet, ou le relit s'il est déjà ouvert.
    pub(super) fn refresh(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(id) else { return };
        let key = tab.path.slash();
        match self.docs.status(&key) {
            Some(DocStatus::Loading) => {}
            Some(DocStatus::Ready) => self.reread(id, false, window, cx),
            _ => {
                self.docs.opening(&key);
                self.read(id, false, window, cx, |this, id, content, window, cx| {
                    this.loaded(id, content, window, cx)
                });
            }
        }
    }

    /// Lit le fichier hors du fil principal ; `done` n'est appelé que si rien n'a rendu la lecture
    /// caduque entre-temps (autre lecture, enregistrement, fermeture). `insist` : un fichier
    /// introuvable est cherché une seconde fois.
    fn read(
        &mut self,
        id: u64,
        insist: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, u64, Result<fs::FileContent>, &mut Window, &mut Context<Self>)
        + 'static,
    ) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        tab.data.ticket += 1;
        let ticket = tab.data.ticket;
        let (core, key) = (self.core.clone(), tab.path.slash());
        let read = move || {
            let (core, key) = (core.clone(), key.clone());
            let reading = executor::spawn(async move { fs::read_file(&core, &key).await });
            async move {
                let content = reading.await;
                content.unwrap_or_else(|e| Err(Error::msg(e.to_string())))
            }
        };
        let reading = read();
        cx.spawn_in(window, async move |this, cx| {
            let mut content = reading.await;
            if insist && is_missing(&content) {
                cx.background_executor().timer(MISSING_DELAY).await;
                content = read().await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let tab = this.tabs.get(id);
                if tab.is_some_and(|tab| tab.data.ticket == ticket) {
                    done(this, id, content, window, cx);
                }
            });
        })
        .detach();
    }

    fn loaded(
        &mut self,
        id: u64,
        content: Result<fs::FileContent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(id) else { return };
        let (path, key) = (tab.path.clone(), tab.path.slash());
        let state = tab.data.state.clone();
        cx.notify();
        // Le focus attendait le fichier.
        let shown = self.tabs.active().is_some_and(|tab| tab.id == id);
        let waiting = shown && self.focus.is_focused(window);
        let content = self.docs.opened(&key, content).map(|text| text.to_string());
        self.follow_media(id, cx);
        let Some(content) = content else {
            if waiting {
                self.focus_active(window, cx);
            }
            return;
        };
        let tab_size = text::indentation(&content, self.options.tab_size);
        self.adapt(id, &content, window, cx);
        state.update(cx, |state, cx| {
            state.set_tab_size(tab_size, cx);
            state.set_value(content, window, cx);
        });
        self.show_strips(&key, cx);
        if let Some(pane) = self.tabs.get_mut(id).and_then(|t| t.data.markdown.as_mut()) {
            pane.stale = true;
        }
        self.go_to_target(id, cx);
        if waiting {
            self.focus_active(window, cx);
        }
        cx.emit(EditorEvent::Loaded { path });
    }

    /// Relit un fichier ouvert : rechargé s'il n'est pas modifié ici, ou si `discard` abandonne
    /// les modifications ; sinon le conflit est signalé. S'il n'existe plus, voir
    /// [`Self::removed`].
    fn reread(&mut self, id: u64, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Une écriture en cours se termine par une relecture.
        if self.tabs.get(id).is_none_or(|tab| tab.data.writing) {
            return;
        }
        self.read(
            id,
            true,
            window,
            cx,
            move |this, id, content, window, cx| {
                let Some(tab) = this.tabs.get(id) else { return };
                let key = tab.path.slash();
                let missing = is_missing(&content);
                let change = match &content {
                    Ok(content) if discard => {
                        // Un binaire ou un fichier trop gros laisse le tampon tel quel : le dire.
                        if let Some(reason) = panel::unreadable(content) {
                            let failed =
                                t_with("native.editor.reloadFailed", &[("reason", &reason)]);
                            window.push_notification(Notification::error(failed), cx);
                        }
                        this.docs.discard(&key, content)
                    }
                    Ok(content) => this.docs.disk_changed(&key, content),
                    Err(e) => {
                        if discard {
                            window.push_notification(Notification::error(e.to_string()), cx);
                        }
                        // Illisible pour une autre raison : le tampon reste tel quel.
                        if missing {
                            this.lost(id, window, cx);
                        }
                        return;
                    }
                };
                // Une lecture réussie : le fichier est de nouveau là.
                if let Some(tab) = this.tabs.get_mut(id) {
                    tab.data.gone = false;
                }
                if let DiskChange::Reloaded(new) = change {
                    let state = this.tabs.get(id).map(|tab| tab.data.state.clone());
                    if let Some(state) = state {
                        let new = new.to_string();
                        this.adapt(id, &new, window, cx);
                        replace(&state, &new, window, cx);
                    }
                }
                this.update_dirty(id, cx);
            },
        );
    }

    /// Remplace le texte d'un fichier ouvert et lu, comme une saisie : annulable, à enregistrer.
    /// `false` s'il n'est pas dans l'éditeur.
    pub fn replace_text(
        &mut self,
        path: &Path,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.state(path).cloned() else {
            return false;
        };
        replace(&state, text, window, cx);
        // Sans attendre l'événement : un renommage peut suivre aussitôt.
        self.edited(&state, window, cx);
        true
    }

    /// Des fichiers ont changé sur le disque : ceux qui sont ouverts sont relus.
    pub fn disk_changed(&mut self, paths: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = Vec::new();
        for tab in self.tabs.iter() {
            let touched = paths.iter().any(|path| tab.path.starts_with(path));
            // Pas encore lu : il le sera quand on ira le voir.
            if touched && self.docs.status(&tab.path.slash()).is_some() {
                changed.push(tab.id);
            }
        }
        for id in changed {
            self.refresh(id, window, cx);
        }
    }

    /// Conflit : reprend la version du disque. Annulable.
    pub fn reload(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.find(path).map(|tab| tab.id) {
            self.reread(id, true, window, cx);
        }
    }

    /// Conflit : garde le texte de l'éditeur, qui reste à enregistrer.
    pub fn keep(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.docs.keep(&path.slash());
        if let Some(id) = self.tabs.find(path).map(|tab| tab.id) {
            self.update_dirty(id, cx);
        }
    }

    /// Enregistre le fichier affiché.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active().map(|tab| tab.id) {
            self.save_tab(id, window, cx);
        }
    }

    /// Enregistre un fichier ouvert, affiché ou non.
    pub fn save_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.find(path).map(|tab| tab.id) {
            self.save_tab(id, window, cx);
        }
    }

    fn save_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.data.writing {
            tab.data.write_again = true;
            return;
        }
        let (path, key) = (tab.path.clone(), tab.path.slash());
        let Some(save) = self.docs.to_save(&key) else {
            return;
        };
        tab.data.writing = true;
        // Une lecture commencée avant l'écriture rendrait l'ancien texte.
        tab.data.ticket += 1;
        let (core, target) = (self.core.clone(), key.clone());
        let content = save.content;
        let writing = executor::spawn(async move {
            let written = fs::write_file(&core, &target, &content).await;
            written.map(|()| content)
        });
        cx.spawn_in(window, async move |this, cx| {
            let written = match writing.await {
                Ok(written) => written.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                // Fermé entre-temps : rien à tenir à jour.
                let Some(tab) = this.tabs.get_mut(id) else {
                    return;
                };
                tab.data.writing = false;
                let again = std::mem::take(&mut tab.data.write_again);
                // Renommé pendant l'écriture : le nouveau fichier n'a pas reçu ce texte.
                let moved = (tab.path != path).then(|| tab.path.clone());
                let stay = moved.is_none();
                match (written, moved) {
                    (Err(message), _) => {
                        let message = format!("{} : {message}", path.display());
                        window.push_notification(Notification::error(message), cx);
                        // Rien d'autre à écrire : la relecture reprend ce que le disque a gardé.
                        if !again && stay {
                            return;
                        }
                    }
                    (Ok(_), None) => {
                        // Le fichier existe de nouveau, s'il avait été supprimé.
                        tab.data.gone = false;
                        this.docs.saved(&key, save.text, save.len);
                        this.update_dirty(id, cx);
                        cx.emit(EditorEvent::Saved { path });
                    }
                    (Ok(content), Some(new)) => {
                        executor::spawn_blocking(move || remove_orphan(&path, &new, &content));
                    }
                }
                if again || !stay {
                    this.save_tab(id, window, cx);
                } else {
                    // Un changement du disque a pu passer pendant l'écriture.
                    this.reread(id, false, window, cx);
                }
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Modifications
    // -----------------------------------------------------------------------

    fn id_of(&self, state: &Entity<EditorState>) -> Option<u64> {
        let mut tabs = self.tabs.iter();
        tabs.find(|tab| tab.data.state == *state).map(|tab| tab.id)
    }

    pub(super) fn edited(
        &mut self,
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.id_of(state) else { return };
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        tab.data.reveal = None;
        if let Some(pane) = &mut tab.data.markdown {
            pane.stale = true;
        }
        let path = tab.path.clone();
        if !tab.data.large && large::is_large_rope(state.read(cx).text()) {
            tab.data.large = true;
            let language = tab.data.language;
            state.update(cx, |state, cx| {
                large::stop_analysis(state, language, window, cx)
            });
        }
        let text = state.read(cx).text();
        self.docs.edited(&path.slash(), text.clone(), text.len());
        self.update_dirty(id, cx);
        cx.emit(EditorEvent::Edited { path });
    }

    /// Vrai si le fichier est ouvert en mode « gros fichier ».
    #[cfg(test)]
    pub fn is_large(&self, path: &Path) -> bool {
        self.tabs.find(path).is_some_and(|tab| tab.data.large)
    }

    /// Le fichier de l'onglet n'existe plus sur le disque (supprimé ou renommé), alors qu'il a des
    /// modifications : « Enregistrer » le recrée.
    pub fn is_gone(&self, path: &Path) -> bool {
        self.tabs.find(path).is_some_and(|tab| tab.data.gone)
    }

    /// Recalcule « modifié » pour un onglet, et tient à jour la liste que la fermeture du projet
    /// consulte.
    fn update_dirty(&mut self, id: u64, cx: &mut Context<Self>) {
        cx.notify();
        if let Some(tab) = self.tabs.get_mut(id) {
            let dirty = self.docs.is_dirty(&tab.path.slash());
            if tab.data.dirty != dirty {
                tab.data.dirty = dirty;
                self.declare_unsaved(cx);
            }
        }
        // Un SVG relu, enregistré ou modifié ailleurs que dans son texte : l'aperçu suit.
        if self
            .tabs
            .get(id)
            .is_some_and(|tab| tab.data.media.is_some())
        {
            self.follow_media(id, cx);
        }
    }

    fn declare_unsaved(&self, cx: &mut Context<Self>) {
        let dirty = self.tabs.iter().filter(|tab| tab.data.dirty);
        let unsaved = dirty.map(|tab| tab.path.clone()).collect();
        self.workspace
            .update(cx, |workspace, _| workspace.set_unsaved(unsaved));
    }

    /// Les marques suivent les lignes que la frappe déplace.
    fn follow_edits(
        &mut self,
        state: &Entity<EditorState>,
        event: &InputEditsEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.id_of(state).and_then(|id| self.tabs.get(id)) else {
            return;
        };
        let path = tab.path.clone();
        self.follow_lsp(&path, event, cx);
        let Some(marks) = self.tabs.find(&path).map(|tab| tab.data.marks.clone()) else {
            return;
        };
        let mut moved = Vec::new();
        for (edit, _) in event.edits() {
            let edit = Edit {
                start: edit.start_position,
                old_end: edit.old_end_position,
                new_end: edit.new_end_position,
            };
            for layer in marks.borrow_mut().edited(&edit) {
                if !moved.contains(&layer) {
                    moved.push(layer);
                }
            }
        }
        for layer in moved {
            let path = path.clone();
            cx.emit(EditorEvent::MarksMoved { path, layer });
        }
    }

    fn set_options(&mut self, options: Options, window: &mut Window, cx: &mut Context<Self>) {
        if self.options == options {
            return;
        }
        self.options = options;
        for tab in self.tabs.iter() {
            tab.data.state.update(cx, |state, cx| {
                state.set_soft_wrap(options.word_wrap, window, cx);
                let tab_size = text::indentation(&state.text().to_string(), options.tab_size);
                state.set_tab_size(tab_size, cx);
            });
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Marges
    // -----------------------------------------------------------------------

    /// Remplace les marques d'une couche pour un fichier, ouvert ou non. Elles suivent ensuite les
    /// lignes ([`EditorEvent::MarksMoved`]) et restent quand l'onglet se ferme.
    pub fn set_marks(
        &mut self,
        path: &Path,
        layer: Layer,
        marks: Vec<LineMark>,
        cx: &mut Context<Self>,
    ) {
        let key = path.slash();
        let entry = self.marks.entry(key.clone()).or_default();
        entry.borrow_mut().set(layer, marks);
        self.show_strips(&key, cx);
        self.forget_unused_marks();
        cx.notify();
    }

    /// Marques d'une couche, à leurs lignes actuelles.
    pub fn marks(&self, path: &Path, layer: Layer) -> Vec<LineMark> {
        let marks = self.marks.get(&path.slash());
        marks.map_or_else(Vec::new, |marks| marks.borrow().get(layer))
    }

    /// Colonne de texte à gauche des lignes (blame) ; vide, elle disparaît.
    pub fn set_annotations(
        &mut self,
        path: &Path,
        annotations: Vec<Annotation>,
        cx: &mut Context<Self>,
    ) {
        let entry = self.marks.entry(path.slash()).or_default();
        entry.borrow_mut().set_annotations(annotations);
        self.forget_unused_marks();
        cx.notify();
    }

    /// Pose ou retire le bandeau d'un fichier.
    pub fn set_notice(&mut self, path: &Path, notice: Option<Notice>, cx: &mut Context<Self>) {
        let key = path.slash();
        let had = match notice {
            Some(notice) => self.notices.insert(key, notice).is_some(),
            None => self.notices.remove(&key).is_some(),
        };
        if had || self.path() == Some(path) {
            cx.notify();
        }
    }

    pub(super) fn notice(&self) -> Option<&Notice> {
        self.notices.get(&self.path()?.slash())
    }

    pub(super) fn file_marks(&self, path: &Path) -> Option<Rc<RefCell<FileMarks>>> {
        self.marks.get(&path.slash()).cloned()
    }

    /// Les marques d'un fichier ouvert sont partagées avec son éditeur : seules les autres,
    /// vides, sont oubliées.
    fn forget_unused_marks(&mut self) {
        self.marks
            .retain(|_, marks| Rc::strong_count(marks) > 1 || !marks.borrow().is_empty());
    }

    fn show_strips(&self, key: &str, cx: &mut Context<Self>) {
        let mut tabs = self.tabs.iter();
        let Some(tab) = tabs.find(|tab| tab.path.slash() == key) else {
            return;
        };
        if self.docs.text(key).is_some() {
            let marks = tab.data.marks.borrow();
            let strips = marks.strips(tab.data.state.read(cx).text());
            tab.data.strips.set(strips, cx);
        }
    }

    /// Les marques d'un fichier renommé suivent son nom. Fait en recevant [`EditorEvent::Renamed`] :
    /// l'onglet d'un fichier disparu dont le nom est repris vient de se fermer, et ce que les autres
    /// fonctions effacent en l'apprenant est encore à lui.
    pub(super) fn move_marks(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        if let Some(marks) = self.marks.remove(&from.slash()) {
            self.marks.insert(to.slash(), marks);
        }
        self.show_strips(&to.slash(), cx);
    }

    // -----------------------------------------------------------------------
    // Fermeture, renommage, suppression
    // -----------------------------------------------------------------------

    /// Ferme le fichier affiché (Ctrl+W).
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active().map(|tab| tab.id) {
            self.close(vec![id], window, cx);
        }
    }

    pub fn has_files(&self) -> bool {
        self.tabs.iter().len() > 0
    }

    /// Ferme tous les fichiers.
    pub fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.tabs.iter().map(|tab| tab.id).collect();
        self.close(ids, window, cx);
    }

    pub(super) fn close_beside(
        &mut self,
        id: u64,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close(self.tabs.beside(id, side), window, cx);
    }

    /// Ferme des onglets. Ceux qui ont des modifications demandent confirmation, un par un.
    pub(super) fn close(&mut self, ids: Vec<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = |id: &u64| self.tabs.get(*id).is_some_and(|tab| tab.data.dirty);
        let (unsaved, saved): (Vec<u64>, Vec<u64>) = ids.into_iter().partition(dirty);
        for id in saved {
            self.drop_tab(id, window, cx);
        }
        for id in unsaved {
            if self.asking != Some(id) && !self.to_close.contains(&id) {
                self.to_close.push_back(id);
            }
        }
        self.ask_next(window, cx);
    }

    /// Demande confirmation pour le prochain onglet modifié à fermer, si aucune boîte n'est
    /// affichée.
    fn ask_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return;
        }
        while let Some(id) = self.to_close.pop_front() {
            // Relu à chaque fois : la liste a pu changer pendant la boîte précédente.
            let Some(tab) = self.tabs.get(id) else {
                continue;
            };
            if !tab.data.dirty {
                self.drop_tab(id, window, cx);
                continue;
            }
            let request = Confirm {
                title: t("editor.unsaved.title").into(),
                message: t_with("editor.unsaved.message", &[("path", &tab.path.slash())]).into(),
                accept: t("editor.unsaved.ok").into(),
                cancel: t("common.actions.cancel").into(),
            };
            self.asking = Some(id);
            let core = self.core.clone();
            let answer = executor::spawn_blocking(move || core.host.confirm(request));
            cx.spawn_in(window, async move |this, cx| {
                let agreed = answer.await.unwrap_or(false);
                let _ = this.update_in(cx, |this, window, cx| {
                    this.asking = None;
                    if agreed {
                        this.drop_tab(id, window, cx);
                    }
                    this.ask_next(window, cx);
                });
            })
            .detach();
            return;
        }
    }

    /// Ferme un onglet sans rien demander.
    fn drop_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.contains_focused(window, cx);
        let shown = self.tabs.active().map(|tab| tab.id);
        let Some(closed) = self.tabs.close(id) else {
            return;
        };
        self.docs.close(&closed.path.slash());
        let (path, dirty) = (closed.path, closed.data.dirty);
        if dirty {
            self.declare_unsaved(cx);
        }
        if shown == Some(id) {
            self.going = None;
            if let Some(next) = self.tabs.active().map(|tab| tab.id) {
                self.activate(next, window, cx);
            }
            if focused {
                self.focus_active(window, cx);
            }
        }
        self.changed(cx);
        cx.emit(EditorEvent::Closed { path });
    }

    /// `old` (fichier ou dossier) s'appelle maintenant `new` : les fichiers ouverts suivent.
    pub fn renamed(&mut self, old: &Path, new: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for id in self.tabs.under(old) {
            let Some(tab) = self.tabs.get(id) else {
                continue;
            };
            let from = tab.path.clone();
            let Some(to) = renamed(&from, old, new) else {
                continue;
            };
            // Onglet resté d'un fichier disparu, dont le nom est repris.
            if let Some(stale) = self.tabs.find(&to).map(|tab| tab.id)
                && stale != id
            {
                if self.tabs.get(stale).is_some_and(|tab| tab.data.dirty) {
                    // Ses modifications ne se perdent pas : il garde ce nom. Le tampon renommé
                    // reste à son ancien chemin, marqué supprimé.
                    self.mark_gone(id, cx);
                    continue;
                }
                self.drop_tab(stale, window, cx);
            }
            self.docs.renamed(&from.slash(), &to.slash());
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.path = to.clone();
                tab.data.path.replace(to.clone());
                // Sa vue lisait l'ancien chemin.
                tab.data.media = None;
            }
            self.follow_media(id, cx);
            self.follow_language(id, cx);
            // Lecture partie avec l'ancien nom : à refaire.
            if self.docs.status(&to.slash()) == Some(DocStatus::Loading) {
                self.docs.close(&to.slash());
                self.refresh(id, window, cx);
            }
            cx.emit(EditorEvent::Renamed { from, to });
        }
        self.declare_unsaved(cx);
        self.changed(cx);
    }

    /// Passe un onglet en mode « gros fichier », ou l'en sort, avant qu'il reçoive `content`.
    fn adapt(&mut self, id: u64, content: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let (was_large, language) = (tab.data.large, tab.data.language);
        tab.data.large = tab.data.state.update(cx, |state, cx| {
            large::adapt(state, content, was_large, language, window, cx)
        });
    }

    /// Le nom d'un fichier a changé : son langage aussi, peut-être.
    fn follow_language(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let language = languages::of(&tab.path);
        if std::mem::replace(&mut tab.data.language, language) == language {
            return;
        }
        let language = match tab.data.large && !lines::handles(language) {
            true => large::PLAIN,
            false => language,
        };
        let state = &tab.data.state;
        state.update(cx, |state, cx| state.set_highlighter(language, cx));
    }

    /// `path` (fichier ou dossier) a été supprimé. Un onglet sans modification se ferme. Un onglet
    /// modifié reste ouvert, marqué « supprimé sur le disque » : ses modifications ne se perdent
    /// pas sans que l'utilisateur le décide (« Enregistrer » le recrée, « Fermer » demande
    /// confirmation).
    pub fn removed(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for id in self.tabs.under(path) {
            self.lost(id, window, cx);
        }
    }

    /// Le fichier d'un onglet n'existe plus.
    fn lost(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.get(id).is_some_and(|tab| tab.data.dirty) {
            self.mark_gone(id, cx);
        } else {
            self.drop_tab(id, window, cx);
        }
    }

    fn mark_gone(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.data.gone = true;
        }
        cx.notify();
    }
}

fn is_missing(content: &Result<fs::FileContent>) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(content, Err(Error::Io(e)) if matches!(e.kind(), NotFound | NotADirectory))
}

/// `old` a été renommé en `new` pendant qu'on l'écrivait : si l'écriture est passée après, elle l'a
/// recréé. Il n'est supprimé que s'il ne contient rien d'autre que ce qu'elle y a mis.
fn remove_orphan(old: &Path, new: &Path, written: &str) {
    let same_file = || match (old.canonicalize(), new.canonicalize()) {
        // Seule la casse du nom a changé, sur un disque qui l'ignore.
        (Ok(old), Ok(new)) => old == new,
        _ => true,
    };
    let orphan = || std::fs::read(old).is_ok_and(|content| content == written.as_bytes());
    if !same_file() && orphan() {
        let _ = std::fs::remove_file(old);
    }
}

/// Remplace le texte d'un éditeur sans toucher à ce qui ne change pas. Le remplacement emmène le
/// curseur : la sélection et le défilement reviennent.
fn replace(state: &Entity<EditorState>, new: &str, window: &mut Window, cx: &mut App) {
    state.update(cx, |state, cx| {
        let old = state.text().to_string();
        let (range, with) = text::difference(&old, new);
        let selection = state.selected_range();
        let scroll = state.scroll_offset();
        let kept = |at| text::moved(at, &range, with.len());
        let selection = kept(selection.start)..kept(selection.end);
        state.replace_ranges([(range.clone(), with)], window, cx);
        state.set_selected_range(selection, cx);
        state.set_scroll_offset(scroll, cx);
    });
}
