//! Ce que la fenêtre ajoute à son contenu : la palette par-dessus, le panneau de recherche de
//! chaque projet à côté, et les commandes qui les ouvrent.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Styled, Subscription, Window, div,
};
use gpui_component::dock::DockPlacement;
use ideuh_core::core::WorkspaceId;

use super::super::commands::{
    CloseTab, FileSymbols, NewConversation, NewTerminal, QuickOpen, RenameSymbol, SearchFiles,
    SearchSymbols, ShowPalette, ToggleClaude, ToggleFiles, ToggleTerminal, UndoRefactor, keymap,
};
use super::super::conversations::mention::{self, SendActiveFile};
use super::super::search::{SearchEvent, SearchView};
use super::super::symbols::IndexIndicator;
use super::super::workspace::WorkspaceView;
use super::{Entry, Mode, Picker, PickerEvent};
use crate::app::commands::{COMMANDS, Category, OpenFile};
use crate::app::{AppState, Status, Workspace};
use crate::editor::EditorView;

/// Commandes et fichiers récents gardés, le temps de l'exécution.
const REMEMBERED: usize = 20;

struct Opened {
    picker: Entity<Picker>,
    /// Onglet pour lequel elle a été ouverte : en changer la referme.
    tab: WorkspaceId,
    /// Élément à qui rendre le focus.
    previous: Option<FocusHandle>,
    _events: Subscription,
}

struct Search {
    view: Entity<SearchView>,
    shown: bool,
    _events: Subscription,
}

pub struct Tools {
    state: Entity<AppState>,
    /// Focus de la fenêtre, quand il n'y a rien de mieux à qui le rendre.
    window_focus: FocusHandle,
    picker: Option<Opened>,
    /// Réglages affichés au dernier changement de l'état.
    settings_open: bool,
    searches: HashMap<WorkspaceId, Search>,
    recent_commands: Vec<&'static str>,
    recent_files: HashMap<PathBuf, Vec<String>>,
}

