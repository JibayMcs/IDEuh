//! Le panneau dans une fenêtre sans affichage, sur de vrais dépôts temporaires et le `git` du
//! système. L'assistant qui rédige le message est un script.
#![cfg(unix)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Entity, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext,
    VisualTestContext,
};
use gpui_component::dock::BasePanel;
use gpui_component::{Root, WindowExt};
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::git_cli::Hunk;
use ideuh_core::git_model::draft::Draft;
use ideuh_core::git_model::messages::{GitOp, Refusal};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::repos::RepoRef;
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::{local_store, tabs};

use super::ChangesView;
use super::filter::Kept;
use crate::app::terminals::SessionShown;
use crate::app::{self, AppState, Status};
use crate::editor::EditorView;
use crate::ui;
use crate::ui::conversations::ConversationsView;
use crate::ui::conversations::mention::Mention;
use crate::ui::git::GitProject;
use crate::ui::git::branches::BranchButton;
use crate::ui::git::conflicts::tests::stopped_merge;
use crate::ui::git::focus::TaskTree;

/// Lance `git` et rend sa sortie, sans la configuration de l'utilisateur.
pub(in crate::ui::git) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?} : {error}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

fn identity(dir: &Path) {
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
        ("pull.rebase", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(dir, &["config", key, value]);
    }
}

/// Dépôt avec un commit : `a.txt`, dix lignes.
pub(in crate::ui::git) fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    identity(dir);
    std::fs::write(dir.join("a.txt"), lines(&[])).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "départ"]);
}

/// Lignes 1 à 10, certaines remplacées.
pub(in crate::ui::git) fn lines(changed: &[(usize, &str)]) -> String {
    let line = |n| match changed.iter().find(|(number, _)| *number == n) {
        Some((_, text)) => format!("{text}\n"),
        None => format!("{n}\n"),
    };
    (1..=10).map(line).collect()
}

pub(in crate::ui::git) struct Opened {
    pub view: Entity<ChangesView>,
    pub git: Entity<GitProject>,
    pub core: Core,
    _base: tempfile::TempDir,
}

