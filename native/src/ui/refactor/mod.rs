//! Refactorisations d'un projet : aperçu des changements d'un plan du cœur (cases à cocher), puis
//! application en entier ou pas du tout, et annulation du dernier (`ideuh_core::refactor`).
//!
//! Qui produit un plan émet [`PreviewRefactor`] sur le `Workspace`. F2 dans l'éditeur renomme avec
//! le serveur de langage du fichier s'il est prêt, et cherche sinon le mot dans le projet. Les
//! éditions que les serveurs demandent (correctifs, commandes) sont aussi appliquées ici.
//!
//! Vérifier et écrire se font hors du fil principal, une opération à la fois ; il ne garde que les
//! changements des onglets (`buffers.rs`).

mod buffers;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, actions, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::lsp_client::types::{FileEdit, RenameTarget, WorkspaceEdit};
use ideuh_core::lsp_client::{LanguageClient, Position};
use ideuh_core::platform::Slash;
use ideuh_core::refactor::{self, Buffers, EditPreview, Key, OpenDocument, Plan, TextualRename};

use super::commands::{RenameSymbol, UndoRefactor};
use super::i18n::{t, t_count, t_with};
use super::icons::IconName;
use super::lsp::{ApplyEdit, LspUpdate, Reply};
use crate::app::Workspace;
use crate::editor::{EditorView, core_position};

use buffers::RemoteBuffers;

const KEY_CONTEXT: &str = "IdeuhRefactor";
/// Contexte de l'éditeur (`editor/panel.rs`) : F2 n'y vaut que là, l'explorateur garde le sien.
const EDITOR_CONTEXT: &str = "IdeuhFiles";

actions!(ideuh_refactor, [Cancel, Apply]);

pub fn init(cx: &mut App) {
    let apply = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    cx.bind_keys([
        KeyBinding::new("f2", RenameSymbol, Some(EDITOR_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT)),
        KeyBinding::new(apply, Apply, Some(KEY_CONTEXT)),
    ]);
}

/// Plan à montrer en aperçu avant de l'appliquer.
#[derive(Debug, Clone)]
pub struct PreviewRefactor(pub Plan);

impl EventEmitter<PreviewRefactor> for Workspace {}

/// Fichier ou dossier à renommer ou à déplacer. Les serveurs de langage donnent d'abord les
/// éditions qui suivent (imports, modules), montrées en aperçu s'il y en a.
#[derive(Debug, Clone)]
pub struct MovePath {
    pub from: PathBuf,
    pub to: PathBuf,
}

impl EventEmitter<MovePath> for Workspace {}

/// Plusieurs [`MovePath`] d'un coup (collage d'une coupe) : un seul plan, appliqué en entier.
#[derive(Debug, Clone)]
pub struct MovePaths(pub Vec<(PathBuf, PathBuf)>);

impl EventEmitter<MovePaths> for Workspace {}

/// Fichiers et dossiers qui viennent de changer de nom ou de place : l'ancien chemin, le nouveau.
#[derive(Debug, Clone)]
pub struct Renamed(pub Vec<(PathBuf, PathBuf)>);

impl EventEmitter<Renamed> for Workspace {}

/// Texte de chaque fichier édité au moment de l'aperçu : s'il change, les positions du plan ne
/// valent plus rien.
type Texts = BTreeMap<PathBuf, Option<String>>;

#[derive(Debug, Clone, Copy)]
enum Row {
    /// Étape d'édition : son fichier.
    File(usize),
    Edit(usize, usize),
    /// Création, renommage ou suppression.
    Operation(usize),
}

pub struct Preview {
    plan: Plan,
    lines: BTreeMap<usize, Vec<EditPreview>>,
    texts: Texts,
    checked: BTreeSet<Key>,
    collapsed: HashSet<usize>,
    rows: Vec<Row>,
    truncated: bool,
}

impl Preview {
    fn flatten(&mut self) {
        self.rows.clear();
        for (i, step) in self.plan.steps.iter().enumerate() {
            match step {
                FileEdit::Edit { edits, .. } => {
                    self.rows.push(Row::File(i));
                    if !self.collapsed.contains(&i) {
                        self.rows.extend((0..edits.len()).map(|j| Row::Edit(i, j)));
                    }
                }
                _ => self.rows.push(Row::Operation(i)),
            }
        }
    }

