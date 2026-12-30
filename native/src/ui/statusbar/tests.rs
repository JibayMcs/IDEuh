//! La barre d'état dans une fenêtre sans affichage : elle est là quoi qu'il soit ouvert, chaque
//! élément mène à son détail, et ce qui ne tient pas reste atteignable.

use std::process::Command;

use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use gpui_component::dock::DockPlacement;
use ideuh_core::assistants::AssistantId;
use ideuh_core::claude_cli::{Usage, UsageLimit};

use super::*;
use crate::ui::conversations::usage::Reading;
use crate::ui::search::tests::{Project, open_in_editor, open_project, wait};

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn is_drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    frame(cx);
    cx.debug_bounds(selector).is_some()
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    frame(cx);
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn bar(project: &Project, cx: &mut VisualTestContext) -> Entity<StatusBar> {
    project.main.read_with(cx, |main, _| main.status())
}

fn measure(
    bar: &Entity<StatusBar>,
    result: Result<Vec<UsageLimit>, &str>,
    cx: &mut VisualTestContext,
) {
    let meters = bar.read_with(cx, |bar, _| bar.meters.clone());
    let result = result.map_err(String::from).map(|limits| Usage {
        limits,
        ..Default::default()
    });
    meters.update(cx, |m, cx| m.measured(AssistantId::CLAUDE, result, cx));
}

fn limit(percent: u32) -> UsageLimit {
    UsageLimit {
        label: "Current session".into(),
        percent,
        resets: None,
    }
}

#[gpui::test]
fn each_item_opens_its_detail(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_resize(size(px(1440.), px(900.)));
    // Sans dépôt, pas de branche.
    assert!(!is_drawn("etat-branche", cx));
    let init = Command::new("git")
        .args(["init", "-q", "-b", "essai"])
        .current_dir(&project.root)
        .status();
    assert!(init.unwrap().success());
    let changes = project.view.read_with(cx, |view, _| view.changes().clone());
    let git = changes.read_with(cx, |changes, _| changes.git().clone());
    git.update(cx, |git, cx| git.refresh(cx));
    wait(cx, "branche lue", |cx| {
        git.read_with(cx, |git, _| git.status().branch.clone())
    });

    let shown = |view: View, cx: &mut VisualTestContext| {
        project
            .view
            .read_with(cx, |v, cx| v.layout().read(cx).arrangement().is_shown(view))
    };
    click("etat-branche", cx);
    assert!(shown(View::Changes, cx));
    // Referme le menu des branches.
    cx.simulate_keystrokes("escape");
    click("etat-problemes", cx);
    assert!(shown(View::Problems, cx));
    assert!(is_drawn("etat-serveur", cx));

    assert!(!is_drawn("detail-quotas", cx));
    click("etat-quotas", cx);
    assert!(is_drawn("detail-quotas", cx));
}

#[gpui::test]
fn quotas_stay_without_conversations(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let layout = project.view.read_with(cx, |view, _| view.layout().clone());
    layout.update_in(cx, |layout, window, cx| {
        layout.hide(View::Claude, window, cx)
    });
    let open = project.view.read_with(cx, |v, cx| {
        v.dock().read(cx).is_dock_open(DockPlacement::Right)
    });
    assert!(!open);
    for width in [1440., 900.] {
        cx.simulate_resize(size(px(width), px(600.)));
        assert!(is_drawn("etat-quotas", cx), "{width}");
    }
    // Réglages affichés : le projet se cache, pas les quotas.
    cx.update(|window, cx| run("app.preferences", window, cx));
    assert!(is_drawn("etat-quotas", cx));
    assert!(!is_drawn("etat-problemes", cx));
}