/// Ouvre un projet que `prepare` remplit, et son panneau. `assistant` : script lancé à la place de
/// Claude.
pub(in crate::ui::git) fn open<'a>(
    cx: &'a mut TestAppContext,
    assistant: &str,
    prepare: impl FnOnce(&Path),
) -> (Opened, PathBuf, &'a mut VisualTestContext) {
    use std::os::unix::fs::PermissionsExt;
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();
    prepare(&root);
    let script = base.path().join("assistant");
    std::fs::write(&script, format!("#!/bin/sh\n{assistant}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut settings = Settings::default();
    // L'index écrirait son instantané dans le cache de l'utilisateur.
    settings.analysis.index = false;
    settings.claude.binary = script.slash();
    let paths = AppPaths::under(base.path());
    let (core, requests) = app::core(paths, SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| {
            state.set_settings_file(base.path().join("settings.toml"))
        });
        ui::init(&state, cx);
        state
    });
    let id = tabs::open_folder(&core, Some(&root)).unwrap();
    let start = Instant::now();
    let workspace = loop {
        cx.run_until_parked();
        let workspace = state.read_with(cx, |s, _| s.workspace(&id).cloned());
        if let Some(workspace) = workspace
            && workspace.read_with(cx, |w, _| *w.status() == Status::Ready)
        {
            break workspace;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "projet ouvert");
        std::thread::sleep(Duration::from_millis(10));
    };
    let slot = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let slot = slot.clone();
        move |window, cx| {
            let editor = cx.new(|cx| EditorView::new(workspace.clone(), window, cx));
            let view = cx.new(|cx| ChangesView::new(workspace, editor, window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let view: Entity<ChangesView> = slot.borrow_mut().take().unwrap();
    let git = view.read_with(cx, |v, _| v.git().clone());
    let opened = Opened {
        view,
        git,
        core,
        _base: base,
    };
    wait(cx, "état et brouillon lus", |cx| {
        opened.view.read_with(cx, |v, _| v.draft.is_some())
    });
    (opened, root, cx)
}

/// Fait tourner gpui, délais compris, jusqu'à ce que `check` soit vrai.
pub(in crate::ui::git) fn wait(
    cx: &mut VisualTestContext,
    what: &str,
    check: impl Fn(&mut VisualTestContext) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "attente : {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(50));
    }
}

/// Fin de l'opération en cours, état relu compris.
pub(in crate::ui::git) fn idle(cx: &mut VisualTestContext, git: &Entity<GitProject>, before: u64) {
    wait(cx, "opération", |cx| {
        git.read_with(cx, |g, _| g.busy().is_none() && g.revision() > before)
    });
}

pub(in crate::ui::git) fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    frame(cx);
}

pub(in crate::ui::git) fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Répond oui à une question dont l'action ne perd rien : Entrée suffit.
pub(in crate::ui::git) fn confirm(cx: &mut VisualTestContext) {
    frame(cx);
    frame(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    press(cx, "enter");
}

/// Répond oui à la question affichée : le premier bouton, choisi par Entrée, annule.
pub(in crate::ui::git) fn accept(cx: &mut VisualTestContext) {
    frame(cx);
    frame(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    press(cx, "tab");
    press(cx, "enter");
}

impl Opened {
    pub fn branches(&self, cx: &mut VisualTestContext) -> Entity<BranchButton> {
        self.view.read_with(cx, |v, _| v.branches.clone())
    }

    pub fn editor(&self, cx: &mut VisualTestContext) -> Entity<EditorView> {
        self.view.read_with(cx, |v, _| v.editor.clone())
    }

    pub fn revision(&self, cx: &mut VisualTestContext) -> u64 {
        self.git.read_with(cx, |g, _| g.revision())
    }

    /// Ouvre un fichier dans l'éditeur et remplace son texte, sans l'enregistrer.
    pub fn edit(&self, file: &Path, text: &str, cx: &mut VisualTestContext) {
        let editor = self.editor(cx);
        editor.update_in(cx, |e, window, cx| {
            e.open_at(file.to_path_buf(), None, window, cx);
        });
        wait(cx, "fichier ouvert", |cx| {
            editor.read_with(cx, |e, _| e.state(file).is_some())
        });
        editor.update_in(cx, |e, window, cx| e.replace_text(file, text, window, cx));
        wait(cx, "tampon modifié", |cx| {
            editor.read_with(cx, |e, _| e.is_dirty(file))
        });
    }

    /// Chemins relatifs des modifications affichées.
    fn changes(&self, cx: &mut VisualTestContext) -> Vec<String> {
        self.git.read_with(cx, |g, _| {
            g.changes().iter().map(|c| c.rel_path.clone()).collect()
        })
    }

    /// Lance une action et attend la fin de l'opération Git.
    fn act(
        &self,
        cx: &mut VisualTestContext,
        action: impl FnOnce(&mut ChangesView, &mut gpui::Window, &mut gpui::Context<ChangesView>),
    ) {
        let before = self.revision(cx);
        self.view.update_in(cx, action);
        idle(cx, &self.git, before);
    }

    fn write_message(&self, cx: &mut VisualTestContext, text: &str) {
        self.view.update_in(cx, |v, window, cx| {
            v.message.focus_handle(cx).focus(window, cx);
        });
        frame(cx);
        cx.simulate_input(text);
    }

    fn message(&self, cx: &mut VisualTestContext) -> String {
        self.view
            .read_with(cx, |v, cx| v.message.read(cx).value().to_string())
    }
}

#[gpui::test]
fn commits_what_is_checked_and_amends(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux"), (8, "huit")])).unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
    });
    let (view, project) = (&opened.view, &opened.git);
    assert_eq!(opened.changes(cx), ["a.txt", "b.txt"]);
    let (a, b) = (root.join("a.txt").slash(), root.join("b.txt").slash());

    // Tout décocher, puis tout cocher ; ensuite `b.txt` seul reste de côté.
    view.update(cx, |v, cx| v.toggle_all(cx));
    assert!(!view.read_with(cx, |v, _| v.is_checked(&a) || v.is_checked(&b)));
    view.update(cx, |v, cx| v.toggle_all(cx));
    view.update(cx, |v, cx| v.set_checked(&b, false, cx));

    // Le brouillon est gardé, au format de la version Tauri.
    opened.write_message(cx, "deuxième");
    wait(cx, "brouillon enregistré", |_| {
        let saved = Draft::load(&opened.core, &root.slash()).unwrap();
        saved.message == "deuxième" && !saved.is_checked(&b)
    });

    // Un bloc écarté reste dans le dossier de travail.
    let hunk = Hunk {
        old_start: 8,
        old_lines: 1,
        new_start: 8,
        new_lines: 1,
    };
    view.update(cx, |v, cx| v.toggle_hunk(&a, hunk, cx));
    let before = opened.revision(cx);
    cx.simulate_keystrokes("ctrl-enter");
    idle(cx, project, before);
    wait(cx, "message vidé", |cx| opened.message(cx).is_empty());
    assert_eq!(git(&root, &["log", "--format=%s"]), "deuxième\ndépart");
    assert_eq!(
        git(&root, &["show", "HEAD:a.txt"]) + "\n",
        lines(&[(2, "deux")])
    );
    assert_eq!(opened.changes(cx), ["a.txt", "b.txt"]);
    assert!(!view.read_with(cx, |v, _| v.is_checked(&b)));

    // Amend : le dernier message est repris, le reste de `a.txt` rejoint le commit.
    view.update_in(cx, |v, window, cx| v.set_amend(true, window, cx));
    wait(cx, "dernier message", |cx| opened.message(cx) == "deuxième");
    opened.act(cx, |v, window, cx| v.commit(false, window, cx));
    assert_eq!(git(&root, &["log", "--format=%s"]), "deuxième\ndépart");
    assert_eq!(opened.changes(cx), ["b.txt"]);

    // Sans rien de coché, rien ne part.
    wait(cx, "brouillon vidé", |cx| opened.message(cx).is_empty());
    opened.write_message(cx, "vide");
    assert!(!view.update(cx, |v, cx| v.can_commit(cx)));
    view.update_in(cx, |v, window, cx| v.commit(false, window, cx));
    assert!(project.read_with(cx, |g, _| g.busy().is_none()));
}

#[gpui::test]
fn follows_the_disk_and_undoes_changes(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);
    let view = &opened.view;
    let file = root.join("a.txt");
    let path = file.slash();
    assert!(opened.changes(cx).is_empty());

    // Modification faite ailleurs : la surveillance du cœur la signale.
    std::fs::write(&file, lines(&[(2, "deux"), (8, "huit")])).unwrap();
    wait(cx, "modification vue", |cx| opened.changes(cx) == ["a.txt"]);

    // Un seul bloc annulé, après confirmation.
    let hunk = Hunk {
        old_start: 8,
        old_lines: 1,
        new_start: 8,
        new_lines: 1,
    };
    view.update_in(cx, |v, window, cx| v.revert_hunk(&path, hunk, window, cx));
    accept(cx);
    wait(cx, "bloc annulé", |_| {
        std::fs::read_to_string(&file).unwrap() == lines(&[(2, "deux")])
    });

    // Puis le fichier : Entrée seule garde les modifications.
    wait(cx, "file libre", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
    });
    view.update_in(cx, |v, window, cx| v.rollback(&path, window, cx));
    frame(cx);
    frame(cx);
    press(cx, "enter");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        lines(&[(2, "deux")])
    );
    view.update_in(cx, |v, window, cx| v.rollback(&path, window, cx));
    accept(cx);
    wait(cx, "fichier rétabli", |cx| opened.changes(cx).is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), lines(&[]));

    // Ignorer un nouveau fichier ne laisse que le `.gitignore`.
    std::fs::write(root.join("journal.log"), "x").unwrap();
    wait(cx, "nouveau fichier", |cx| {
        opened.changes(cx) == ["journal.log"]
    });
    let log = root.join("journal.log").slash();
    view.update_in(cx, |v, window, cx| v.ignore(&log, false, window, cx));
    wait(cx, "ignoré", |cx| opened.changes(cx) == [".gitignore"]);
}

