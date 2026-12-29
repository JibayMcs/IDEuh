use std::path::Path;

use gpui::{AppContext, Entity, ParentElement, Styled, TestAppContext, VisualTestContext, div, px};
use gpui_component::WindowExt;
use gpui_component::diff::{DiffMode, DiffSide};
use ideuh_core::git_cli::Hunk;
use ideuh_core::platform::Slash;

use super::margins::{Mark, marked_lines};
use super::{DiffPage, Rev, Source, last_line};
use crate::editor::Layer;
use crate::ui::git::changes::tests::{Opened, accept, frame, git, lines, open, repository, wait};
use crate::ui::graph::tabs::CenterTabs;
use crate::ui::i18n::t;

fn hunk(old_start: u32, old_lines: u32, new_start: u32, new_lines: u32) -> Hunk {
    Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
    }
}

/// Diff de `source`, dessiné dans la fenêtre du panneau.
fn shown(opened: &Opened, source: Source, cx: &mut VisualTestContext) -> Entity<DiffPage> {
    let panel = opened.view.downgrade();
    let project = opened.git.clone();
    let page = cx.update(|window, cx| {
        let page = cx.new(|cx| DiffPage::new(project, Some(panel), source, cx));
        let view = page.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.child(div().w(px(800.)).h(px(400.)).child(view.clone()))
        });
        page
    });
    read(&page, cx);
    page
}

fn read(page: &Entity<DiffPage>, cx: &mut VisualTestContext) {
    wait(cx, "diff lu", |cx| {
        page.read_with(cx, |p, _| p.content.is_some())
    });
    frame(cx);
    frame(cx);
}

fn hunks(page: &Entity<DiffPage>, cx: &mut VisualTestContext) -> Vec<Hunk> {
    page.read_with(cx, |p, _| p.content.as_ref().unwrap().hunks.clone())
}

fn working(root: &Path, name: &str) -> Source {
    Source::working(root.slash(), root.join(name).slash(), None)
}

#[test]
fn margins_mark_the_lines_of_the_new_text() {
    let marks = marked_lines(&[
        hunk(0, 0, 1, 2),
        hunk(4, 1, 6, 2),
        hunk(9, 2, 9, 0),
        hunk(1, 1, 0, 0),
    ]);
    assert_eq!(
        marks,
        [
            (1, Mark::Added),
            (2, Mark::Added),
            (6, Mark::Modified),
            (7, Mark::Modified),
            (9, Mark::Deleted),
            // Première ligne supprimée : la marque est sur celle qui la remplace.
            (1, Mark::Deleted),
        ]
    );
}

#[test]
fn the_actions_of_a_block_are_under_its_last_line() {
    let line = |hunk: Hunk, mode| {
        let position = last_line(&hunk, mode);
        (position.side(), position.line())
    };
    let (split, unified) = (DiffMode::Split, DiffMode::Unified);
    assert_eq!(line(hunk(4, 3, 4, 1), split), (DiffSide::Original, 6));
    assert_eq!(line(hunk(4, 3, 4, 1), unified), (DiffSide::Modified, 4));
    assert_eq!(line(hunk(4, 3, 3, 0), unified), (DiffSide::Original, 6));
    assert_eq!(line(hunk(4, 0, 5, 2), split), (DiffSide::Modified, 6));
}

#[gpui::test]
fn blocks_are_set_aside_and_reverted(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux"), (8, "huit")])).unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
    });
    let path = root.join("a.txt").slash();
    let page = shown(&opened, working(&root, "a.txt"), cx);
    let blocks = [hunk(2, 1, 2, 1), hunk(8, 1, 8, 1)];
    assert_eq!(hunks(&page, cx), blocks);
    assert!(page.read_with(cx, |p, cx| p.has_choices(cx)));

    // Les deux présentations, et la navigation entre blocs.
    for mode in [DiffMode::Unified, DiffMode::Split] {
        page.update(cx, |p, cx| p.set_mode(mode, cx));
        frame(cx);
        assert_eq!(page.read_with(cx, |p, cx| p.diff.read(cx).mode()), mode);
        page.update(cx, |p, cx| p.go(true, cx));
        frame(cx);
        page.update(cx, |p, cx| p.go(false, cx));
        frame(cx);
    }

    // Écarter un bloc est noté dans le brouillon du commit.
    let excluded = |cx: &mut VisualTestContext| {
        opened
            .view
            .read_with(cx, |v, _| v.excluded_hunks(&path).to_vec())
    };
    page.update(cx, |p, cx| p.toggle_block(blocks[1], cx));
    assert_eq!(excluded(cx), [blocks[1]]);

    // Le bloc annulé disparaît du fichier et du diff, et n'est plus écarté.
    page.update_in(cx, |p, window, cx| p.revert_block(blocks[1], window, cx));
    accept(cx);
    wait(cx, "bloc annulé", |cx| hunks(&page, cx) == [blocks[0]]);
    let text = std::fs::read_to_string(root.join("a.txt")).unwrap();
    assert_eq!(text, lines(&[(2, "deux")]));
    assert!(excluded(cx).is_empty());

    // Un nouveau fichier est montré en entier, sans choix par bloc.
    let new = shown(&opened, working(&root, "b.txt"), cx);
    assert_eq!(hunks(&new, cx), [hunk(0, 0, 1, 1)]);
    assert!(!new.read_with(cx, |p, cx| p.has_choices(cx)));
}

