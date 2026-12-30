//! Le panneau sur de vrais dépôts temporaires et le `git` du système.
#![cfg(unix)]

use std::cell::RefCell;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

use gpui::{
    AppContext, Entity, IntoElement, KeyDownEvent, Keystroke, ParentElement, Render, Styled,
    TestAppContext, VisualTestContext, div, point, px, size,
};
use gpui_component::WindowExt;
use gpui_component::dock::{BasePanel, DockPlacement};
use ideuh_core::git::ALL_BRANCHES;

use super::refs::Ref;
use super::{HistoryView, New, PAGE, Row};
use crate::editor::{EditorEvent, GutterArea};
use crate::ui::git::changes::tests::{
    Opened, accept, confirm, frame, git, open, press, repository, wait,
};
use crate::ui::graph::pages::OpenPage;
use crate::ui::graph::tabs::CenterTabs;
use crate::ui::workspace::{View, WorkspaceView};

fn commit(root: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(root.join(file), text).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", message]);
}

/// `main` : départ, m1, puis la fusion de `feat` (f1, tag `v1`).
fn merged(root: &Path) {
    repository(root);
    git(root, &["switch", "-q", "-c", "feat"]);
    commit(root, "f.txt", "f\n", "f1\n\nPourquoi f1.");
    git(root, &["tag", "v1"]);
    git(root, &["switch", "-q", "main"]);
    commit(root, "m.txt", "m\n", "m1");
    git(root, &["merge", "-q", "--no-edit", "feat"]);
}

/// Le panneau affiché, et sa première lecture finie.
fn history(opened: &Opened, cx: &mut VisualTestContext) -> Entity<HistoryView> {
    let (project, editor) = (opened.git.clone(), opened.editor(cx));
    let view = cx.update(|window, cx| {
        cx.new(|cx| {
            let mut view = HistoryView::new(project, editor, window, cx);
            view.active = true;
            view.sync(cx);
            view
        })
    });
    read(&view, cx);
    view
}

fn read(view: &Entity<HistoryView>, cx: &mut VisualTestContext) {
    wait(cx, "journal", |cx| view.read_with(cx, |v, _| !v.loading));
}

/// Dessine une vue seule : une erreur de dessin fait échouer le test.
fn draw<V: Render>(view: &Entity<V>, cx: &mut VisualTestContext) {
    let view = view.clone();
    let area = size(px(400.), px(600.));
    cx.draw(point(px(0.), px(0.)), area, move |_, _| {
        div().size_full().child(view).into_any_element()
    });
}

/// Titres des commits affichés.
fn titles(view: &Entity<HistoryView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        let shown = v.rows.iter().filter_map(|row| match row {
            Row::Commit(index) => Some(v.commits[*index].summary.clone()),
            _ => None,
        });
        shown.collect()
    })
}

/// Commit actif, et s'il a été choisi.
fn active(view: &Entity<HistoryView>, cx: &mut VisualTestContext) -> (String, bool) {
    view.read_with(cx, |v, _| {
        let details = v.details.as_ref().unwrap();
        (details.id.clone(), details.chosen)
    })
}

/// Attend les fichiers du commit actif.
fn changed(view: &Entity<HistoryView>, cx: &mut VisualTestContext) {
    wait(cx, "fichiers", |cx| {
        view.read_with(cx, |v, _| {
            v.details.as_ref().is_some_and(|d| d.files.is_some())
        })
    });
}

fn key(name: &'static str) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke::parse(name).unwrap(),
        is_held: false,
        prefer_character_input: false,
    }
}

fn id(root: &Path, rev: &str) -> String {
    git(root, &["rev-parse", rev])
}