#[gpui::test]
fn a_missing_reading_is_not_zero(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let bar = bar(&project, cx);
    let value = |cx: &mut VisualTestContext| {
        bar.read_with(cx, |bar, cx| {
            let meters = bar.meters.read(cx);
            let meter = meters.list().iter().find(|m| m.id == AssistantId::CLAUDE);
            quotas::value(meter.unwrap())
        })
    };
    assert_eq!(value(cx), t("native.status.quotaPending"));
    measure(&bar, Err("pas installé"), cx);
    assert_eq!(value(cx), t("native.status.quotaMissing"));
    measure(&bar, Ok(vec![]), cx);
    assert_eq!(value(cx), t("native.status.quotaMissing"));
    measure(&bar, Ok(vec![limit(0)]), cx);
    assert_eq!(value(cx), t_with("usage.percent", &[("percent", "0")]));
    // Un échec garde la dernière mesure, et le dit.
    measure(&bar, Ok(vec![limit(12), limit(42)]), cx);
    measure(&bar, Err("réseau"), cx);
    bar.read_with(cx, |bar, cx| {
        let meters = bar.meters.read(cx);
        let mut meters = meters.list().iter();
        let meter = meters.find(|m| m.id == AssistantId::CLAUDE).unwrap();
        assert_eq!(meter.reading(), Reading::Used(&limit(42)));
        assert!(meter.error().is_some() && meter.measured().is_some());
    });
}

#[gpui::test]
fn what_does_not_fit_opens_from_the_menu(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let bar = bar(&project, cx);
    cx.simulate_resize(size(px(1800.), px(900.)));
    assert!(is_drawn("badge-systeme", cx));
    assert!(!is_drawn("etat-autres", cx));
    cx.simulate_resize(size(px(900.), px(560.)));
    assert!(!is_drawn("badge-systeme", cx));
    assert!(is_drawn("etat-autres", cx));
    // Son détail demandé, l'élément revient le porter.
    let system = bar.read_with(cx, |bar, _| bar.system.as_ref().unwrap().0.clone());
    system.update(cx, |system, cx| system.open(cx));
    assert!(is_drawn("badge-systeme", cx));

    // Le réglage le retire partout, menu compris.
    let state = bar.read_with(cx, |bar, _| bar.state.clone());
    state.update(cx, |state, _| {
        state.update_settings(|settings| settings.appearance.show_system = false)
    });
    wait(cx, "badge retiré", |cx| {
        bar.read_with(cx, |bar, _| bar.system.is_none().then_some(()))
    });
    assert!(!is_drawn("badge-systeme", cx));
}

/// Un compteur affiche sa vue, qu'elle soit repliée, déjà à l'écran ou cachée par un zoom : jamais il
/// ne la replie.
#[gpui::test]
fn a_counter_always_shows_what_it_counts(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_resize(size(px(1440.), px(900.)));
    let shown = |view: View, cx: &mut VisualTestContext| {
        project
            .view
            .read_with(cx, |v, cx| v.layout().read(cx).arrangement().is_shown(view))
    };
    let zoomed = |cx: &mut VisualTestContext| {
        let dock = project.view.read_with(cx, |view, _| view.dock().clone());
        dock.read_with(cx, |dock, _| dock.is_zoomed())
    };
    for _ in 0..3 {
        click("etat-problemes", cx);
        assert!(shown(View::Problems, cx));
    }
    cx.update(|window, cx| run("layout.zoomCenter", window, cx));
    cx.run_until_parked();
    assert!(zoomed(cx));
    click("etat-problemes", cx);
    assert!(shown(View::Problems, cx) && !zoomed(cx));

    // Le coût, dans la barre ou dans le menu.
    for _ in 0..2 {
        cx.update(|window, cx| show_costs(&project.view, window, cx));
        cx.run_until_parked();
        assert!(shown(View::Tasks, cx));
    }
}

#[gpui::test]
fn the_only_status_bar_tells_the_cursor(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.rs", "un\ndeux\n")]);
    cx.simulate_resize(size(px(1800.), px(900.)));
    assert!(!is_drawn("etat-position", cx), "aucun fichier");
    open_in_editor(&project, "a.rs", cx);
    assert!(is_drawn("etat-position", cx));
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let state = editor.read_with(cx, |editor, _| editor.active_state().cloned().unwrap());
    state.update(cx, |state, cx| state.set_selected_range(5..5, cx));
    let told = |cx: &mut VisualTestContext| {
        project.view.read_with(cx, caret).map(|(position, file)| {
            assert!(file.contains("Rust") && file.ends_with("LF"), "{file}");
            position
        })
    };
    let position = t_with("native.editor.position", &[("line", "2"), ("column", "3")]);
    assert_eq!(told(cx), Some(position));
    // Elle est dans la barre de la fenêtre, et l'éditeur n'en a plus sous son texte.
    frame(cx);
    let (bar, item) = (
        cx.debug_bounds("barre-etat").unwrap(),
        cx.debug_bounds("etat-position").unwrap(),
    );
    assert!(bar.contains(&item.center()));
    // Un clic demande la ligne.
    click("etat-position", cx);
    cx.simulate_input("1");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let line = state.read_with(cx, |state, _| state.cursor_position().line);
    assert_eq!(line, 0);
    // Un graphe prend la place du fichier : son curseur ne se voit plus.
    let center = project.view.read_with(cx, |view, _| view.center().clone());
    center.update_in(cx, |center, window, cx| center.open(7, window, cx));
    assert!(!is_drawn("etat-position", cx));
}