#[gpui::test]
fn rollback_refuses_a_file_with_unsaved_text(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);
    let file = root.join("a.txt");
    let path = file.slash();
    std::fs::write(&file, lines(&[(2, "deux")])).unwrap();
    wait(cx, "modification vue", |cx| opened.changes(cx) == ["a.txt"]);

    // Une ligne ajoutée dans l'éditeur, sans enregistrer : le texte n'est pas sur le disque.
    opened.edit(&file, &lines(&[(1, "nouveau"), (2, "deux")]), cx);

    // L'annulation est refusée : aucune question, et le fichier garde sa version.
    opened
        .view
        .update_in(cx, |v, window, cx| v.rollback(&path, window, cx));
    frame(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        lines(&[(2, "deux")])
    );
}

#[gpui::test]
fn rollback_refuses_a_renamed_file_with_unsaved_text(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);
    let file = root.join("a.txt");
    opened.edit(&file, "pas enregistré\n", cx);
    git(&root, &["mv", "a.txt", "c.txt"]);
    let renamed = |cx: &mut VisualTestContext| {
        opened.git.read_with(cx, |g, _| {
            let change = g.changes().iter().find(|c| c.old_path.is_some());
            change.map(|c| c.path.clone())
        })
    };
    wait(cx, "renommage vu", |cx| renamed(cx).is_some());
    let renamed = renamed(cx).unwrap();
    // Le texte est encore sous l'ancien nom, que l'annulation rétablirait.
    let editor = opened.editor(cx);
    assert!(editor.read_with(cx, |e, _| e.is_dirty(&file)));
    opened
        .view
        .update_in(cx, |v, window, cx| v.rollback(&renamed, window, cx));
    frame(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(root.join("c.txt").exists());
}