#[gpui::test]
fn shows_the_graph_and_the_details_of_a_commit(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", merged);
    let view = history(&opened, cx);
    let shown = titles(&view, cx);
    assert_eq!(shown.len(), 4);
    assert!(shown[0].starts_with("Merge") && shown[3] == "départ");
    view.read_with(cx, |v, cx| {
        assert_eq!((v.lanes, v.graph.len()), (2, 4));
        assert_eq!(v.graph[0].parents, [0, 1]);
        assert!(v.complete && v.shows_graph(cx));
    });

    // Sans choix, le commit le plus récent est actif. Un autre se choisit, avec ses fichiers et le
    // diff du premier ; la liste, elle, ne bouge pas.
    let first = view.read_with(cx, |v, _| v.commits[0].id.clone());
    assert_eq!(active(&view, cx), (first, false));
    let f1 = id(&root, "v1");
    view.update(cx, |v, cx| v.choose(&f1, cx));
    changed(&view, cx);
    view.read_with(cx, |v, _| {
        let details = v.details.as_ref().unwrap();
        let files = details.files.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_path, "f.txt");
        assert!(details.diff.is_some());
        let commit = v.commit(&f1).unwrap();
        assert_eq!(commit.tags, ["v1"]);
        assert_eq!(super::body(&commit.message), "Pourquoi f1.");
        assert_eq!(v.rows.len(), 4);
    });
    draw(&view, cx);

    // Filtre par tag : le graphe disparaît.
    let filter = |text: &'static str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            v.filter
                .update(cx, |filter, cx| filter.set_value(text, window, cx));
            v.arrange(cx);
        });
    };
    filter("V1", cx);
    assert_eq!(titles(&view, cx), ["f1"]);
    assert!(!view.read_with(cx, |v, cx| v.shows_graph(cx)));
    filter("", cx);

    // Une autre branche ; supprimée ailleurs, on revient à la courante.
    view.update(cx, |v, cx| v.show_branch(Some("feat".into()), cx));
    read(&view, cx);
    assert_eq!(titles(&view, cx), ["f1", "départ"]);
    git(&root, &["branch", "-D", "feat"]);
    opened.git.update(cx, |g, cx| g.refresh(cx));
    wait(cx, "retour à la branche courante", |cx| {
        view.read_with(cx, |v, _| v.rev.is_none() && !v.loading)
    });
    assert_eq!(titles(&view, cx).len(), 4);

    // Un fichier.
    view.update(cx, |v, cx| v.show_file(Some(&root.join("m.txt")), cx));
    read(&view, cx);
    assert_eq!(titles(&view, cx), ["m1"]);
    draw(&view, cx);
    view.update(cx, |v, cx| v.show_file(None, cx));
    read(&view, cx);
    assert_eq!(titles(&view, cx).len(), 4);
}

#[gpui::test]
fn acts_on_a_commit(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        commit(root, "b.txt", "b\n", "b");
        git(root, &["switch", "-q", "-c", "feat"]);
        commit(root, "f.txt", "f\n", "f1");
        git(root, &["switch", "-q", "main"]);
    });
    let view = history(&opened, cx);
    let first = id(&root, "HEAD~1");
    let head = |root: &Path| git(root, &["log", "-1", "--format=%s"]);
    let idle = |cx: &mut VisualTestContext| {
        wait(cx, "fin", |cx| {
            opened.git.read_with(cx, |g, _| g.busy().is_none())
        });
    };

    // Tag, puis branche depuis un commit.
    let create = |new: New, name: &'static str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            v.start(new, &first, window, cx);
            // Sans nom, rien ne part et la saisie reste.
            v.submit(window, cx);
            assert!(v.form.is_some());
        });
        draw(&view, cx);
        view.update_in(cx, |v, window, cx| {
            v.name
                .update(cx, |input, cx| input.set_value(name, window, cx));
            v.submit(window, cx);
            assert!(v.form.is_none());
        });
    };
    create(New::Tag, "v0", cx);
    wait(cx, "tag affiché", |cx| {
        view.read_with(cx, |v, _| {
            v.commit(&first)
                .is_some_and(|c| c.tags.contains(&"v0".into()))
        })
    });
    assert_eq!(id(&root, "v0^{commit}"), first);
    idle(cx);
    create(New::Branch, "ici", cx);
    wait(cx, "nouvelle branche", |cx| {
        opened.git.read_with(cx, |g, _| {
            g.busy().is_none() && g.status().branch.as_deref() == Some("ici")
        })
    });
    assert_eq!(id(&root, "HEAD"), first);

    // Tag supprimé après confirmation.
    opened
        .git
        .update_in(cx, |g, window, cx| g.delete_tag("v0".into(), window, cx));
    assert_eq!(git(&root, &["tag"]), "v0");
    accept(cx);
    wait(cx, "tag supprimé", |_| git(&root, &["tag"]).is_empty());
    idle(cx);

    // Commit d'une autre branche, repris ici puis annulé.
    view.update(cx, |v, cx| v.show_branch(Some(ALL_BRANCHES.into()), cx));
    read(&view, cx);
    assert_eq!(titles(&view, cx).len(), 3);
    let picked = id(&root, "feat");
    view.update_in(cx, |v, window, cx| v.cherry_pick(&picked, window, cx));
    confirm(cx);
    wait(cx, "cherry-pick", |_| head(&root) == "f1");
    idle(cx);
    view.update(cx, |v, cx| v.show_branch(None, cx));
    read(&view, cx);
    let last = id(&root, "HEAD");
    view.update_in(cx, |v, window, cx| v.revert(&last, window, cx));
    confirm(cx);
    wait(cx, "revert", |_| head(&root) == "Revert \"f1\"");
    wait(cx, "journal à jour", |cx| titles(&view, cx).len() == 3);

    // Rebase interactif depuis un commit.
    view.update_in(cx, |v, window, cx| v.rebase(&last, window, cx));
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
}

