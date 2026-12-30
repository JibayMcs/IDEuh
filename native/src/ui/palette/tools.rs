//! Ce que la fenêtre ajoute à son contenu : la palette par-dessus, le panneau de recherche de
//! chaque projet à côté, et les commandes qui les ouvrent.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Styled, Subscription, Window, div,
};
use ideuh_core::core::{Core, WorkspaceId, executor};
use ideuh_core::local_store;

use super::super::commands::{
    CloseTab, FileSymbols, NewConversation, NewTerminal, OpenUrl, Orchestrate, QuickOpen,
    RenameSymbol, SearchFiles, SearchSymbols, SendActiveFile, Shortcuts, ShowHelp, ShowPalette,
    ToggleBypass, UndoRefactor,
};
use super::super::help;
use super::super::search::{SearchEvent, SearchView};
use super::super::symbols::IndexIndicator;
use super::super::titlebar;
use super::super::web;
use super::super::workspace::WorkspaceView;
use super::offer::offer;
use super::{Entry, Mode, Picker, PickerEvent};
use crate::app::commands::{COMMANDS, OpenFile};
use crate::app::saver::Saver;
use crate::app::{AppState, Status, Workspace};
use crate::editor::EditorView;

/// Commandes récentes gardées, comme la version Tauri.
const REMEMBERED: usize = 12;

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
    /// Dernières commandes lancées, la plus récente en tête (`ideuh.recentCommands`).
    recent_commands: Vec<String>,
    /// Elles ont été lues : avant, les enregistrer effacerait les anciennes.
    recent_read: bool,
    saver: Saver<Vec<String>>,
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
        let core = state.read(cx).core().clone();
        read_recent_commands(core.clone(), cx);
        Self {
            state,
            window_focus,
            picker: None,
            settings_open: false,
            searches: HashMap::new(),
            recent_commands: Vec::new(),
            recent_read: false,
            saver: Saver::new("commandes récentes", move |recent: Vec<String>| {
                local_store::save_recent_commands(&core, &recent)
            }),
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

    /// `project` : celui à l'écran.
    pub fn show_palette(
        &mut self,
        project: Option<&Entity<WorkspaceView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Disponibilité lue depuis le focus courant, avant que la palette ne le prenne.
        self.close(window, cx);
        let shortcuts = Shortcuts::now(cx);
        let project = project.map(|project| project.read(cx));
        let entries = COMMANDS
            .iter()
            .filter(|command| command.id != "palette")
            .filter(|command| window.is_action_available(command.action().as_ref(), cx))
            .filter_map(|command| {
                let title = offer(command, project, cx)?;
                Some(Entry::new(command, title, shortcuts.keys(command.id)))
            })
            .collect();
        let recent = self.recent_commands.clone();
        self.open(Mode::Commands { entries, recent }, window, cx);
    }

    pub fn quick_open(
        &mut self,
        view: &Entity<WorkspaceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.project(cx) else {
            return;
        };
        let workspace = workspace.read(cx);
        let Some(root) = workspace.root().map(PathBuf::from) else {
            return;
        };
        let mode = Mode::Files {
            core: workspace.core().clone(),
            recent: view.read(cx).recents().read(cx).relative(&root),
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
                remember(&mut self.recent_commands, id.to_string());
                if self.recent_read {
                    self.saver.save(self.recent_commands.clone());
                }
                window.dispatch_action(action.boxed_clone(), cx);
            }
            PickerEvent::Open(file) => {
                let Some(workspace) = self.project(cx) else {
                    return;
                };
                open_file(&workspace, file.clone(), cx);
            }
        }
    }

    /// Referme la recherche de l'onglet actif ; elle garde sa saisie et ses résultats.
    pub fn hide_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.state.read(cx).tabs().active.clone();
        self.fold_search(&active, window, cx);
    }

    fn fold_search(&mut self, id: &WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.searches.get_mut(id) {
            search.shown = false;
            self.window_focus.focus(window, cx);
            cx.notify();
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
            let events = cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
                let SearchEvent::Close = event;
                this.fold_search(&id, window, cx);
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

/// Lit les commandes récentes ; celles lancées entre-temps restent en tête.
fn read_recent_commands(core: Core, cx: &mut Context<Tools>) {
    let reading = executor::spawn_blocking(move || local_store::recent_commands(&core));
    cx.spawn(async move |this, cx| {
        let saved = match reading.await {
            Ok(Ok(saved)) => saved,
            Ok(Err(e)) => return eprintln!("[ideuh] commandes récentes non lues : {e}"),
            Err(_) => return,
        };
        let _ = this.update(cx, |this, _| {
            let early = std::mem::replace(&mut this.recent_commands, saved);
            this.recent_read = true;
            if early.is_empty() {
                return;
            }
            for id in early.into_iter().rev() {
                remember(&mut this.recent_commands, id);
            }
            this.saver.save(this.recent_commands.clone());
        });
    })
    .detach();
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
    let (palette, shown) = (tools.clone(), project.cloned());
    let element = element
        .on_action(move |_: &ShowPalette, window, cx| {
            palette.update(cx, |tools, cx| {
                tools.show_palette(shown.as_ref(), window, cx)
            });
        })
        .on_action(|_: &OpenUrl, window, cx| web::ask(window, cx))
        .on_action(|_: &ShowHelp, window, cx| help::show(window, cx))
        .on_action(|_: &ToggleBypass, window, cx| titlebar::toggle_bypass(window, cx));
    let Some(project) = project else {
        return element;
    };
    let element = super::project::listen(element, project);
    let (files, symbols, search) = (tools.clone(), tools.clone(), tools.clone());
    let (editor, conversations) = (project.clone(), project.clone());
    let (opened, terminals) = (project.clone(), project.clone());
    let (outline, searched) = (project.clone(), project.clone());
    let (renaming, undoing) = (project.clone(), project.clone());
    let outlined = tools.clone();
    let orchestrated = project.clone();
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
            files.update(cx, |tools, cx| tools.quick_open(&opened, window, cx));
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
        .on_action(move |_: &Orchestrate, window, cx| {
            let dialog = orchestrated.read(cx).orchestrate().clone();
            dialog.update(cx, |view, cx| view.open(window, cx));
        })
        .on_action(move |_: &RenameSymbol, window, cx| {
            let refactor = renaming.read(cx).refactor().clone();
            refactor.update(cx, |view, cx| view.rename_symbol(window, cx));
        })
        .on_action(move |_: &UndoRefactor, window, cx| {
            let refactor = undoing.read(cx).refactor().clone();
            refactor.update(cx, |view, cx| view.undo(window, cx));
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