/// Un assistant absent de la machine ne prend pas de place dans la barre ; le détail en parle.
#[gpui::test]
fn an_assistant_not_installed_is_only_in_the_detail(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_resize(size(px(1440.), px(900.)));
    let bar = bar(&project, cx);
    let meters = bar.read_with(cx, |bar, _| bar.meters.clone());
    let ids: Vec<_> = meters.read_with(cx, |m, _| m.list().iter().map(|m| m.id).collect());
    let width = |cx: &mut VisualTestContext| {
        frame(cx);
        cx.debug_bounds("etat-quotas").unwrap().size.width
    };
    let all = width(cx);
    meters.update(cx, |m, cx| m.set_installed(AssistantId::CLAUDE, false, cx));
    assert!(width(cx) < all);
    let hint = meters.read_with(cx, |m, _| quotas::hint(m));
    assert!(!hint.contains("Claude"), "{hint}");
    // Sans aucun assistant, le détail reste à un clic.
    for id in ids {
        meters.update(cx, |m, cx| m.set_installed(id, false, cx));
    }
    click("etat-quotas", cx);
    assert!(is_drawn("detail-quotas", cx));
}

/// À l'étroit, les noms longs se tronquent : rien ne sort de la barre ni ne se recouvre.
#[gpui::test]
fn long_names_shrink_before_anything_overlaps(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let name = "une-branche-au-nom-vraiment-tres-long";
    let init = Command::new("git")
        .args(["init", "-q", "-b", name])
        .current_dir(&project.root)
        .status();
    assert!(init.unwrap().success());
    let changes = project.view.read_with(cx, |view, _| view.changes().clone());
    let git = changes.read_with(cx, |changes, _| changes.git().clone());
    git.update(cx, |git, cx| git.refresh(cx));
    wait(cx, "branche lue", |cx| {
        git.read_with(cx, |git, _| git.status().branch.clone())
    });
    let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(selector).expect(selector)
    };
    cx.simulate_resize(size(px(1800.), px(600.)));
    frame(cx);
    let (wide, counters) = (
        bounds("etat-branche", cx).size.width,
        bounds("etat-problemes", cx).size.width,
    );
    cx.simulate_resize(size(px(560.), px(600.)));
    frame(cx);
    assert!(bounds("etat-branche", cx).size.width < wide);
    assert_eq!(bounds("etat-problemes", cx).size.width, counters);
    let order = [
        "etat-branche",
        "etat-problemes",
        "etat-serveur",
        "etat-quotas",
    ];
    for pair in order.windows(2) {
        let (left, right) = (bounds(pair[0], cx), bounds(pair[1], cx));
        assert!(left.right() <= right.left(), "{pair:?}");
    }
}

/// Un détail ouvert garde sa place : ce qui reste à céder la lui laisse.
#[gpui::test]
fn an_open_detail_still_takes_room(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let bar = bar(&project, cx);
    let given = |cx: &mut VisualTestContext| {
        bar.update_in(cx, |bar, window, cx| {
            bar.given_up(None, None, None, window, cx)
        })
    };
    let mut width = 1800.;
    while given(cx) != [Part::System] {
        width -= 10.;
        assert!(width > 400., "le badge système n'est jamais cédé seul");
        cx.simulate_resize(size(px(width), px(600.)));
        cx.run_until_parked();
    }
    let system = bar.read_with(cx, |bar, _| bar.system.as_ref().unwrap().0.clone());
    system.update(cx, |system, cx| system.open(cx));
    let given = given(cx);
    assert!(!given.contains(&Part::System) && given.contains(&Part::Mcp));
}
