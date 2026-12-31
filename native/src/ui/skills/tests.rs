//! La page Skills dans une fenêtre sans affichage. Seuls les skills du projet et ceux livrés sont
//! modifiés : ceux de l'utilisateur sont ceux de la machine.

use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use ideuh_core::settings::Settings;

use super::*;
use crate::app::CloseTarget;
use crate::ui::git::changes::tests::{accept, confirm, frame, press};
use crate::ui::graph::tabs::CenterTabs;
use crate::ui::workspace::WorkspaceView;
use crate::ui::workspace::tests::{Bench, wait, window_with};

const MINE: &str = "---\nname: essai\ndescription: Un essai\n---\n\n# Essai\n";

struct Opened<'a> {
    bench: Bench,
    center: Entity<CenterTabs>,
    page: Entity<SkillsPage>,
    file: PathBuf,
    cx: &'a mut VisualTestContext,
}

fn open<'a>(base: &Path, cx: &'a mut TestAppContext) -> Opened<'a> {
    let root = base.join("projet");
    let file = root.join(".claude/skills/essai/SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, MINE).unwrap();
    let (bench, cx) = window_with(base, Settings::default(), cx);
    let project: Entity<WorkspaceView> = bench.open(&root, cx);
    let center = project.read_with(cx, |project, _| project.center().clone());
    frame(cx);
    cx.update(|window, cx| crate::ui::commands::run("view.skills", window, cx));
    let page = wait(cx, "page affichée", |cx| {
        center.read_with(cx, |center, cx| {
            let page = center.page_view::<SkillsPage>(KEY)?;
            page.read(cx).entries.is_some().then_some(page)
        })
    });
    Opened {
        bench,
        center,
        page,
        file,
        cx,
    }
}

impl Opened<'_> {
    fn select(&mut self, id: &str) {
        let page = self.page.clone();
        page.update_in(self.cx, |page, window, cx| {
            page.select(id.into(), window, cx)
        });
        wait(self.cx, "skill lu", |cx| {
            page.read_with(cx, |page, _| {
                page.open.as_ref().filter(|open| open.entry.id == id)?;
                Some(())
            })
        });
        frame(self.cx);
    }

    /// Passe en source et tape au début du texte.
    fn type_text(&mut self, text: &str) {
        let page = self.page.clone();
        page.update_in(self.cx, |page, window, cx| {
            page.set_mode(Mode::Source, window, cx)
        });
        frame(self.cx);
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn text(&mut self) -> String {
        self.page.read_with(self.cx, |page, cx| {
            let open = page.open.as_ref().unwrap();
            open.text.state.read(cx).value().to_string()
        })
    }

    fn dirty(&mut self) -> bool {
        self.page.read_with(self.cx, |page, _| page.is_dirty())
    }

    fn asked(&mut self) -> bool {
        frame(self.cx);
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn unsaved(&mut self) -> usize {
        self.bench.state.read_with(self.cx, |state, cx| {
            state.unsaved(&CloseTarget::Application, cx).len()
        })
    }
}

fn base(name: &str) -> PathBuf {
    let base =
        std::env::temp_dir().join(format!("ideuh-page-skills-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

#[test]
fn the_preview_keeps_line_numbers_without_the_header() {
    let text = preview_text(MINE).to_string();
    assert!(!text.contains("description"));
    assert_eq!(
        text.lines().position(|line| line == "# Essai"),
        MINE.lines().position(|line| line == "# Essai"),
    );
    assert_eq!(preview_text("# Nu\n").to_string(), "# Nu\n");
}

#[gpui::test]
fn a_skill_is_read_edited_and_saved_without_losing_text(cx: &mut TestAppContext) {
    let base = base("lecture");
    let mut opened = open(&base, cx);
    opened.select("project:essai");
    assert!(
        opened
            .page
            .read_with(opened.cx, |page, _| page.mode == Mode::Preview)
    );

    opened.type_text("a");
    assert!(opened.dirty());
    assert_eq!(opened.unsaved(), 1);

    // Changer de skill demande ; refuser garde le texte.
    let page = opened.page.clone();
    page.update_in(opened.cx, |page, window, cx| {
        page.select("ideuh:ideuh".into(), window, cx)
    });
    assert!(opened.asked());
    press(opened.cx, "escape");
    assert!(!opened.asked() && opened.dirty());

    // Fermer l'onglet aussi.
    let center = opened.center.clone();
    center.update_in(opened.cx, |center, window, cx| {
        center.close_active(window, cx);
    });
    assert!(opened.asked());
    press(opened.cx, "escape");
    assert!(center.read_with(opened.cx, |c, _| c.active_page() == Some(KEY)));

    // Changé sur le disque : dit, et rien n'est écrasé sans choisir.
    std::fs::write(
        &opened.file,
        "---\nname: essai\ndescription: Ailleurs\n---\n",
    )
    .unwrap();
    page.update(opened.cx, |page, cx| page.refresh(cx));
    wait(opened.cx, "changement vu", |cx| {
        page.read_with(cx, |page, _| {
            let disk = &page.open.as_ref()?.disk;
            matches!(disk, Some(Disk::Changed(_))).then_some(())
        })
    });
    page.update_in(opened.cx, |page, window, cx| page.save(window, cx));
    opened.cx.run_until_parked();
    assert!(
        std::fs::read_to_string(&opened.file)
            .unwrap()
            .contains("Ailleurs")
    );

    page.update(opened.cx, |page, cx| page.keep(cx));
    let text = opened.text();
    // Le texte tapé a pu défaire l'en-tête : il est alors signalé avant d'écrire.
    page.update_in(opened.cx, |page, window, cx| page.save(window, cx));
    if opened.asked() {
        confirm(opened.cx);
    }
    wait(opened.cx, "écrit", |_| {
        (std::fs::read_to_string(&opened.file).unwrap() == text).then_some(())
    });
    wait(opened.cx, "plus rien à enregistrer", |cx| {
        page.read_with(cx, |page, _| (!page.is_dirty()).then_some(()))
    });
    assert_eq!(opened.unsaved(), 0);

    // Fermer l'onglet avec un texte modifié, puis accepter de le perdre.
    opened.type_text("b");
    center.update_in(opened.cx, |center, window, cx| {
        center.close_active(window, cx);
    });
    accept(opened.cx);
    wait(opened.cx, "page fermée", |cx| {
        center.read_with(cx, |c, _| c.active_page().is_none().then_some(()))
    });
    drop((page, opened.page));
    opened.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&opened.file).unwrap(), text);
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn a_shipped_skill_is_modified_then_reverted(cx: &mut TestAppContext) {
    let base = base("retour");
    let mut opened = open(&base, cx);
    opened.select("ideuh:ideuh");
    let shipped = opened.text();
    opened.type_text("x");
    let page = opened.page.clone();
    page.update_in(opened.cx, |page, window, cx| page.save(window, cx));
    if opened.asked() {
        confirm(opened.cx);
    }
    let modified = |cx: &mut VisualTestContext, wanted: bool| {
        page.read_with(cx, |page, _| {
            let entry = &page.open.as_ref()?.entry;
            (entry.modified == wanted).then_some(())
        })
    };
    wait(opened.cx, "modifié", |cx| modified(cx, true));
    page.update_in(opened.cx, |page, window, cx| page.ask_revert(window, cx));
    accept(opened.cx);
    wait(opened.cx, "revenu", |cx| modified(cx, false));
    assert_eq!(opened.text(), shipped);
    assert!(!opened.dirty());
    let _ = std::fs::remove_dir_all(base);
}
