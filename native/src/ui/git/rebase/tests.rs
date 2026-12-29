use std::path::Path;

use gpui::{AppContext, Entity, Focusable, ParentElement, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use ideuh_core::git_rebase::Action;
use ideuh_core::platform::Slash;

use super::RebaseView;
use crate::ui::git::changes::tests::{
    Opened, accept, frame, git, lines, open, press, repository, wait,
};
use crate::ui::git::conflicts::ask_abort;

fn shown(opened: &Opened, root: &Path, cx: &mut VisualTestContext) -> Entity<RebaseView> {
    let project = opened.git.clone();
    let view = cx.update(|window, cx| {
        let view = cx.new(|cx| RebaseView::new(project, root.slash(), None, cx));
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, _, _| dialog.child(shown.clone()));
        view
    });
    wait(cx, "commits lus", |cx| view.read_with(cx, |v, _| v.loaded));
    frame(cx);
    view
}

fn titles(view: &Entity<RebaseView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        v.rows
            .iter()
            .map(|row| row.commit.summary.clone())
            .collect()
    })
}

fn choose(view: &Entity<RebaseView>, title: &str, action: Action, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| {
        let row = v.rows.iter().find(|row| row.commit.summary == title);
        let id = row.unwrap().commit.id.clone();
        v.set_action(&id, action, window, cx);
    });
}

#[gpui::test]
fn commits_are_reordered_merged_reworded_and_dropped(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        for name in ["un", "deux", "trois", "quatre"] {
            std::fs::write(root.join(name), name).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-q", "-m", name]);
        }
    });
    let view = shown(&opened, &root, cx);
    // Sans branche distante : tous, du plus ancien au plus récent.
    assert_eq!(
        titles(&view, cx),
        ["départ", "un", "deux", "trois", "quatre"]
    );

    // Le premier commit gardé ne peut pas rejoindre un précédent.
    choose(&view, "départ", Action::Fixup, cx);
    assert!(!view.read_with(cx, |v, cx| v.is_valid(cx)));
    view.update_in(cx, |v, window, cx| v.start(window, cx));
    assert!(opened.git.read_with(cx, |g, _| g.busy().is_none()));
    choose(&view, "départ", Action::Pick, cx);

    choose(&view, "un", Action::Drop, cx);
    choose(&view, "trois", Action::Reword, cx);
    choose(&view, "quatre", Action::Fixup, cx);
    frame(cx);
    let message = view.read_with(cx, |v, _| {
        let row = v.rows.iter().find(|row| row.commit.summary == "trois");
        row.unwrap().message.as_ref().unwrap().0.clone()
    });
    message.update_in(cx, |m, window, cx| {
        assert_eq!(m.value().as_ref(), "trois");
        m.set_value("", window, cx);
        m.focus_handle(cx).focus(window, cx);
    });
    assert!(!view.read_with(cx, |v, cx| v.is_valid(cx)));
    frame(cx);
    cx.simulate_input("trois et quatre");
    // « deux » passe après « trois » et « quatre ».
    view.update(cx, |v, cx| {
        v.swap(2, 3, cx);
        v.swap(3, 4, cx);
    });
    assert_eq!(
        titles(&view, cx),
        ["départ", "un", "trois", "quatre", "deux"]
    );
    let before = git(&root, &["rev-parse", "HEAD"]);
    view.update_in(cx, |v, window, cx| v.start(window, cx));
    // « un » est supprimé et « quatre » fondu : confirmation avant de réécrire.
    accept(cx);
    wait(cx, "rebase terminé", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
            && git(&root, &["rev-parse", "HEAD"]) != before
    });
    assert_eq!(
        git(&root, &["log", "--format=%s"]),
        "deux\ntrois et quatre\ndépart"
    );
    assert!(!root.join("un").exists() && root.join("quatre").exists());
    frame(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui::test]
fn dropping_a_commit_asks_before_rewriting(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        for name in ["un", "deux", "trois"] {
            std::fs::write(root.join(name), name).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-q", "-m", name]);
        }
    });
    let view = shown(&opened, &root, cx);
    choose(&view, "deux", Action::Drop, cx);
    let before = git(&root, &["rev-parse", "HEAD"]);

    // La question est posée, avec le commit supprimé ; rien n'est encore réécrit.
    view.update_in(cx, |v, window, cx| v.start(window, cx));
    frame(cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);

    // Refuser ne lance rien, et ramène à la boîte avec la liste préparée.
    press(cx, "enter");
    frame(cx);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    assert!(opened.git.read_with(cx, |g, _| g.busy().is_none()));
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    let dropped = view.read_with(cx, |v, _| {
        let dropped = v.rows.iter().filter(|row| row.action == Action::Drop);
        dropped
            .map(|row| row.commit.summary.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(dropped, ["deux"]);

    // Accepter lance le rebase, qui supprime « deux ».
    view.update_in(cx, |v, window, cx| v.start(window, cx));
    accept(cx);
    wait(cx, "rebase terminé", |cx| {
        opened.git.read_with(cx, |g, _| g.busy().is_none())
            && git(&root, &["rev-parse", "HEAD"]) != before
    });
    assert_eq!(git(&root, &["log", "--format=%s"]), "trois\nun\ndépart");
    frame(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui::test]
fn a_stopped_rebase_is_abandoned(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        for text in ["un", "deux"] {
            std::fs::write(root.join("a.txt"), lines(&[(2, text)])).unwrap();
            git(root, &["commit", "-q", "-am", text]);
        }
    });
    let head = git(&root, &["rev-parse", "HEAD"]);
    let view = shown(&opened, &root, cx);
    view.update(cx, |v, cx| v.swap(1, 2, cx));
    view.update_in(cx, |v, window, cx| v.start(window, cx));
    let operation = |cx: &mut VisualTestContext| {
        opened.git.read_with(cx, |g, _| {
            (g.status().operation.clone(), g.busy().is_none())
        })
    };
    wait(cx, "arrêt sur un conflit", |cx| {
        operation(cx) == (Some("rebase".into()), true)
    });
    assert_eq!(opened.git.read_with(cx, |g, _| g.conflicted().count()), 1);
    cx.update(|window, cx| ask_abort(&opened.git, window, cx));
    accept(cx);
    wait(cx, "abandon", |cx| operation(cx) == (None, true));
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
}