#[gpui::test]
fn no_commit_during_an_operation(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", stopped_merge);
    let view = &opened.view;
    let a = root.join("a.txt").slash();
    opened.write_message(cx, "fusion");

    // En conflit : décoché, sans que le brouillon enregistré ne le retienne.
    assert!(!view.read_with(cx, |v, _| v.is_checked(&a)));
    assert_eq!(view.update(cx, |v, cx| v.checked_count(cx)), (0, 0));
    wait(cx, "brouillon enregistré", |_| {
        let saved = Draft::load(&opened.core, &root.slash()).unwrap();
        saved.message == "fusion" && saved.is_checked(&a)
    });

    // Ni commit ni push, même au clavier ; la raison est affichée.
    let blocked = view.update(cx, |v, cx| v.blocked(cx));
    assert_eq!(blocked, Some(Refusal::OperationPending));
    assert!(!view.update(cx, |v, cx| v.can_commit(cx)));
    let head = git(&root, &["rev-parse", "HEAD"]);
    let refusals =
        |cx: &mut VisualTestContext| cx.update(|window, cx| window.notifications(cx).len());
    let before = refusals(cx);
    cx.simulate_keystrokes("ctrl-enter ctrl-shift-enter");
    assert_eq!(refusals(cx), before + 2, "le refus au clavier est dit");
    for push in [false, true] {
        view.update_in(cx, |v, window, cx| v.commit(push, window, cx));
        assert!(opened.git.read_with(cx, |g, _| g.busy().is_none()));
    }
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);

    // Changer de volet ne perd pas le message ; la fin de l'opération non plus.
    for active in [false, true] {
        view.update_in(cx, |v, window, cx| v.set_active(active, window, cx));
        frame(cx);
    }
    assert_eq!(opened.message(cx), "fusion");
    git(&root, &["merge", "--abort"]);
    wait(cx, "fusion abandonnée", |cx| {
        view.update(cx, |v, cx| v.blocked(cx).is_none())
    });
    assert_eq!(opened.message(cx), "fusion");
    assert!(view.read_with(cx, |v, _| v.is_checked(&a)));
}

/// Une mise de côté réappliquée laisse un conflit sans opération en cours.
#[gpui::test]
fn a_checked_conflict_prevents_the_commit(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "de côté")])).unwrap();
        git(root, &["stash", "push", "-q"]);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux")])).unwrap();
        git(root, &["commit", "-q", "-am", "deux"]);
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
        let pop = Command::new("git")
            .current_dir(root)
            .args(["stash", "pop", "-q"])
            .output()
            .unwrap();
        assert!(!pop.status.success(), "la mise de côté est en conflit");
    });
    let view = &opened.view;
    let (a, b) = (root.join("a.txt").slash(), root.join("b.txt").slash());
    let checked = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| (v.is_checked(&a), v.is_checked(&b)))
    };
    let blocked = |cx: &mut VisualTestContext| view.update(cx, |v, cx| v.blocked(cx));
    opened.write_message(cx, "b seul");
    assert_eq!((checked(cx), blocked(cx)), ((false, true), None));

    // « Tout » n'y touche pas ; coché à la main, il bloque.
    view.update(cx, |v, cx| v.toggle_all(cx));
    assert_eq!(checked(cx), (false, false));
    view.update(cx, |v, cx| v.toggle_all(cx));
    assert_eq!(checked(cx), (false, true));
    view.update(cx, |v, cx| v.set_checked(&a, true, cx));
    assert_eq!(blocked(cx), Some(Refusal::Conflicted));
    assert!(!view.update(cx, |v, cx| v.can_commit(cx)));
    view.update(cx, |v, cx| v.set_checked(&a, false, cx));
    opened.act(cx, |v, window, cx| v.commit(false, window, cx));
    assert_eq!(
        git(&root, &["show", "--format=", "--name-only", "HEAD"]),
        "b.txt"
    );
}

#[gpui::test]
fn unsaved_text_is_announced_before_a_checkout(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        git(root, &["branch", "autre"]);
    });
    opened.edit(&root.join("a.txt"), "pas enregistré\n", cx);
    let branch = || git(&root, &["branch", "--show-current"]);
    let switch = |cx: &mut VisualTestContext| {
        opened.git.update_in(cx, |g, window, cx| {
            assert!(g.unsaved_warning(cx).unwrap().contains("a.txt"));
            g.checkout("autre".into(), false, window, cx);
        });
    };
    switch(cx);
    frame(cx);
    frame(cx);
    press(cx, "enter");
    assert!(opened.git.read_with(cx, |g, _| g.busy().is_none()));
    assert_eq!(branch(), "main");

    let before = opened.revision(cx);
    switch(cx);
    accept(cx);
    idle(cx, &opened.git, before);
    assert_eq!(branch(), "autre");
}