impl Tools {
    pub fn new(
        state: Entity<AppState>,
        window_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&state, window, |this, state, window, cx| {
            let state = state.read(cx);
            this.searches
                .retain(|id, _| state.workspace(id).is_some_and(|w| is_project(w, cx)));
            let active = state.tabs().active.clone();
            let settings_open = state.settings_open();
            if this.picker.as_ref().is_some_and(|open| open.tab != active) {
                this.close(window, cx);
            }
            // Réglages ouverts ou refermés sous la palette : elle disparaît, et le focus reste
            // là où la fenêtre vient de le mettre.
            if this.settings_open != settings_open {
                this.settings_open = settings_open;
                this.picker = None;
                cx.notify();
            }
        })
        .detach();
        // Élément focalisé disparu (onglet changé, par exemple) : sans focus, les commandes de
        // la fenêtre ne seraient plus sur le chemin des actions.
        cx.on_focus_lost(window, |this, window, cx| {
            this.window_focus.focus(window, cx)
        })
        .detach();
        Self {
            state,
            window_focus,
            picker: None,
            settings_open: false,
            searches: HashMap::new(),
            recent_commands: Vec::new(),
            recent_files: HashMap::new(),
        }
    }

    /// Projet ouvert dans l'onglet actif.
    fn project(&self, cx: &Context<Self>) -> Option<Entity<Workspace>> {
        let active = self.state.read(cx).active()?;
        (*active.read(cx).status() == Status::Ready).then(|| active.clone())
    }

    #[cfg(test)]
    pub fn picker(&self) -> Option<Entity<Picker>> {
        self.picker.as_ref().map(|open| open.picker.clone())
    }

    /// Panneau de recherche de l'onglet actif, s'il est affiché.
    pub fn search_panel(&self, cx: &gpui::App) -> Option<Entity<SearchView>> {
        let active = &self.state.read(cx).tabs().active;
        let search = self.searches.get(active)?;
        search.shown.then(|| search.view.clone())
    }

    pub fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Disponibilité lue depuis le focus courant, avant que la palette ne le prenne.
        self.close(window, cx);
        let map = keymap(cx);
        let registered = COMMANDS
            .iter()
            .filter(|command| command.id != "palette")
            .filter(|command| window.is_action_available(command.action().as_ref(), cx))
            .map(|command| Entry::new(command, map.combos(command.id).first()));
        let mentions = mention::commands().into_iter();
        let mentions = mentions
            .filter(|(.., action)| window.is_action_available(action.as_ref(), cx))
            .map(|(id, title, shortcut, action)| {
                Entry::unregistered(id, title, Category::Claude, shortcut, action)
            });
        let entries = registered.chain(mentions).collect();
        let recent = self.recent_commands.clone();
        self.open(Mode::Commands { entries, recent }, window, cx);
    }

    pub fn quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.project(cx) else {
            return;
        };
        let workspace = workspace.read(cx);
        let Some(root) = workspace.root().map(PathBuf::from) else {
            return;
        };
        let mode = Mode::Files {
            core: workspace.core().clone(),
            recent: self.recent_files.get(&root).cloned().unwrap_or_default(),
            root,
        };
        self.open(mode, window, cx);
    }

    /// Plan du fichier ouvert dans l'éditeur.
    pub fn file_symbols(
        &mut self,
        editor: &Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = editor.read(cx);
        let Some(path) = editor.path().map(PathBuf::from) else {
            return;
        };
        // Le texte n'est pas encore lu : rien à lister.
        let Some(state) = editor.active_state() else {
            return;
        };
        let text = state.read(cx).value().to_string();
        self.open(Mode::Outline { path, text }, window, cx);
    }

    pub fn search_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.project(cx) else {
            return;
        };
        let index = IndexIndicator::new(&workspace, cx);
        let workspace = workspace.read(cx);
        let Some(root) = workspace.root().map(PathBuf::from) else {
            return;
        };
        let core = workspace.core().clone();
        self.open(Mode::Symbols { core, root, index }, window, cx);
    }

    fn open(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        // Une palette remplace l'autre sans perdre l'élément d'où l'on vient.
        let previous = match self.picker.take() {
            Some(open) => open.previous,
            None => window.focused(cx),
        };
        let picker = cx.new(|cx| Picker::new(mode, window, cx));
        let events = cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.picked(event, window, cx);
        });
        self.picker = Some(Opened {
            picker,
            tab: self.state.read(cx).tabs().active.clone(),
            previous,
            _events: events,
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.picker.take() {
            let previous = open.previous.unwrap_or_else(|| self.window_focus.clone());
            previous.focus(window, cx);
            cx.notify();
        }
    }

    fn picked(&mut self, event: &PickerEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        match event {
            PickerEvent::Dismiss => {}
            PickerEvent::Run { id, action } => {
                remember(&mut self.recent_commands, *id);
                window.dispatch_action(action.boxed_clone(), cx);
            }
            PickerEvent::Open { file, recent } => {
                let Some(workspace) = self.project(cx) else {
                    return;
                };
                if let Some(path) = recent
                    && let Some(root) = workspace.read(cx).root()
                {
                    let recents = self.recent_files.entry(root.into()).or_default();
                    remember(recents, path.clone());
                }
                open_file(&workspace, file.clone(), cx);
            }
        }
    }

    /// Affiche la recherche du projet actif et y place le curseur. La sélection de l'éditeur,
    /// sur une ligne, devient la recherche.
    pub fn show_search(
        &mut self,
        editor: &Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close(window, cx);
        let Some(workspace) = self.project(cx) else {
            return;
        };
        let id = workspace.read(cx).id().clone();
        let search = self.searches.entry(id.clone()).or_insert_with(|| {
            let view = cx.new(|cx| SearchView::new(workspace, editor.clone(), window, cx));
            let events = cx.subscribe_in(&view, window, move |this, view, event, window, cx| {
                let SearchEvent::Close = event;
                if let Some(search) = this.searches.get_mut(&id)
                    && search.view == *view
                {
                    search.shown = false;
                    this.window_focus.focus(window, cx);
                    cx.notify();
                }
            });
            Search {
                view,
                shown: false,
                _events: events,
            }
        });
        search.shown = true;
        let state = editor.read(cx).active_state();
        let selection = state.map_or_else(String::new, |state| {
            state.read(cx).selected_value().to_string()
        });
        search.view.update(cx, |view, cx| {
            if !selection.is_empty() && !selection.contains('\n') {
                view.set_query(selection, window, cx);
            }
            view.focus_query(window, cx);
        });
        cx.notify();
    }
}

fn is_project(workspace: &Entity<Workspace>, cx: &gpui::App) -> bool {
    workspace.read(cx).root().is_some()
}

pub fn open_file(workspace: &Entity<Workspace>, file: OpenFile, cx: &mut gpui::App) {
    workspace.update(cx, |_, cx| cx.emit(file));
}

/// Met `value` en tête, sans doublon.
fn remember<T: PartialEq>(list: &mut Vec<T>, value: T) {
    list.retain(|other| *other != value);
    list.insert(0, value);
    list.truncate(REMEMBERED);
}