    /// Clés d'une étape.
    fn keys(&self, step: usize) -> Vec<Key> {
        match &self.plan.steps[step] {
            FileEdit::Edit { edits, .. } => (0..edits.len()).map(|j| Key::edit(step, j)).collect(),
            _ => vec![Key::step(step)],
        }
    }
}

struct Naming {
    input: Entity<InputState>,
    word: String,
    path: PathBuf,
    /// Serveur qui fera le renommage, et l'endroit du symbole ; sans lui, renommage textuel.
    server: Option<(LanguageClient, Position)>,
    _events: Subscription,
}

enum Phase {
    Closed,
    /// Nouveau nom demandé.
    Naming(Naming),
    /// Recherche des occurrences ou lecture des fichiers, sous le titre donné.
    Loading(SharedString),
    Preview(Box<Preview>),
}

/// Les éditions des serveurs, puis les renommages ; `moves` n'est pas vide.
fn moves_plan(
    title: SharedString,
    edits: Vec<WorkspaceEdit>,
    moves: &[(PathBuf, PathBuf)],
) -> Plan {
    let (from, to) = &moves[0];
    let mut plan = Plan::move_path(title.to_string(), edits, from, to);
    plan.steps
        .extend(moves[1..].iter().map(|(from, to)| FileEdit::Rename {
            from: from.clone(),
            to: to.clone(),
            overwrite: false,
            ignore_if_exists: false,
        }));
    plan
}

pub struct RefactorView {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    phase: Phase,
    /// Application ou annulation en cours.
    busy: bool,
    /// Change à chaque ouverture ou abandon : une réponse périmée est ignorée.
    ticket: u64,
    /// Serveur qui attend de savoir si l'aperçu affiché a été appliqué. Oublié, c'est un refus.
    answer: Option<Reply>,
    focus: FocusHandle,
    /// À qui rendre le focus à la fermeture ; à défaut, à l'éditeur.
    previous: Option<FocusHandle>,
    _events: [Subscription; 4],
}