/// Une récupération en arrière-plan qui dure ne fait rien refuser.
#[gpui::test]
fn a_slow_background_fetch_does_not_block_the_user(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let elsewhere = tempfile::tempdir().unwrap();
    let at = |name: &str| elsewhere.path().join(name);
    let script = format!(
        "#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\nexec git upload-pack \"$@\"\n",
        at("parti").slash(),
        at("suite").slash()
    );
    std::fs::write(at("lent"), script).unwrap();
    std::fs::set_permissions(at("lent"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        git(
            elsewhere.path(),
            &["init", "-q", "--bare", "-b", "main", "r.git"],
        );
        git(root, &["remote", "add", "origin", &at("r.git").slash()]);
        git(root, &["push", "-q", "-u", "origin", "main"]);
        git(
            root,
            &["config", "remote.origin.uploadpack", &at("lent").slash()],
        );
        std::fs::write(root.join("a.txt"), lines(&[(1, "un")])).unwrap();
    });
    let project = &opened.git;
    project.update(cx, |g, cx| g.fetch_in_background(cx));
    wait(cx, "récupération commencée", |_| at("parti").exists());
    assert!(project.read_with(cx, |g, _| g.busy().is_none()));

    // Un commit passe tout de suite ; un pull attend son tour au lieu d'être refusé.
    opened.write_message(cx, "pendant");
    opened.act(cx, |v, window, cx| v.commit(false, window, cx));
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "pendant");
    let before = opened.revision(cx);
    opened
        .view
        .update_in(cx, |v, window, cx| v.pull(window, cx));
    assert_eq!(project.read_with(cx, |g, _| g.busy()), Some(GitOp::Pull));
    std::fs::write(at("suite"), "").unwrap();
    idle(cx, project, before);
    wait(cx, "récupération finie", |cx| {
        project.read_with(cx, |g, _| {
            g.last_fetch().is_some_and(|last| last.error.is_none())
        })
    });
}

#[gpui::test]
fn publishes_fetches_and_pulls(cx: &mut TestAppContext) {
    let elsewhere = tempfile::tempdir().unwrap();
    let (remote, other) = (
        elsewhere.path().join("r.git"),
        elsewhere.path().join("autre"),
    );
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(1, "un")])).unwrap();
        git(
            elsewhere.path(),
            &["init", "-q", "--bare", "-b", "main", "r.git"],
        );
        git(root, &["remote", "add", "origin", &remote.slash()]);
    });
    let project = &opened.git;
    let gap = |cx: &mut VisualTestContext| {
        project.read_with(cx, |g, _| (g.status().ahead, g.status().behind))
    };

    // Commit et push : la branche est publiée et suivie.
    opened.write_message(cx, "publié");
    opened
        .view
        .update_in(cx, |v, window, cx| v.commit(true, window, cx));
    wait(cx, "publication", |cx| {
        // Du commit à la fin du push, aucune autre opération ne peut passer.
        let busy = project.read_with(cx, |g, _| g.busy().is_some());
        let refs = git(&remote, &["for-each-ref", "refs/heads/main"]);
        assert!(busy || !refs.is_empty());
        project.read_with(cx, |g, _| {
            g.busy().is_none() && g.status().upstream.as_deref() == Some("origin/main")
        })
    });
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s", "main"]),
        "publié"
    );

    // Un commit poussé d'ailleurs : vu par la récupération en arrière-plan, puis tiré.
    git(elsewhere.path(), &["clone", "-q", "r.git", "autre"]);
    identity(&other);
    for (name, key) in [("c.txt", "arrière-plan"), ("d.txt", "fetch")] {
        std::fs::write(other.join(name), "x\n").unwrap();
        git(&other, &["add", "."]);
        git(&other, &["commit", "-q", "-m", key]);
        git(&other, &["push", "-q"]);
        if key == "fetch" {
            opened.act(cx, |v, window, cx| v.fetch(window, cx));
        } else {
            project.update(cx, |g, cx| g.fetch_in_background(cx));
        }
        // La surveillance voit la branche distante avancer avant la fin de la commande, qui seule
        // note la récupération.
        wait(cx, key, |cx| {
            gap(cx) == (0, 1) && project.read_with(cx, |g, _| g.last_fetch().is_some())
        });
        assert!(project.read_with(cx, |g, _| g.last_fetch().unwrap().error.is_none()));
        opened.act(cx, |v, window, cx| v.pull(window, cx));
        wait(cx, "à jour", |cx| gap(cx) == (0, 0));
        assert!(root.join(name).exists());
    }
}

#[gpui::test]
fn stashes_and_brings_back(cx: &mut TestAppContext) {
    let changed = lines(&[(3, "trois")]);
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), &changed).unwrap();
        std::fs::write(root.join("neuf.txt"), "neuf\n").unwrap();
    });
    let file = root.join("a.txt");
    opened
        .view
        .update_in(cx, |v, window, cx| v.toggle_stash(window, cx));
    let stash = opened.view.read_with(cx, |v, _| v.stash.clone().unwrap());
    let listed = |cx: &mut VisualTestContext| stash.read_with(cx, |s, _| s.list.len());

    // Nouveaux fichiers compris, avec sa description.
    stash.update_in(cx, |s, window, cx| {
        s.message
            .update(cx, |m, cx| m.set_value("essai", window, cx));
        s.push(window, cx);
    });
    wait(cx, "mise de côté", |cx| {
        listed(cx) == 1 && opened.changes(cx).is_empty()
    });
    assert!(!root.join("neuf.txt").exists());
    assert_eq!(
        stash.read_with(cx, |s, _| s.list[0].message.clone()),
        "On main: essai"
    );

    // Appliquée, elle reste dans la liste ; supprimée, seulement après confirmation.
    stash.update_in(cx, |s, window, cx| s.act(0, GitOp::StashApply, window, cx));
    wait(cx, "appliquée", |cx| opened.changes(cx).len() == 2);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);
    assert_eq!(listed(cx), 1);
    stash.update_in(cx, |s, window, cx| s.act(0, GitOp::StashDrop, window, cx));
    assert_eq!(git(&root, &["stash", "list"]).lines().count(), 1);

    // La pile change pendant la question : la nouvelle venue n'est pas supprimée à sa place.
    git(&root, &["stash", "push", "-q", "-m", "ailleurs"]);
    let before = opened.revision(cx);
    accept(cx);
    idle(cx, &opened.git, before);
    assert_eq!(git(&root, &["stash", "list"]).lines().count(), 2);
    wait(cx, "liste à jour", |cx| listed(cx) == 2);

    // Réappliquée et retirée.
    stash.update_in(cx, |s, window, cx| s.act(0, GitOp::StashPop, window, cx));
    wait(cx, "retirée", |cx| listed(cx) == 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);
}