/// Dépôt de `count` commits vides, écrits d'un seul coup.
fn long(root: &Path, count: usize) {
    repository(root);
    let mut stream = String::new();
    for number in 1..=count {
        let from = if number == 1 {
            "from refs/heads/main^0\n"
        } else {
            ""
        };
        let date = 1_900_000_000 + number;
        stream += &format!(
            "commit refs/heads/main\ncommitter Test <test@example.com> {date} +0000\n\
             data <<FIN\nc{number}\nFIN\n{from}\n"
        );
    }
    let mut import = Command::new("git")
        .current_dir(root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = import.stdin.take().unwrap();
    input.write_all(stream.as_bytes()).unwrap();
    drop(input);
    assert!(import.wait().unwrap().success());
}

#[gpui::test]
fn reads_the_history_page_by_page(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| long(root, PAGE + 20));
    let view = history(&opened, cx);
    let state = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            let older = v.rows.last() == Some(&Row::Older);
            (v.commits.len(), v.graph.len(), older)
        })
    };
    assert_eq!(state(cx), (PAGE, PAGE, true));
    // Descendre depuis le dernier commit lu lit la suite, puis y passe.
    let press = |name: &'static str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| v.commits_key(&key(name), window, cx));
    };
    press("end", cx);
    assert_eq!(view.read_with(cx, |v, _| v.active_row()), Some(PAGE - 1));
    assert!(!view.read_with(cx, |v, _| v.loading));
    press("down", cx);
    read(&view, cx);
    assert_eq!(state(cx), (PAGE + 21, PAGE + 21, false));
    press("down", cx);
    assert_eq!(view.read_with(cx, |v, _| v.active_row()), Some(PAGE));

    // Un commit fait ailleurs : la liste est relue sans perdre ce qui était affiché.
    git(&root, &["commit", "-q", "--allow-empty", "-m", "ailleurs"]);
    wait(cx, "commit vu", |cx| {
        view.read_with(cx, |v, _| !v.loading && v.commits[0].summary == "ailleurs")
    });
    assert!(state(cx).0 > PAGE);
}