impl RefactorView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let lsp = editor.read(cx).lsp().clone();
        let events = [
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &PreviewRefactor, window, cx| {
                    this.preview(event.0.clone(), false, window, cx);
                },
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &MovePath, window, cx| {
                    this.move_path(event.from.clone(), event.to.clone(), window, cx);
                },
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &MovePaths, window, cx| {
                    this.move_paths(event.0.clone(), window, cx);
                },
            ),
            cx.subscribe_in(&lsp, window, |this, _, event: &LspUpdate, window, cx| {
                if let LspUpdate::Apply(request) = event {
                    this.apply_edit(request, window, cx);
                }
            }),
        ];
        Self {
            workspace,
            editor,
            phase: Phase::Closed,
            busy: false,
            ticket: 0,
            answer: None,
            focus: cx.focus_handle(),
            previous: None,
            _events: events,
        }
    }

    /// La boîte est affichée.
    pub fn is_open(&self) -> bool {
        !matches!(self.phase, Phase::Closed)
    }

    /// Champ du nouveau nom, tant qu'il est demandé.
    pub fn name_input(&self) -> Option<&Entity<InputState>> {
        match &self.phase {
            Phase::Naming(naming) => Some(&naming.input),
            _ => None,
        }
    }

    /// Plan montré en aperçu.
    pub fn plan(&self) -> Option<&Plan> {
        match &self.phase {
            Phase::Preview(preview) => Some(&preview.plan),
            _ => None,
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_open() || self.busy {
            return;
        }
        self.ticket += 1;
        self.answer = None;
        self.phase = Phase::Closed;
        let previous = self.previous.take();
        let focus = previous.unwrap_or_else(|| self.editor.focus_handle(cx));
        focus.focus(window, cx);
        cx.notify();
    }

    fn notify(&self, message: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::info(message), cx);
    }

    fn fail(&self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::error(message), cx);
    }

    /// Demande le nouveau nom du symbole sous le curseur.
    pub fn rename_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open() {
            return;
        }
        let editor = self.editor.read(cx);
        let found = editor.path().and_then(|path| {
            let state = editor.active_state()?.read(cx);
            let position = core_position(state.text(), state.cursor());
            let word = word_at(&state.value(), state.cursor());
            Some((path.to_path_buf(), word, position))
        });
        let Some((path, word, position)) = found else {
            return self.notify(t("refactor.nothingToRename"), window, cx);
        };
        let client = editor.lsp().read(cx).client_for(&path);
        let Some(client) = client.filter(|client| client.supports("renameProvider")) else {
            return match word {
                Some(word) => self.ask_name(word, path, None, window, cx),
                None => self.notify(t("refactor.nothingToRename"), window, cx),
            };
        };
        // Le serveur dit d'abord ce qui se renomme ici.
        self.ticket += 1;
        let ticket = self.ticket;
        cx.spawn_in(window, async move |this, cx| {
            let target = client.prepare_rename(&path, position).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket || this.is_open() {
                    return;
                }
                let word = match target {
                    Ok(RenameTarget::At { text, .. }) => Some(text),
                    Ok(RenameTarget::Unknown) => word,
                    Ok(RenameTarget::Refused(reason)) => {
                        let reason = reason.map(SharedString::from);
                        let reason = reason.unwrap_or_else(|| t("refactor.nothingToRename"));
                        return this.notify(reason, window, cx);
                    }
                    Err(e) => return this.fail(e.to_string(), window, cx),
                };
                match word {
                    Some(word) => this.ask_name(word, path, Some((client, position)), window, cx),
                    None => this.notify(t("refactor.nothingToRename"), window, cx),
                }
            });
        })
        .detach();
    }

    fn ask_name(
        &mut self,
        word: String,
        path: PathBuf,
        server: Option<(LanguageClient, Position)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(word.clone()));
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.rename(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.phase = Phase::Naming(Naming {
            input,
            word,
            path,
            server,
            _events: events,
        });
        cx.notify();
    }

    /// Nom saisi : le serveur calcule le renommage, ou les occurrences du mot sont cherchées.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Naming(naming) = &self.phase else {
            return;
        };
        let new_name = naming.input.read(cx).value().trim().to_string();
        let (word, path) = (naming.word.clone(), naming.path.clone());
        if new_name.is_empty() || new_name == word {
            return self.close(window, cx);
        }
        let title = t_with(
            "refactor.renameTitle",
            &[("from", &word), ("to", &new_name)],
        );
        if let Some((client, position)) = naming.server.clone() {
            return self.server_rename(client, path, position, new_name, title, window, cx);
        }
        let Some(root) = self.workspace.read(cx).root().map(Path::to_path_buf) else {
            return;
        };
        let include = same_language_globs(&path);
        let opened = self.editor.read(cx).paths();
        let open = opened
            .filter_map(|path| {
                Some(OpenDocument {
                    path: path.to_path_buf(),
                    text: buffers::open_text(&self.editor, path, cx)?,
                    same_language: same_language_globs(path) == include,
                })
            })
            .collect();
        let planning = executor::spawn_blocking(move || {
            let rename = TextualRename {
                title: title.to_string(),
                word: &word,
                new_name: &new_name,
                current: &path,
                include,
                open,
            };
            rename.plan(&root)
        });
        self.phase = Phase::Loading(t("refactor.renameAction"));
        self.ticket += 1;
        let ticket = self.ticket;
        self.focus.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let planned = planning.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                match planned {
                    Ok(Ok((plan, truncated))) => this.preview(plan, truncated, window, cx),
                    Ok(Err(e)) => {
                        this.close(window, cx);
                        this.fail(e.to_string(), window, cx);
                    }
                    Err(e) => {
                        this.close(window, cx);
                        this.fail(e.to_string(), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Renommage calculé par le serveur : fait aussitôt s'il ne touche que ce fichier, montré avant
    /// sinon.
    #[allow(clippy::too_many_arguments)]
    fn server_rename(
        &mut self,
        client: LanguageClient,
        path: PathBuf,
        position: Position,
        new_name: String,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.phase = Phase::Loading(t("refactor.renameAction"));
        self.ticket += 1;
        let ticket = self.ticket;
        self.focus.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let edit = client.rename(&path, position, &new_name).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                let edit = match edit {
                    Ok(edit) if client.is_current(&edit) => edit,
                    Ok(_) => {
                        this.close(window, cx);
                        return this.fail(t("native.refactor.stale").into(), window, cx);
                    }
                    Err(e) => {
                        this.close(window, cx);
                        return this.fail(e.to_string(), window, cx);
                    }
                };
                let plan = Plan::from_workspace_edit(edit, title);
                if !plan.steps.is_empty() && plan.only_edits(&path) {
                    this.close(window, cx);
                    this.apply_now(plan, None, window, cx);
                } else {
                    this.preview(plan, false, window, cx);
                }
            });
        })
        .detach();
    }

    /// Renomme ou déplace un fichier ou un dossier, avec les éditions que proposent les serveurs de
    /// langage. Sans édition, c'est fait aussitôt ; sinon, l'aperçu décide.
    pub fn move_path(
        &mut self,
        from: PathBuf,
        to: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from != to {
            self.move_paths(vec![(from, to)], window, cx);
        }
    }

    /// Comme [`Self::move_path`], pour plusieurs éléments à la fois.
    pub fn move_paths(
        &mut self,
        moves: Vec<(PathBuf, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, first)) = moves.first() else {
            return;
        };
        if self.is_open() || self.refuse_busy(window, cx) {
            return;
        }
        let editor = self.editor.read(cx);
        if moves.iter().any(|(from, _)| editor.unsaved_under(from) > 0) {
            let refused = Notification::warning(t("files.saveBeforeRename"));
            return window.push_notification(refused, cx);
        }
        let old: Vec<String> = moves
            .iter()
            .map(|(from, _)| self.relative(from, cx).to_string())
            .collect();
        // Plusieurs éléments vont dans un même dossier : c'est lui qui est annoncé.
        let new = match moves.len() {
            1 => first.clone(),
            _ => first.parent().unwrap_or(first).to_path_buf(),
        };
        let (old, new) = (old.join(", "), self.relative(&new, cx));
        let title = t_with("refactor.moveTitle", &[("from", &old), ("to", &new)]);
        let mut clients = self.editor.read(cx).lsp().read(cx).clients();
        clients.retain(|client| client.supports("workspace"));
        if clients.is_empty() {
            let plan = moves_plan(title, Vec::new(), &moves);
            return self.apply_now(plan, None, window, cx);
        }
        self.previous = window.focused(cx);
        self.phase = Phase::Loading(title.clone());
        self.ticket += 1;
        let ticket = self.ticket;
        self.focus.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            // Tous les serveurs à la fois.
            let ask = |client: LanguageClient| {
                let renames = moves.clone();
                executor::spawn(async move { client.will_rename_files(&renames).await })
            };
            let asked: Vec<_> = clients.into_iter().map(ask).collect();
            let mut edits = Vec::new();
            let mut failed = None;
            for answer in asked {
                match answer.await {
                    Ok(Ok(edit)) => edits.push(edit),
                    Ok(Err(error)) => failed = Some(error.to_string()),
                    Err(error) => failed = Some(error.to_string()),
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                if let Some(error) = failed {
                    let values = [("error", error.as_str())];
                    let message = t_with("native.refactor.importsNotUpdated", &values);
                    window.push_notification(Notification::warning(message), cx);
                }
                let plan = moves_plan(title, edits, &moves);
                let renames = |step: &FileEdit| matches!(step, FileEdit::Rename { .. });
                if plan.steps.iter().all(renames) {
                    this.close(window, cx);
                    this.apply_now(plan, None, window, cx);
                } else {
                    this.preview(plan, false, window, cx);
                }
            });
        })
        .detach();
    }

    /// Des fichiers ont changé de place : les serveurs de langage et l'explorateur suivent.
    fn announce(&self, renames: Vec<(PathBuf, PathBuf)>, cx: &mut Context<Self>) {
        if renames.is_empty() {
            return;
        }
        for client in self.editor.read(cx).lsp().read(cx).clients() {
            client.did_rename_files(&renames);
        }
        self.workspace.update(cx, |_, cx| cx.emit(Renamed(renames)));
    }

    /// Édition demandée par un serveur (correctif, commande).
    fn apply_edit(&mut self, request: &ApplyEdit, window: &mut Window, cx: &mut Context<Self>) {
        let plan = Plan::from_workspace_edit(request.edit.clone(), request.title.clone());
        if plan.steps.is_empty() {
            request.reply.send(true);
        } else if !request.preview {
            self.apply_now(plan, Some(request.reply.clone()), window, cx);
        } else if !self.busy && !self.is_open() {
            self.preview(plan, false, window, cx);
            self.answer = Some(request.reply.clone());
        }
    }

    /// Fait `work` sur un fil à part, avec les fichiers ouverts, puis `done` sur le fil principal.
    /// Une seule opération à la fois : l'appelant a vérifié `busy`.
    fn run<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut RemoteBuffers) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut buffers, requests) = buffers::remote(&self.editor, cx);
        let working = executor::spawn_blocking(move || work(&mut buffers));
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            // Se finit avec le travail, qui détient l'autre bout.
            while let Some(request) = requests.next().await {
                let served = this.update_in(cx, |this, window, cx| {
                    request.serve(&this.editor, window, cx);
                });
                // Projet fermé : la demande suivante est refusée, et le cœur revient en arrière.
                if served.is_err() {
                    return;
                }
            }
            let result = working.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let result = result.map_err(|e| e.to_string()).and_then(|r| r);
                done(this, result, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Une opération est en cours : le dit, et rend vrai.
    fn refuse_busy(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.busy {
            self.notify(t("native.refactor.busy"), window, cx);
        }
        self.busy
    }

    /// Applique un plan sans le montrer. En cas d'échec, rien n'a changé. `reply` : le serveur qui
    /// l'a demandé attend le résultat.
    fn apply_now(
        &mut self,
        plan: Plan,
        reply: Option<Reply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = move |applied| {
            if let Some(reply) = &reply {
                reply.send(applied);
            }
        };
        // Un seul fichier, déjà ouvert : une modification comme une autre, que Ctrl+Z annule.
        if let [FileEdit::Edit { path, edits, .. }] = plan.steps.as_slice() {
            let applied = self
                .editor
                .update(cx, |editor, cx| editor.apply_edits(path, edits, window, cx));
            if applied {
                return answer(true);
            }
        }
        if self.refuse_busy(window, cx) {
            return answer(false);
        }
        let core = self.workspace.read(cx).core().clone();
        self.run(
            move |buffers| refactor::apply(&core, &plan, buffers).map_err(|e| e.to_string()),
            move |this, result, window, cx| {
                answer(result.is_ok());
                match result {
                    Ok(applied) => this.announce(applied.renames, cx),
                    Err(message) => this.fail(message, window, cx),
                }
            },
            window,
            cx,
        );
    }

    /// Montre le plan, tout coché ; les fichiers sont lus hors du fil principal.
    pub fn preview(
        &mut self,
        plan: Plan,
        truncated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.answer = None;
        if plan.steps.is_empty() {
            self.close(window, cx);
            return self.notify(t("refactor.nothingToRename"), window, cx);
        }
        let open: Texts = plan
            .touched_paths()
            .into_iter()
            .filter_map(|path| {
                let text = buffers::open_text(&self.editor, &path, cx)?;
                Some((path, Some(text)))
            })
            .collect();
        let title = plan.title.clone().into();
        let reading = executor::spawn_blocking(move || {
            let mut texts = open;
            let lines = plan.previews(|path| {
                texts
                    .entry(path.to_path_buf())
                    .or_insert_with(|| std::fs::read_to_string(path).ok())
                    .clone()
            });
            (plan, lines, texts)
        });
        self.phase = Phase::Loading(title);
        self.ticket += 1;
        let ticket = self.ticket;
        self.focus.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let read = reading.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                let Ok((plan, lines, texts)) = read else {
                    return this.close(window, cx);
                };
                let mut preview = Preview {
                    checked: plan.all_keys(),
                    plan,
                    lines,
                    texts,
                    collapsed: HashSet::new(),
                    rows: Vec::new(),
                    truncated,
                };
                preview.flatten();
                this.phase = Phase::Preview(Box::new(preview));
                cx.notify();
            });
        })
        .detach();
    }

    /// Coche ou décoche des changements : tous décochés s'ils étaient tous cochés.
    fn toggle(&mut self, keys: Vec<Key>, cx: &mut Context<Self>) {
        let Phase::Preview(preview) = &mut self.phase else {
            return;
        };
        if keys.iter().all(|key| preview.checked.contains(key)) {
            for key in &keys {
                preview.checked.remove(key);
            }
        } else {
            preview.checked.extend(keys);
        }
        cx.notify();
    }

    fn fold(&mut self, step: usize, cx: &mut Context<Self>) {
        if let Phase::Preview(preview) = &mut self.phase {
            if !preview.collapsed.remove(&step) {
                preview.collapsed.insert(step);
            }
            preview.flatten();
            cx.notify();
        }
    }

    /// Applique les changements cochés.
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Preview(preview) = &self.phase else {
            return;
        };
        if self.busy || preview.checked.is_empty() {
            return;
        }
        let plan = preview.plan.select(&preview.checked);
        let edited: Texts = plan
            .steps
            .iter()
            .filter_map(|step| match step {
                FileEdit::Edit { path, .. } => {
                    Some((path.clone(), preview.texts.get(path).cloned().flatten()))
                }
                _ => None,
            })
            .collect();
        let core = self.workspace.read(cx).core().clone();
        let stale = t("native.refactor.stale").to_string();
        self.run(
            move |buffers| {
                let current = |path: &Path| {
                    let open = buffers.text(path);
                    open.or_else(|| std::fs::read_to_string(path).ok())
                };
                if !unchanged(&edited, current) {
                    return Err(stale);
                }
                refactor::apply(&core, &plan, buffers).map_err(|e| e.to_string())
            },
            Self::applied,
            window,
            cx,
        );
    }

    /// Réussite : la boîte se ferme et propose d'annuler. Échec : elle reste, rien n'a changé.
    fn applied(
        &mut self,
        result: Result<refactor::Applied, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(applied) => {
                if let Some(answer) = self.answer.take() {
                    answer.send(true);
                }
                self.announce(applied.renames, cx);
                self.close(window, cx);
                let message = t_with("refactor.applied", &[("title", &applied.title)]);
                let notice = Notification::success(message).action(|_, _, _| {
                    Button::new("annuler-refactoring")
                        .label(t("refactor.undo"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(UndoRefactor), cx);
                        })
                });
                window.push_notification(notice, cx);
            }
            Err(message) => self.fail(message, window, cx),
        }
        cx.notify();
    }

    /// Annule la dernière refactorisation appliquée.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.refuse_busy(window, cx) {
            return;
        }
        let core = self.workspace.read(cx).core().clone();
        self.run(
            move |buffers| refactor::undo(&core, buffers).map_err(|e| e.to_string()),
            |this, undone, window, cx| match undone {
                Ok(Some(undone)) => {
                    this.announce(undone.renames, cx);
                    let message = t_with("refactor.undone", &[("title", &undone.title)]);
                    this.notify(message, window, cx);
                }
                Ok(None) => this.notify(t("refactor.nothingToUndo"), window, cx),
                Err(message) => this.fail(message, window, cx),
            },
            window,
            cx,
        );
    }

    fn relative(&self, path: &Path, cx: &App) -> String {
        let root = self.workspace.read(cx).root();
        root.and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path)
            .slash()
    }

    fn step_label(&self, step: &FileEdit, cx: &App) -> SharedString {
        let rel = |path: &Path| self.relative(path, cx);
        match step {
            FileEdit::Edit { path, .. } => rel(path).into(),
            FileEdit::Create { path, .. } => t_with("refactor.ops.create", &[("path", &rel(path))]),
            FileEdit::Delete { path, .. } => t_with("refactor.ops.delete", &[("path", &rel(path))]),
            FileEdit::Rename { from, to, .. } => t_with(
                "refactor.ops.rename",
                &[("from", &rel(from)), ("to", &rel(to))],
            ),
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let Phase::Preview(preview) = &self.phase else {
            return None;
        };
        let row = *preview.rows.get(index)?;
        let theme = cx.theme();
        let (muted, removed, added) = (theme.muted_foreground, theme.danger, theme.success);
        let line = h_flex()
            .id(("changement", index))
            .w_full()
            .h(px(24.))
            .gap_2()
            .px_3()
            .overflow_hidden()
            .whitespace_nowrap();
        let checkbox = |keys: Vec<Key>, cx: &mut Context<Self>| {
            let checked = keys.iter().all(|key| preview.checked.contains(key));
            Checkbox::new(("retenu", index))
                .checked(checked)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(keys.clone(), cx)))
        };
        let line = match row {
            Row::File(i) => {
                let step = &preview.plan.steps[i];
                let chevron = match preview.collapsed.contains(&i) {
                    true => IconName::ChevronRight,
                    false => IconName::ChevronDown,
                };
                let count = preview.keys(i).len() as i64;
                line.child(checkbox(preview.keys(i), cx))
                    .child(
                        h_flex()
                            .id(("replier", index))
                            .gap_1()
                            .cursor_pointer()
                            .child(Icon::new(chevron).text_color(muted))
                            .child(self.step_label(step, cx))
                            .on_click(cx.listener(move |this, _, _, cx| this.fold(i, cx))),
                    )
                    .child(
                        div()
                            .text_color(muted)
                            .child(t_count("refactor.count", count, &[])),
                    )
            }
            Row::Edit(i, j) => {
                let shown = preview.lines.get(&i).and_then(|lines| lines.get(j));
                line.pl_8()
                    .child(checkbox(vec![Key::edit(i, j)], cx))
                    .children(shown.map(|shown| {
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(40.))
                                    .text_color(muted)
                                    .child(shown.line.to_string()),
                            )
                            .child(
                                div()
                                    .line_through()
                                    .text_color(removed)
                                    .child(shown.before.clone()),
                            )
                            .child(div().text_color(added).child(shown.after.clone()))
                    }))
            }
            Row::Operation(i) => line
                .child(checkbox(vec![Key::step(i)], cx))
                .child(self.step_label(&preview.plan.steps[i], cx)),
        };
        Some(line.into_any_element())
    }

    fn dialog(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let dialog = v_flex()
            .max_w_full()
            .gap_2()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_lg()
            .occlude();
        let close = Button::new("fermer-refactoring")
            .ghost()
            .xsmall()
            .icon(IconName::X)
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let header = |title: SharedString| h_flex().justify_between().child(title).child(close);
        match &self.phase {
            Phase::Closed => dialog,
            Phase::Naming(naming) => dialog
                .w(px(420.))
                .child(header(t("refactor.renameAction")))
                .child(Input::new(&naming.input))
                .child(div().text_color(muted).child(t("refactor.renameHint"))),
            Phase::Loading(title) => dialog
                .w(px(420.))
                .child(header(title.clone()))
                .child(div().text_color(muted).child(t("symbols.hint.searching"))),
            Phase::Preview(preview) => {
                let selected = preview.checked.len() as i64;
                dialog
                    .w(px(760.))
                    .h(px(480.))
                    .child(header(preview.plan.title.clone().into()))
                    .children(preview.plan.textual.then(|| {
                        div()
                            .text_color(warning)
                            .child(t("refactor.textualWarning"))
                    }))
                    .children(
                        preview
                            .truncated
                            .then(|| div().text_color(warning).child(t("refactor.truncated"))),
                    )
                    .child(
                        uniform_list(
                            "changements",
                            preview.rows.len(),
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                range.filter_map(|index| this.row(index, cx)).collect()
                            }),
                        )
                        .flex_1()
                        .min_h_0(),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().text_color(muted).child(t_count(
                                "refactor.selected",
                                selected,
                                &[],
                            )))
                            .child(
                                Button::new("abandonner-refactoring")
                                    .label(t("common.actions.cancel"))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.close(window, cx)),
                                    ),
                            )
                            .child(
                                Button::new("appliquer-refactoring")
                                    .primary()
                                    .label(t("refactor.apply"))
                                    .disabled(self.busy || selected == 0)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.apply(window, cx)),
                                    ),
                            ),
                    )
            }
        }
    }
}