#[gpui::test]
fn the_assistant_writes_the_message_and_can_be_stopped(cx: &mut TestAppContext) {
    // La première rédaction répond ; les suivantes durent, et disent quand elles ont commencé.
    let script = "cat >/dev/null\nif [ -e \"$0.vu\" ]; then touch \"$0.long\"; exec sleep 60; fi\n\
        touch \"$0.vu\"\necho 'Titre rédigé'";
    let (opened, _, cx) = open(cx, script, |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(1, "un")])).unwrap();
    });
    let view = &opened.view;
    view.update_in(cx, |v, window, cx| v.generate(window, cx));
    assert!(!view.update(cx, |v, cx| v.can_commit(cx)));
    wait(cx, "message rédigé", |cx| {
        opened.message(cx) == "Titre rédigé"
    });
    assert!(view.update(cx, |v, cx| v.can_commit(cx)));

    let started = opened._base.path().join("assistant.long");
    view.update_in(cx, |v, window, cx| v.generate(window, cx));
    wait(cx, "seconde rédaction", |_| started.exists());
    view.update_in(cx, |v, window, cx| v.cancel_generation(window, cx));
    assert!(view.read_with(cx, |v, _| v.generating.is_none()));
    assert_eq!(opened.message(cx), "Titre rédigé");
}

#[gpui::test]
fn each_repository_has_its_state_and_its_draft(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        for name in ["api", "front"] {
            repository(&root.join(name));
            std::fs::write(root.join(name).join(name), "x").unwrap();
        }
    });
    let project = &opened.git;
    assert_eq!(opened.changes(cx), ["api"]);
    opened.write_message(cx, "pour api");

    let select = |repo: &str, cx: &mut VisualTestContext| {
        project.update(cx, |g, cx| g.select(repo, cx));
        wait(cx, repo, |cx| {
            opened.changes(cx) == [repo] && opened.view.read_with(cx, |v, _| v.draft.is_some())
        });
    };
    select("front", cx);
    assert_eq!(opened.message(cx), "");
    wait(cx, "choix gardé", |_| {
        let saved = local_store::active_repo(&opened.core, &root.slash()).unwrap();
        saved.as_deref() == Some("front")
    });
    select("api", cx);
    assert_eq!(opened.message(cx), "pour api");
}