#[gpui::test]
fn shows_a_file_of_a_commit_and_its_annotations(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        git(root, &["mv", "a.txt", "z.txt"]);
        let text = std::fs::read_to_string(root.join("z.txt")).unwrap();
        commit(root, "z.txt", &text.replace("2\n", "deux\n"), "renommé");
        std::fs::write(root.join("z.txt"), format!("{text}onze\n")).unwrap();
    });
    let view = history(&opened, cx);

    // Le diff d'un fichier s'ouvre dans un onglet du centre.
    let head = id(&root, "HEAD");
    view.update(cx, |v, cx| v.choose(&head, cx));
    changed(&view, cx);
    let titles = Rc::<RefCell<Vec<String>>>::default();
    let (seen, workspace) = (
        titles.clone(),
        opened.git.read_with(cx, |g, _| g.workspace().clone()),
    );
    let _pages = cx.update(|_, cx| {
        cx.subscribe(&workspace, move |_, page: &OpenPage, _| {
            seen.borrow_mut().push(page.title.to_string());
        })
    });
    view.update(cx, |v, cx| v.open_diff(cx));
    assert_eq!(titles.borrow().len(), 1);
    assert!(titles.borrow()[0].contains("z.txt"));

    // Annotations du fichier sur le disque, lignes non commitées comprises, dans la marge.
    let file = root.join("z.txt");
    let editor = opened.editor(cx);
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.request_open(file.clone(), window, cx));
    });
    wait(cx, "fichier ouvert", |cx| {
        editor.read_with(cx, |e, _| e.active_state().is_some())
    });
    let blame = view.read_with(cx, |v, _| v.blame.clone());
    let toggle = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |v, cx| v.annotate(&file, window, cx)));
    };
    toggle(cx);
    wait(cx, "annotations", |cx| {
        blame.read_with(cx, |b, _| b.notes(&file).is_some())
    });
    let first = id(&root, "HEAD~1")[..7].to_string();
    blame.read_with(cx, |b, _| {
        let notes = b.notes(&file).unwrap();
        assert_eq!(notes.len(), 11);
        let label = |line: usize| notes[line].label.as_deref();
        assert!(label(0).unwrap().starts_with(&first));
        // Ligne 2 remise à sa valeur d'avant, mais pas commitée.
        assert!(label(1).is_some() && notes[1].detail.is_none());
        assert!(label(2).is_some() && label(3).is_none());
        assert!(notes[10].detail.is_none());
    });
    draw(&editor, cx);

    // Un clic montre le commit de la ligne ; rien pour une ligne pas encore commitée.
    let click = |line: u32, cx: &mut VisualTestContext| {
        let (path, area) = (file.clone(), GutterArea::Annotations);
        editor.update(cx, |_, cx| {
            cx.emit(EditorEvent::GutterClicked { path, line, area })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.notifications(cx).len())
    };
    let before = cx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(click(2, cx), before);
    assert_eq!(click(4, cx), before + 1);

    // Tout est commité : elles sont relues.
    git(&root, &["commit", "-q", "-am", "la suite"]);
    wait(cx, "annotations relues", |cx| {
        blame.read_with(cx, |b, _| b.notes(&file).unwrap()[10].detail.is_some())
    });

    toggle(cx);
    assert!(!blame.read_with(cx, |b, _| b.is_shown(&file)));
}

/// L'onglet porte la seule liste de commits, se parcourt au clavier, et suit les références choisies
/// dans le volet.
#[gpui::test]
fn the_commits_are_in_a_tab_and_the_references_in_the_panel(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", merged);
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs =
        cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor.clone(), window, cx)));
    let shown =
        |cx: &mut VisualTestContext| tabs.read_with(cx, |t, _| t.active_page().map(String::from));
    let project = opened.git.clone();
    let view = cx.update(|window, cx| cx.new(|cx| HistoryView::new(project, editor, window, cx)));

    // Le dock qui affiche le volet n'ouvre rien ; le demander montre l'onglet.
    view.update_in(cx, |v, window, cx| v.set_active(true, window, cx));
    cx.run_until_parked();
    assert_eq!(shown(cx), None);
    view.update(cx, |v, cx| v.show_commits(cx));
    cx.run_until_parked();
    assert_eq!(shown(cx).as_deref(), Some("historique"));
    read(&view, cx);
    draw(&tabs, cx);
    draw(&view, cx);
    let rows = view.read_with(cx, |v, _| v.shown_refs());
    let tag = Ref::Tag("v1".into());
    assert_eq!(
        rows[..2],
        [Ref::All, Ref::Title("native.git.history.local")]
    );
    // Une seule branche, même lue en entier, n'a pas toutes les étiquettes.
    let title = |all: bool| {
        Ref::Title(match all {
            true => "native.git.history.tags",
            false => "native.git.history.tagsRead",
        })
    };
    assert!(rows.contains(&title(false)) && rows.contains(&tag));
    assert!(!rows.contains(&Ref::Head));
    view.update(cx, |v, cx| v.show_branch(Some(ALL_BRANCHES.into()), cx));
    read(&view, cx);
    let rows = view.read_with(cx, |v, _| v.shown_refs());
    assert!(rows.contains(&title(true)) && !rows.contains(&title(false)));
    view.update(cx, |v, cx| v.show_branch(None, cx));
    read(&view, cx);

    // Volet masqué : l'onglet ouvert suffit à garder la liste à jour.
    view.update_in(cx, |v, window, cx| v.set_active(false, window, cx));
    commit(&root, "n.txt", "n\n", "n1");
    wait(cx, "commit vu", |cx| {
        titles(&view, cx).first().is_some_and(|t| t == "n1")
    });
    let newest = id(&root, "HEAD");
    assert_eq!(active(&view, cx), (newest.clone(), false));

    let key = |name: &'static str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| v.commits_key(&key(name), window, cx));
    };
    key("end", cx);
    assert_eq!(active(&view, cx), (id(&root, "main~3"), true));
    key("home", cx);
    assert_eq!(active(&view, cx), (newest, true));

    // Une étiquette rend son commit actif, et ramène l'onglet.
    tabs.update_in(cx, |t, window, cx| t.close_active(window, cx));
    assert_eq!(shown(cx), None);
    view.update(cx, |v, cx| v.open_tag("v1", cx));
    cx.run_until_parked();
    assert_eq!(active(&view, cx), (id(&root, "v1"), true));
    assert_eq!(shown(cx).as_deref(), Some("historique"));
}

