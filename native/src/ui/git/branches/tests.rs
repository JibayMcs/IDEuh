//! Le menu dans la barre du panneau Modifications, sur de vrais dépôts temporaires.
#![cfg(unix)]

use std::path::Path;

use gpui::{Entity, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use ideuh_core::git::BranchInfo;

use super::{BranchMenu, Form, Row, rows};
use crate::ui::git::changes::tests::{
    Opened, accept, confirm, frame, git, open, press, repository, wait,
};

#[test]
fn branches_are_grouped_and_filtered() {
    let branch = |name: &str, remote| BranchInfo {
        name: name.into(),
        remote,
        current: false,
        upstream: None,
        ahead: 0,
        behind: 0,
        summary: String::new(),
        time: 0,
    };
    let all = [
        branch("main", false),
        branch("origin/Feat", true),
        branch("feat", false),
    ];
    assert_eq!(
        rows(&all, ""),
        [
            Row::Local,
            Row::Branch(0),
            Row::Branch(2),
            Row::Remote,
            Row::Branch(1)
        ]
    );
    assert_eq!(
        rows(&all, " FEAT "),
        [Row::Local, Row::Branch(2), Row::Remote, Row::Branch(1)]
    );
    assert_eq!(rows(&all, "rien"), [Row::Local, Row::None]);
}

/// Ouvre le menu et attend la liste.
fn menu(opened: &Opened, cx: &mut VisualTestContext) -> Entity<BranchMenu> {
    let button = opened.branches(cx);
    button.update_in(cx, |b, window, cx| b.toggle(true, window, cx));
    frame(cx);
    let menu = button.read_with(cx, |b, _| b.menu.as_ref().unwrap().0.clone());
    wait(cx, "branches", |cx| menu.read_with(cx, |m, _| m.loaded));
    menu
}

fn is_open(opened: &Opened, cx: &mut VisualTestContext) -> bool {
    let button = opened.branches(cx);
    button.read_with(cx, |b, _| b.menu.is_some())
}

/// Attend la fin de l'opération, et la branche courante voulue.
fn on_branch(opened: &Opened, name: &str, cx: &mut VisualTestContext) {
    wait(cx, name, |cx| {
        opened.git.read_with(cx, |g, _| {
            g.busy().is_none() && g.status().branch.as_deref() == Some(name)
        })
    });
}

fn commit(root: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(root.join(file), text).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", message]);
}

fn local_branches(root: &Path) -> Vec<String> {
    let out = git(root, &["branch", "--format=%(refname:short)"]);
    out.lines().map(String::from).collect()
}

#[gpui::test]
fn creates_renames_merges_and_deletes(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);

    // Créée au clavier, depuis la branche courante ; Échap referme d'abord le formulaire.
    let list = menu(&opened, cx);
    let create = |cx: &mut VisualTestContext| {
        list.update_in(cx, |m, window, cx| {
            m.start(Form::Create { from: None }, window, cx);
        });
        frame(cx);
    };
    create(cx);
    press(cx, "escape");
    assert!(list.read_with(cx, |m, _| m.form.is_none()));
    assert!(is_open(&opened, cx));
    create(cx);
    cx.simulate_input("feat");
    press(cx, "enter");
    on_branch(&opened, "feat", cx);
    assert!(!is_open(&opened, cx));

    // Renommée.
    let list = menu(&opened, cx);
    list.update_in(cx, |m, window, cx| {
        m.start(Form::Rename { old: "feat".into() }, window, cx);
        m.name
            .update(cx, |name, cx| name.set_value("feat/x", window, cx));
        m.submit(window, cx);
    });
    on_branch(&opened, "feat/x", cx);

    // Retour sur `main`, puis fusion.
    commit(&root, "b.txt", "b\n", "b");
    let list = menu(&opened, cx);
    list.update_in(cx, |m, window, cx| m.checkout("main", window, cx));
    on_branch(&opened, "main", cx);
    assert!(!root.join("b.txt").exists());
    let merge = |name: &str, cx: &mut VisualTestContext| {
        let name = name.to_string();
        opened
            .git
            .update_in(cx, |g, window, cx| g.merge(name, window, cx));
        confirm(cx);
    };
    merge("feat/x", cx);
    wait(cx, "fusion", |cx| {
        root.join("b.txt").exists() && opened.git.read_with(cx, |g, _| g.busy().is_none())
    });

    // Fusionnée, elle se supprime après une seule question.
    let delete = |name: &str, cx: &mut VisualTestContext| {
        let name = name.to_string();
        opened
            .git
            .update_in(cx, |g, window, cx| g.delete_branch(name, window, cx));
        accept(cx);
    };
    delete("feat/x", cx);
    wait(cx, "suppression", |_| local_branches(&root) == ["main"]);
    wait(cx, "fin", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
    });

    // Pas fusionnée : Git refuse, et il faut confirmer une seconde fois.
    git(&root, &["switch", "-q", "-c", "essai"]);
    commit(&root, "a.txt", "essai\n", "essai");
    git(&root, &["switch", "-q", "main"]);
    delete("essai", cx);
    wait(cx, "seconde question", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
            && cx.update(|window, cx| window.has_active_dialog(cx))
    });
    assert_eq!(local_branches(&root), ["essai", "main"]);

    // Refusée, la branche reste ; sa fusion laisse un conflit à résoudre.
    press(cx, "escape");
    commit(&root, "a.txt", "main\n", "main");
    merge("essai", cx);
    wait(cx, "conflit", |cx| {
        opened.git.read_with(cx, |g, _| {
            g.busy().is_none() && g.status().operation.as_deref() == Some("merge")
        })
    });
    git(&root, &["merge", "--abort"]);
    delete("essai", cx);
    wait(cx, "seconde question", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
            && cx.update(|window, cx| window.has_active_dialog(cx))
    });
    accept(cx);
    wait(cx, "suppression forcée", |_| {
        local_branches(&root) == ["main"]
    });
}

#[gpui::test]
fn a_remote_branch_is_followed(cx: &mut TestAppContext) {
    let elsewhere = tempfile::tempdir().unwrap();
    let source = elsewhere.path().join("source");
    repository(&source);
    git(&source, &["branch", "feat/loin"]);
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        let url = source.to_str().unwrap();
        git(root, &["remote", "add", "origin", url]);
        git(root, &["fetch", "-q"]);
    });
    let list = menu(&opened, cx);
    list.update_in(cx, |m, window, cx| {
        m.select("origin/feat/loin", cx);
        assert!(m.selected().unwrap().remote);
        m.checkout("origin/feat/loin", window, cx);
    });
    on_branch(&opened, "feat/loin", cx);
    let upstream = ["rev-parse", "--abbrev-ref", "@{upstream}"];
    assert_eq!(git(&root, &upstream), "origin/feat/loin");
}