/// Le filtre ne montre que les fichiers de la conversation active ; ce qu'il masque reste coché, et
/// compté.
#[gpui::test]
fn the_filter_shows_the_files_of_the_conversation(cx: &mut TestAppContext) {
    const ID: &str = "bbbbbbbb-0000-4000-8000-000000000001";
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux")])).unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
        let dir = root.join(".ideuh/conversations");
        std::fs::create_dir_all(&dir).unwrap();
        let session = format!(
            r#"{{"id":"{ID}","title":"Revue","createdAt":"2026-01-08T00:00:00Z","engine":"claude"}}"#
        );
        let index = format!(r#"{{"version":1,"sessions":[{session}]}}"#);
        std::fs::write(dir.join("index.json"), index).unwrap();
        std::fs::write(root.join(".git/info/exclude"), ".ideuh\n").unwrap();
    });
    let view = opened.view.clone();
    let workspace = view.read_with(cx, |v, _| v.workspace.clone());
    let conversations = cx.update(|window, cx| {
        let workspace = workspace.clone();
        cx.new(|cx| ConversationsView::new(workspace, window, cx))
    });
    view.update(cx, |v, cx| v.set_conversations(&conversations, cx));
    let shown = |cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| {
            let changes = v.git.read(cx).changes();
            let shown = v.shown(cx).into_iter();
            shown
                .map(|i| changes[i].rel_path.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(shown(cx), ["a.txt", "b.txt"]);

    // Sans conversation active, rien n'est filtré ; le choix est retenu.
    view.update(cx, |v, cx| v.toggle_filter(cx));
    assert_eq!(shown(cx), ["a.txt", "b.txt"]);
    wait(cx, "filtre enregistré", |_| {
        local_store::changes_filter(&opened.core).unwrap() == Some(true)
    });

    workspace.update(cx, |_, cx| {
        cx.emit(SessionShown {
            session: ID.into(),
            title: "Revue".into(),
        })
    });
    // Son transcript n'existe pas : elle n'a rien modifié.
    wait(cx, "fichiers lus", |cx| {
        shown(cx).is_empty() && view.update(cx, |v, cx| matches!(v.kept(cx), Kept::Only(_)))
    });
    let title = view.update(cx, |v, cx| v.filter_title(cx));
    assert_eq!(title.as_deref(), Some("Revue"));
    conversations.update(cx, |v, cx| {
        v.set_files(ID, &[&root.join("a.txt").slash()], cx)
    });
    assert_eq!(shown(cx), ["a.txt"]);
    frame(cx);
    assert_eq!(view.update(cx, |v, cx| v.checked_count(cx)), (1, 1));

    // La case du haut ne touche que ce qui est affiché.
    view.update(cx, |v, cx| v.toggle_all(cx));
    assert_eq!(view.update(cx, |v, cx| v.checked_count(cx)), (0, 1));
    view.update(cx, |v, cx| v.toggle_filter(cx));
    assert_eq!(shown(cx), ["a.txt", "b.txt"]);
    assert_eq!(view.update(cx, |v, cx| v.checked_count(cx)), (1, 0));
}

/// Ce que l'éditeur envoie à Claude : ses lignes sélectionnées, ou tout le fichier.
#[gpui::test]
fn the_editor_mentions_its_selection(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);
    let path = root.join("a.txt");
    let editor = opened.editor(cx);
    editor.update_in(cx, |e, window, cx| {
        e.open_at(path.clone(), None, window, cx)
    });
    wait(cx, "fichier ouvert", |cx| {
        editor.read_with(cx, |e, _| e.active_state().is_some())
    });
    let sent: Rc<RefCell<Vec<Mention>>> = Rc::default();
    let workspace = opened.view.read_with(cx, |v, _| v.workspace.clone());
    let _subscription = cx.update(|_, cx| {
        let sent = sent.clone();
        cx.subscribe(&workspace, move |_, mention: &Mention, _| {
            sent.borrow_mut().push(mention.clone())
        })
    });
    editor.update(cx, |e, cx| e.send_selection(cx));
    let state = editor.read_with(cx, |e, _| e.active_state().cloned().unwrap());
    // « 2 » à « 3 », jusqu'au début de la ligne suivante.
    state.update(cx, |state, cx| state.set_selected_range(2..6, cx));
    editor.update(cx, |e, cx| e.send_selection(cx));
    editor.update(cx, |e, cx| e.send_file(cx));
    let lines = Mention {
        path: path.clone(),
        lines: Some((2, 3)),
    };
    let file = || Mention::file(&path);
    assert_eq!(sent.take(), [file(), lines, file()]);
}

const WORKTREE: &str = ".ideuh/worktrees/essai";

/// Projet dont une tâche a un worktree, que les vues suivent ; rend le dossier du worktree.
fn open_followed(
    cx: &mut TestAppContext,
    prepare: impl FnOnce(&Path),
) -> (Opened, PathBuf, String, &mut VisualTestContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join(".git/info/exclude"), ".ideuh/\n").unwrap();
        git(
            root,
            &["worktree", "add", "-q", "-b", "agent/essai", WORKTREE],
        );
        prepare(root);
    });
    let tree = root.join(WORKTREE).slash();
    follow(&opened, &tree, cx);
    (opened, root, tree, cx)
}

/// Suit la tâche du worktree `tree`.
fn follow(opened: &Opened, tree: &str, cx: &mut VisualTestContext) {
    let task = TaskTree {
        task: "t1".into(),
        title: "Essai".into(),
        branch: "agent/essai".into(),
        tree: RepoRef {
            id: String::new(),
            dir: tree.into(),
            branch: Some("agent/essai".into()),
        },
    };
    opened.git.update(cx, |g, cx| {
        g.set_tasks(vec![task], cx);
        assert!(g.focus_task(Some("t1"), cx));
    });
    shows(opened, tree, cx);
}

/// Attend que les vues, brouillon compris, portent sur `dir`.
fn shows(opened: &Opened, dir: &str, cx: &mut VisualTestContext) {
    wait(cx, dir, |cx| {
        opened
            .git
            .read_with(cx, |g, _| g.is_read() && g.dir() == Some(dir))
            && opened
                .view
                .read_with(cx, |v, _| v.draft.as_ref().is_some_and(|d| d.root() == dir))
    });
}