/// Écoute, sur l'élément racine de la fenêtre, les commandes qui l'ont pour cible. Celles d'un
/// projet ne sont écoutées que lorsqu'un projet est à l'écran (`project`) : ailleurs, elles
/// n'apparaissent pas dans la palette et leur raccourci reste libre.
pub fn listen<E: InteractiveElement>(
    element: E,
    tools: &Entity<Tools>,
    project: Option<&Entity<WorkspaceView>>,
    cx: &gpui::App,
) -> E {
    let palette = tools.clone();
    let element = element.on_action(move |_: &ShowPalette, window, cx| {
        palette.update(cx, |tools, cx| tools.show_palette(window, cx));
    });
    let Some(project) = project else {
        return element;
    };
    let (files, symbols, search) = (tools.clone(), tools.clone(), tools.clone());
    let toggle = |placement: DockPlacement| {
        let dock = project.clone();
        move |window: &mut Window, cx: &mut gpui::App| {
            let dock = dock.read(cx).dock().clone();
            dock.update(cx, |dock, cx| dock.toggle_dock(placement, window, cx));
        }
    };
    let (left, right, bottom) = (
        toggle(DockPlacement::Left),
        toggle(DockPlacement::Right),
        toggle(DockPlacement::Bottom),
    );
    let (editor, conversations) = (project.clone(), project.clone());
    let (toggled, terminals) = (project.clone(), project.clone());
    let (outline, searched) = (project.clone(), project.clone());
    let (renaming, undoing) = (project.clone(), project.clone());
    let outlined = tools.clone();
    // Un graphe ou une page à la place de l'éditeur : son fichier n'est pas celui que l'on voit.
    let sent = {
        let project = project.read(cx);
        let center = project.center().read(cx);
        let hidden = center.active().is_some() || center.active_page().is_some();
        let editor = project.editor();
        let file = editor.read(cx).path().filter(|_| !hidden);
        file.map(|_| editor.clone())
    };
    let element = match sent {
        Some(editor) => element.on_action(move |_: &SendActiveFile, _, cx| {
            editor.update(cx, |editor, cx| editor.send_file(cx));
        }),
        None => element,
    };
    element
        // Ctrl+W ferme d'abord le graphe affiché, puis le fichier affiché, comme la version Tauri ; sans fichier, la
        // commande globale ferme l'onglet du projet.
        .on_action(move |_: &CloseTab, window, cx| {
            let project = editor.read(cx);
            let (center, editor) = (project.center().clone(), project.editor().clone());
            if center.update(cx, |center, cx| center.close_active(window, cx)) {
                return;
            }
            if editor.read(cx).path().is_some() {
                editor.update(cx, |editor, cx| editor.close_file(window, cx));
            } else {
                cx.propagate();
            }
        })
        .on_action(move |_: &NewConversation, window, cx| {
            let conversations = conversations.read(cx).conversations().clone();
            conversations.update(cx, |view, cx| view.create(None, window, cx));
        })
        .on_action(move |_: &QuickOpen, window, cx| {
            files.update(cx, |tools, cx| tools.quick_open(window, cx));
        })
        .on_action(move |_: &SearchSymbols, window, cx| {
            symbols.update(cx, |tools, cx| tools.search_symbols(window, cx));
        })
        .on_action(move |_: &SearchFiles, window, cx| {
            let editor = searched.read(cx).editor().clone();
            search.update(cx, |tools, cx| tools.show_search(&editor, window, cx));
        })
        .on_action(move |_: &FileSymbols, window, cx| {
            let editor = outline.read(cx).editor().clone();
            outlined.update(cx, |tools, cx| tools.file_symbols(&editor, window, cx));
        })
        .on_action(move |_: &RenameSymbol, window, cx| {
            let refactor = renaming.read(cx).refactor().clone();
            refactor.update(cx, |view, cx| view.rename_symbol(window, cx));
        })
        .on_action(move |_: &UndoRefactor, window, cx| {
            let refactor = undoing.read(cx).refactor().clone();
            refactor.update(cx, |view, cx| view.undo(window, cx));
        })
        .on_action(move |_: &ToggleFiles, window, cx| left(window, cx))
        .on_action(move |_: &ToggleClaude, window, cx| right(window, cx))
        .on_action(move |_: &ToggleTerminal, window, cx| {
            bottom(window, cx);
            // Déplié, le volet reçoit aussitôt la saisie.
            let project = toggled.read(cx);
            if project.dock().read(cx).is_dock_open(DockPlacement::Bottom) {
                let terminals = project.terminals().clone();
                toggled
                    .clone()
                    .update(cx, |project, cx| project.show_terminals(window, cx));
                terminals.update(cx, |terminals, cx| terminals.focus_active(window, cx));
            }
        })
        .on_action(move |_: &NewTerminal, window, cx| {
            let terminals = terminals.read(cx).terminals().clone();
            terminals.update(cx, |terminals, cx| terminals.new_shell(window, cx));
        })
}

/// La palette, par-dessus la fenêtre.
impl Render for Tools {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(open) = &self.picker else {
            return div().into_any_element();
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt_12()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close(window, cx)),
            )
            .child(open.picker.clone())
            .into_any_element()
    }
}