/// Fichier montré du commit actif, par son chemin dans le dépôt.
fn shown_file(view: &Entity<HistoryView>, cx: &mut VisualTestContext) -> String {
    changed(view, cx);
    view.read_with(cx, |v, _| {
        let details = v.details.as_ref().unwrap();
        let files = details.files.as_ref().unwrap().as_ref().unwrap();
        files[details.file].rel_path.clone()
    })
}

/// L'historique d'un fichier montre ce fichier dans chaque commit, pas le premier de la liste.
#[gpui::test]
fn the_history_of_a_file_shows_that_file(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        repository(root);
        // Assez de fichiers pour que celui demandé soit hors de vue.
        for number in 0..60 {
            std::fs::write(root.join(format!("f{number:02}.txt")), "un\n").unwrap();
        }
        commit(root, "m.txt", "m\nm\nm\n", "beaucoup");
        git(root, &["mv", "m.txt", "z.txt"]);
        commit(root, "b.txt", "b\n", "renommé");
    });
    let view = history(&opened, cx);
    assert_eq!(shown_file(&view, cx), "b.txt", "sans fichier, le premier");

    // Sous son nouveau nom, puis sous l'ancien.
    for name in ["z.txt", "m.txt"] {
        view.update(cx, |v, cx| v.show_file(Some(&root.join(name)), cx));
        read(&view, cx);
        let renamed = id(&root, "HEAD");
        view.update(cx, |v, cx| v.choose(&renamed, cx));
        assert_eq!(shown_file(&view, cx), "z.txt", "{name}");
    }
    let many = id(&root, "HEAD~1");
    view.update(cx, |v, cx| v.choose(&many, cx));
    assert_eq!(shown_file(&view, cx), "m.txt");
    let page = cx.update(|_, cx| cx.new(|cx| super::HistoryPage::new(view.clone(), cx)));
    draw(&page, cx);
    let top = view.read_with(cx, |v, _| v.files_scroll.0.borrow().base_handle.offset().y);
    assert!(top < px(0.), "la liste a défilé jusqu'au fichier");
}

/// Demander l'historique montre ses commits, volet déjà affiché ou non ; replier la zone et la
/// rouvrir ne change pas ce que montre le centre.
#[gpui::test]
fn the_commits_open_on_request_only(cx: &mut TestAppContext) {
    let (opened, _root, cx) = open(cx, "exit 1", merged);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let project = cx.update(|window, cx| cx.new(|cx| WorkspaceView::new(workspace, window, cx)));
    let (layout, center) = project.read_with(cx, |p, _| (p.layout().clone(), p.center().clone()));
    let git = project.read_with(cx, |p, cx| p.changes().read(cx).git().clone());
    wait(cx, "état lu", |cx| git.read_with(cx, |g, _| g.is_read()));
    let page = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        center.read_with(cx, |c, _| c.active_page().map(String::from))
    };
    let close = |cx: &mut VisualTestContext| {
        assert!(center.update_in(cx, |c, window, cx| c.close_active(window, cx)));
        assert_eq!(page(cx), None);
    };
    let ask = |cx: &mut VisualTestContext| {
        project.update_in(cx, |p, window, cx| p.show(View::History, window, cx));
    };
    let on_screen = |cx: &mut VisualTestContext| {
        layout.read_with(cx, |l, _| l.arrangement().is_shown(View::History))
    };
    let history = Some("historique".to_string());

    // La commande, volet caché puis déjà affiché avec son onglet fermé.
    ask(cx);
    assert_eq!(page(cx), history);
    close(cx);
    ask(cx);
    assert_eq!(page(cx), history);
    close(cx);

    // La zone repliée puis rouverte.
    for shown in [false, true] {
        layout.update_in(cx, |l, window, cx| {
            l.toggle_zone(DockPlacement::Left, window, cx)
        });
        assert_eq!(page(cx), None);
        assert_eq!(on_screen(cx), shown);
    }

    // La bascule du volet : seulement quand elle le montre.
    for expected in [None, history.clone()] {
        layout.update_in(cx, |l, window, cx| l.toggle(View::History, window, cx));
        assert_eq!(page(cx), expected);
    }
    close(cx);

    // L'onglet du dock, choisi après un autre.
    project.update_in(cx, |p, window, cx| p.show(View::Files, window, cx));
    assert_eq!(page(cx), None);
    let dock = project.read_with(cx, |p, _| p.dock().clone());
    dock.update_in(cx, |dock, window, cx| {
        let tree = dock.layout(DockPlacement::Left).unwrap();
        let named = |id: &_| dock.panel(*id).unwrap().panel_name(cx) == "ideuh.history";
        let panel = tree.panels().into_iter().find(named).unwrap();
        dock.select_panel(panel, window, cx);
    });
    assert_eq!(page(cx), history);
}