#[gpui::test]
fn two_commits_are_compared(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        for (line, name) in [(2, "deux"), (8, "huit")] {
            std::fs::write(root.join("a.txt"), lines(&[(line, name)])).unwrap();
            git(root, &["commit", "-q", "-am", name]);
        }
    });
    let path = root.join("a.txt").slash();
    let ids = git(&root, &["log", "--format=%H"]);
    let ids: Vec<&str> = ids.lines().collect();
    let source = |id: &str| Source::commit(root.slash(), id, &id[..7], path.clone(), None);

    // Ce qu'un commit change, puis le premier, qui n'a pas de parent.
    let page = shown(&opened, source(ids[0]), cx);
    assert_eq!(hunks(&page, cx), [hunk(2, 1, 2, 1), hunk(8, 1, 8, 1)]);
    assert!(!page.read_with(cx, |p, cx| p.has_choices(cx)));
    let first = shown(&opened, source(ids[2]), cx);
    assert_eq!(hunks(&first, cx), [hunk(0, 0, 1, 10)]);

    // Deux versions choisies dans la liste.
    wait(cx, "commits du fichier", |cx| {
        page.read_with(cx, |p, _| p.commits.len() == 3)
    });
    let rev = |id: &str| Rev::Commit {
        id: id.into(),
        label: id[..7].into(),
    };
    page.update(cx, |p, cx| p.compare(rev(ids[2]), rev(ids[1]), cx));
    wait(cx, "autres versions", |cx| {
        hunks(&page, cx) == [hunk(2, 1, 2, 1)]
    });
    page.update(cx, |p, cx| p.compare(Rev::Head, Rev::Disk, cx));
    wait(cx, "sans différence", |cx| hunks(&page, cx).is_empty());

    // Renommé et modifié : seul le bloc changé est montré.
    git(&root, &["mv", "a.txt", "z.txt"]);
    let text = lines(&[(2, "two"), (8, "huit")]);
    std::fs::write(root.join("z.txt"), text).unwrap();
    git(&root, &["commit", "-q", "-am", "renommé"]);
    let id = git(&root, &["rev-parse", "HEAD"]);
    let new = root.join("z.txt").slash();
    let renamed = Source::commit(root.slash(), &id, &id[..7], new, Some(path.clone()));
    let page = shown(&opened, renamed, cx);
    assert_eq!(hunks(&page, cx), [hunk(2, 1, 2, 1)]);
}

#[gpui::test]
fn the_diff_opens_in_a_tab_beside_the_editor(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux")])).unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
    });
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs =
        cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor.clone(), window, cx)));
    let shown = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        tabs.read_with(cx, |t, _| t.active_page().map(String::from))
    };
    let (a, b) = (root.join("a.txt").slash(), root.join("b.txt").slash());
    let key = |path: &str| Some(format!("diff:{path}"));
    for path in [&a, &b, &a] {
        opened.view.update(cx, |v, cx| v.show(path, cx));
        assert_eq!(shown(cx), key(path));
    }
    // Un fichier demandé ramène à l'éditeur, sans fermer les diffs.
    editor.update_in(cx, |e, window, cx| {
        e.request_open(root.join("a.txt"), window, cx);
    });
    assert_eq!(shown(cx), None);
    opened.view.update(cx, |v, cx| v.show(&b, cx));
    let close =
        |cx: &mut VisualTestContext| tabs.update_in(cx, |t, window, cx| t.close_active(window, cx));
    assert_eq!(shown(cx), key(&b));
    assert!(close(cx));
    assert_eq!(shown(cx), key(&a));
    assert!(close(cx) && !close(cx));
}

#[gpui::test]
fn the_margin_follows_what_is_typed(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        std::fs::write(root.join("a.txt"), lines(&[(2, "deux")])).unwrap();
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
    });
    let editor = opened.editor(cx);
    let file = root.join("a.txt");
    let marked = |cx: &mut VisualTestContext| -> Vec<u32> {
        let marks = editor.read_with(cx, |e, _| e.marks(&file, Layer::Git));
        marks.into_iter().map(|mark| mark.line).collect()
    };
    editor.update_in(cx, |e, window, cx| {
        e.request_open(root.join("b.txt"), window, cx);
        e.request_open(file.clone(), window, cx);
    });
    wait(cx, "marge", |cx| marked(cx) == [2]);

    // Avant tout enregistrement.
    let text = lines(&[(2, "deux")]) + "11\n12\n";
    editor.update_in(cx, |e, window, cx| {
        e.replace_text(&file, &text, window, cx);
    });
    wait(cx, "lignes ajoutées", |cx| marked(cx) == [2, 11, 12]);

    // Commité ailleurs : seul ce qui n'est pas enregistré reste marqué.
    git(&root, &["commit", "-q", "-am", "deux"]);
    wait(cx, "nouveau HEAD", |cx| marked(cx) == [11, 12]);

    // Un fichier absent de HEAD n'a rien à comparer.
    let new = editor.read_with(cx, |e, _| e.marks(&root.join("b.txt"), Layer::Git));
    assert!(new.is_empty());
}

/// Le début d'une conversation est une version comme une autre, qui reste proposée.
#[gpui::test]
fn a_conversation_is_compared_with_the_disk(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", repository);
    let id = "bbbbbbbb-0000-4000-8000-000000000002";
    let (dir, path) = (root.slash(), root.join("a.txt").slash());
    let source = Source::conversation(dir.clone(), dir, id.into(), path.clone());
    let key = super::page(&opened.git, None, source.clone()).key;
    assert_eq!(key, format!("review:{id}:{path}"));
    // Sans transcript : dit, plutôt qu'un diff vide ou le fichier entier.
    let page = shown(&opened, source.clone(), cx);
    let note = page.read_with(cx, |p, _| p.content.as_ref().unwrap().note.clone());
    assert_eq!(note, Some(t("native.git.diff.untouched")));
    page.update(cx, |p, cx| p.compare(Rev::Head, Rev::Disk, cx));
    let offered = page.read_with(cx, |p, _| p.conversation.clone());
    assert_eq!(offered, Some(source.from));
}
