//! La version et les mises à jour : chaque état a son détail, et rien ne s'installe tout seul.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ideuh_core::core::{UpdateInfo, UpdateProgress};

use super::update::{Snapshot, Stage, UpdateBadge};
use crate::app::UpdatePhase;
use crate::ui::commands::run;
use crate::ui::search::tests::{Project, open_project};

fn found() -> UpdateInfo {
    UpdateInfo {
        version: "9.9.9".into(),
        current: "1.0.0".into(),
        notes: "## Nouveautés\n\n- une [page](https://exemple.invalid) ![image](a.png)".into(),
        date: None,
    }
}

fn able() -> Snapshot {
    Snapshot {
        current: "1.0.0".into(),
        can_update: true,
        ..Default::default()
    }
}

fn available() -> Snapshot {
    Snapshot {
        found: Some(found()),
        ..able()
    }
}

fn installing(received: u64, total: Option<u64>) -> Snapshot {
    Snapshot {
        phase: UpdatePhase::Installing(UpdateProgress { received, total }),
        ..available()
    }
}

fn ready() -> Snapshot {
    Snapshot {
        phase: UpdatePhase::Ready {
            version: "9.9.9".into(),
        },
        ..able()
    }
}

fn failed(install: bool) -> Snapshot {
    Snapshot {
        error: Some("réseau coupé".into()),
        install_failed: install,
        found: install.then(found),
        ..able()
    }
}

/// Chaque état, et ce que son détail offre.
fn cases() -> Vec<(Snapshot, Stage, &'static [&'static str])> {
    let downloading = |total| Stage::Downloading {
        received: 10,
        total,
    };
    vec![
        (Snapshot::default(), Stage::Unavailable, &[]),
        (able(), Stage::UpToDate, &["maj-chercher"]),
        (
            Snapshot {
                phase: UpdatePhase::Checking,
                ..able()
            },
            Stage::Checking,
            &[],
        ),
        (
            failed(false),
            Stage::CheckFailed,
            &["maj-erreur", "maj-chercher"],
        ),
        (
            available(),
            Stage::Available,
            &["maj-notes", "maj-plus-tard", "maj-installer"],
        ),
        (
            installing(10, Some(100)),
            downloading(Some(100)),
            &["maj-notes", "maj-progression"],
        ),
        (
            installing(10, None),
            downloading(None),
            &["maj-notes", "maj-progression"],
        ),
        (
            installing(100, Some(100)),
            Stage::Installing,
            &["maj-notes"],
        ),
        (ready(), Stage::Ready, &["maj-redemarrer"]),
        (
            failed(true),
            Stage::InstallFailed,
            &["maj-erreur", "maj-notes", "maj-plus-tard", "maj-installer"],
        ),
    ]
}

const PARTS: [&str; 7] = [
    "maj-erreur",
    "maj-notes",
    "maj-progression",
    "maj-plus-tard",
    "maj-installer",
    "maj-redemarrer",
    "maj-chercher",
];

#[test]
fn each_state_has_its_stage() {
    for (snapshot, stage, _) in cases() {
        assert_eq!(snapshot.stage(), stage, "{snapshot:?}");
    }
    // Une recherche ratée ne retire pas la mise à jour déjà trouvée.
    let snapshot = Snapshot {
        error: Some("réseau".into()),
        ..available()
    };
    assert_eq!(snapshot.stage(), Stage::Available);
}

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

fn badge(project: &Project, cx: &mut VisualTestContext) -> Entity<UpdateBadge> {
    let bar = project.main.read_with(cx, |main, _| main.status());
    bar.read_with(cx, |bar, _| bar.update.clone())
}

fn assert_nothing_installed(badge: &Entity<UpdateBadge>, cx: &mut VisualTestContext) {
    let state = badge.read_with(cx, |badge, _| badge.state.clone());
    state.read_with(cx, |state, _| {
        assert!(matches!(state.update_phase(), UpdatePhase::Idle));
        assert!(state.update_error().is_none());
    });
}

#[gpui::test]
fn each_state_is_drawn(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_resize(size(px(1440.), px(900.)));
    let badge = badge(&project, cx);
    for (snapshot, stage, parts) in cases() {
        let highlighted = !matches!(
            stage,
            Stage::Unavailable | Stage::UpToDate | Stage::Checking | Stage::CheckFailed
        );
        badge.update(cx, |badge, cx| {
            badge.fixed = Some(snapshot);
            badge.open = true;
            cx.notify();
        });
        let trigger = match highlighted {
            true => "etat-version-disponible",
            false => "etat-version",
        };
        assert!(is_drawn(trigger, cx), "{stage:?}");
        assert!(is_drawn("detail-maj", cx), "{stage:?}");
        for part in PARTS {
            assert_eq!(
                is_drawn(part, cx),
                parts.contains(&part),
                "{stage:?} {part}"
            );
        }
    }
    assert_nothing_installed(&badge, cx);
}

#[gpui::test]
fn opening_never_installs(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_resize(size(px(900.), px(560.)));
    let badge = badge(&project, cx);
    let open = |cx: &mut VisualTestContext| badge.read_with(cx, |badge, _| badge.is_open());

    // Visible même en petite fenêtre ; un build de test ne peut pas se mettre à jour.
    click("etat-version", cx);
    assert!(open(cx) && is_drawn("detail-maj", cx));
    let stage = badge.read_with(cx, |badge, cx| badge.snapshot(cx).stage());
    assert_eq!(stage, Stage::Unavailable);
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert!(!open(cx));

    // La commande de la palette ouvre le même détail.
    cx.update(|window, cx| run("app.checkUpdate", window, cx));
    frame(cx);
    assert!(open(cx) && is_drawn("detail-maj", cx));
    assert_nothing_installed(&badge, cx);
    cx.simulate_keystrokes("escape");

    // Une mise à jour proposée attend le clic ; « Plus tard » ne fait que fermer.
    badge.update(cx, |badge, cx| {
        badge.fixed = Some(available());
        cx.notify();
    });
    click("etat-version-disponible", cx);
    click("maj-plus-tard", cx);
    frame(cx);
    assert!(!open(cx));
    assert_nothing_installed(&badge, cx);
}