/// Une question acceptée après un changement de dossier ne lance rien, et le dit.
#[gpui::test]
fn a_confirmed_action_never_runs_in_another_folder(cx: &mut TestAppContext) {
    type Ask = fn(&mut ChangesView, &str, &mut gpui::Window, &mut gpui::Context<ChangesView>);
    let actions: [(&str, Ask); 8] = [
        ("fusion", |v, _, window, cx| {
            v.git
                .update(cx, |g, cx| g.merge("autre".into(), window, cx));
        }),
        ("suppression de branche", |v, _, window, cx| {
            v.git
                .update(cx, |g, cx| g.delete_branch("vide".into(), window, cx));
        }),
        ("suppression de tag", |v, _, window, cx| {
            v.git
                .update(cx, |g, cx| g.delete_tag("v1".into(), window, cx));
        }),
        ("revert", |v, _, window, cx| {
            v.git
                .update(cx, |g, cx| g.revert("HEAD".into(), "départ", window, cx));
        }),
        ("cherry-pick", |v, _, window, cx| {
            v.git
                .update(cx, |g, cx| g.cherry_pick("autre".into(), "x", window, cx));
        }),
        ("push forcé", |v, _, window, cx| v.push(true, window, cx)),
        ("annulation", |v, path, window, cx| {
            v.rollback(path, window, cx);
        }),
        ("bloc", |v, path, window, cx| {
            let hunk = Hunk {
                old_start: 2,
                old_lines: 1,
                new_start: 2,
                new_lines: 1,
            };
            v.revert_hunk(path, hunk, window, cx);
        }),
    ];
    let (opened, root, tree, cx) = open_followed(cx, |root| {
        git(root, &["branch", "vide"]);
        git(root, &["tag", "v1"]);
        git(root, &["checkout", "-q", "-b", "autre"]);
        std::fs::write(root.join("autre.txt"), "x\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "autre"]);
        git(root, &["checkout", "-q", "main"]);
        let changed = lines(&[(2, "deux")]);
        std::fs::write(root.join(WORKTREE).join("a.txt"), changed).unwrap();
    });
    let state = || {
        let refs = git(&root, &["for-each-ref"]);
        let status = |dir: &Path| git(dir, &["status", "--porcelain"]);
        (refs, status(&root), status(Path::new(&tree)))
    };
    let before = state();
    let file = Path::new(&tree).join("a.txt").slash();
    let notes = |cx: &mut VisualTestContext| cx.update(|w, cx| w.notifications(cx).len());
    for (name, ask) in actions {
        let told = notes(cx);
        opened
            .view
            .update_in(cx, |v, window, cx| ask(v, &file, window, cx));
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "{name}"
        );
        // La tâche disparaît pendant la question : retour au projet.
        opened.git.update(cx, |g, cx| g.set_tasks(Vec::new(), cx));
        shows(&opened, &root.slash(), cx);
        // Une action qui ne perd rien se confirme par Entrée seule.
        if ["fusion", "revert", "cherry-pick"].contains(&name) {
            confirm(cx);
        } else {
            accept(cx);
        }
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "{name}"
        );
        assert!(
            opened.git.read_with(cx, |g, _| g.busy().is_none()),
            "{name}"
        );
        assert_eq!(state(), before, "{name}");
        assert_eq!(notes(cx), told + 1, "{name}");
        follow(&opened, &tree, cx);
    }
}

/// Le push qui suit un commit part du dossier du commit, même si la tâche suivie disparaît entre
/// les deux.
#[gpui::test]
fn a_chained_push_stays_in_the_folder_of_the_commit(cx: &mut TestAppContext) {
    let elsewhere = tempfile::tempdir().unwrap();
    let remote = elsewhere.path().join("r.git");
    let (opened, root, tree, cx) = open_followed(cx, |root| {
        git(
            elsewhere.path(),
            &["init", "-q", "--bare", "-b", "main", "r.git"],
        );
        git(root, &["remote", "add", "origin", &remote.slash()]);
        let changed = lines(&[(2, "deux")]);
        std::fs::write(root.join(WORKTREE).join("a.txt"), changed).unwrap();
    });
    wait(cx, "modification lue", |cx| opened.changes(cx) == ["a.txt"]);
    opened.write_message(cx, "de la tâche");
    opened
        .view
        .update_in(cx, |v, window, cx| v.commit(true, window, cx));
    opened.git.update(cx, |g, cx| {
        assert_eq!(g.busy(), Some(GitOp::Commit));
        g.set_tasks(Vec::new(), cx);
    });
    wait(cx, "commit et push", |cx| {
        opened.git.read_with(cx, |g, _| g.is_settled())
    });
    shows(&opened, &root.slash(), cx);
    assert_eq!(
        git(&remote, &["for-each-ref", "--format=%(refname) %(subject)"]),
        "refs/heads/agent/essai de la tâche"
    );
    assert_eq!(git(&root, &["log", "--format=%s", "main"]), "départ");
    assert_eq!(git(Path::new(&tree), &["status", "--porcelain"]), "");
}