/// Références et fichiers d'un commit se choisissent sans la souris.
#[gpui::test]
fn references_and_files_are_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        merged(root);
        for name in ["x.txt", "y.txt"] {
            std::fs::write(root.join(name), "x\n").unwrap();
        }
        commit(root, "w.txt", "w\n", "trois");
    });
    let view = history(&opened, cx);
    // La liste dessinée reçoit les vraies frappes.
    cx.update(|window, cx| {
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.child(div().w(px(400.)).h(px(400.)).child(shown.clone()))
        });
    });
    let focus = |cx: &mut VisualTestContext| {
        frame(cx);
        view.update_in(cx, |v, window, cx| v.focus.focus(window, cx));
        frame(cx);
    };
    let cursor = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.ref_cursor.clone());
    focus(cx);
    // Depuis la branche courante, affichée : la suivante. Rien ne change avant Entrée.
    press(cx, "down");
    assert_eq!(cursor(cx), Some(Ref::Branch("feat".into())));
    assert_eq!(view.read_with(cx, |v, _| v.rev.clone()), None);
    press(cx, "enter");
    read(&view, cx);
    assert_eq!(titles(&view, cx), ["f1", "départ"]);
    focus(cx);
    press(cx, "end");
    assert_eq!(cursor(cx), Some(Ref::Tag("v1".into())));
    press(cx, "enter");
    assert_eq!(active(&view, cx), (id(&root, "v1"), true));
    focus(cx);
    press(cx, "home");
    assert_eq!(cursor(cx), Some(Ref::All), "les titres sont sautés");
    press(cx, "enter");
    read(&view, cx);
    assert_eq!(titles(&view, cx).len(), 5);

    // Les fichiers du commit actif.
    cx.update(|window, cx| {
        window.close_dialog(cx);
        let page = cx.new(|cx| super::HistoryPage::new(view.clone(), cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.child(div().w(px(700.)).h(px(600.)).child(page.clone()))
        });
    });
    let head = id(&root, "HEAD");
    view.update(cx, |v, cx| v.choose(&head, cx));
    assert_eq!(shown_file(&view, cx), "w.txt");
    frame(cx);
    view.update_in(cx, |v, window, cx| v.files_focus.focus(window, cx));
    frame(cx);
    press(cx, "down");
    assert_eq!(shown_file(&view, cx), "x.txt");
    press(cx, "end");
    assert_eq!(shown_file(&view, cx), "y.txt");
}

/// Une lecture qui échoue est dite dans le volet aussi, onglet des commits fermé.
#[gpui::test]
fn a_failed_reading_is_told_in_the_panel(cx: &mut TestAppContext) {
    let (opened, _root, cx) = open(cx, "exit 1", merged);
    let view = history(&opened, cx);
    let told = |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.error_note(cx).is_some());
    assert!(!told(cx));
    view.update(cx, |v, _| v.error = Some("illisible".into()));
    assert!(told(cx));
    draw(&view, cx);
}