impl Render for RefactorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.is_open() {
            return div().into_any_element();
        }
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
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &Apply, window, cx| this.apply(window, cx)))
            // Le champ du nom garde Échap pour lui : il faut le prendre avant.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close(window, cx);
            }))
            .child(self.dialog(cx))
            .into_any_element()
    }
}

/// Les fichiers édités sont-ils encore tels que dans l'aperçu ?
fn unchanged(edited: &Texts, current: impl Fn(&Path) -> Option<String>) -> bool {
    edited.iter().all(|(path, text)| current(path) == *text)
}

/// Mot (lettres, chiffres, `_`, `$`) qui touche l'octet `at`.
fn word_at(text: &str, at: usize) -> Option<String> {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let at = text.floor_char_boundary(at);
    let start = text[..at].rfind(|c| !is_ident(c)).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[at..]
        .find(|c| !is_ident(c))
        .map_or(text.len(), |i| at + i);
    (start < end).then(|| text[start..end].to_string())
}

/// Motifs des fichiers du même langage (TypeScript et JavaScript vont ensemble, C et C++ aussi) ;
/// vide : tout le projet.
fn same_language_globs(path: &Path) -> String {
    const FAMILIES: [&[&str]; 2] = [
        &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        &["c", "h", "cpp", "hpp", "cc", "hh", "cxx"],
    ];
    let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
        return String::new();
    };
    let globs = |extensions: &[&str]| {
        let globs: Vec<String> = extensions.iter().map(|e| format!("*.{e}")).collect();
        globs.join(", ")
    };
    match FAMILIES.iter().find(|family| family.contains(&extension)) {
        Some(family) => globs(family),
        None => globs(&[extension]),
    }
}
