//! La page Skills dans une fenêtre sans affichage. Le dossier de Claude est sous celui du test
//! (`AppPaths::under`) : rien n'est lu dans celui de la machine.

use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use ideuh_core::settings::Settings;

use super::*;
use crate::app::CloseTarget;
use crate::editor::linked::scrolled_line;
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
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn put(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Skill dont la description et le texte dépassent largement la fenêtre.
fn long_skill(end: &str) -> String {
    let description = "Une description qui continue. ".repeat(40);
    let body: String = (0..200).map(|n| format!("Paragraphe {n}\n\n")).collect();
    format!("---\nname: long\ndescription: {description}\n---\n\n# Long\n\n{body}{end}\n")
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

impl Opened<'_> {
    /// Attend que l'aperçu soit découpé et dessiné, et rend son haut.
    fn preview_top(&mut self) -> (usize, gpui::Pixels) {
        let page = self.page.clone();
        let preview = page.read_with(self.cx, |page, _| {
            page.open.as_ref().unwrap().preview.clone()
        });
        wait(self.cx, "aperçu découpé", |cx| {
            preview.read_with(cx, |preview, _| (preview.revision() > 0).then_some(()))
        });
        frame(self.cx);
        frame(self.cx);
        preview.read_with(self.cx, |preview, _| preview.top())
    }

    fn mode(&mut self, mode: Mode) {
        let page = self.page.clone();
        page.update_in(self.cx, |page, window, cx| page.set_mode(mode, window, cx));
        frame(self.cx);
        frame(self.cx);
    }

    fn source_scroll(&mut self) -> gpui::Pixels {
        self.page.read_with(self.cx, |page, cx| {
            let open = page.open.as_ref().unwrap();
            open.text.state.read(cx).scroll_offset().y
        })
    }
}

#[gpui::test]
fn a_long_skill_opens_at_its_first_line_and_a_reload_keeps_the_place(cx: &mut TestAppContext) {
    let base = base("long");
    let file = base.join("claude/skills/long/SKILL.md");
    put(file.clone(), &long_skill("Fin"));
    let mut opened = open(&base, cx);
    let top = (0, gpui::px(0.));
    for id in ["user:long", "ideuh:ideuh", "user:long"] {
        opened.select(id);
        assert_eq!(opened.preview_top(), top, "{id}");
        opened.mode(Mode::Split);
        assert_eq!(opened.preview_top(), top, "{id}");
        assert_eq!(opened.source_scroll(), gpui::px(0.), "{id}");
        opened.mode(Mode::Source);
        assert_eq!(opened.source_scroll(), gpui::px(0.), "{id}");
        opened.mode(Mode::Preview);
        assert_eq!(opened.preview_top(), top, "{id}");
    }

    // La description se lit dans son cadre, qui grandit sans prendre l'aperçu.
    opened.mode(Mode::Split);
    let header = opened.cx.debug_bounds("en-tete-du-skill").unwrap();
    let window = opened.cx.update(|window, _| window.viewport_size());
    assert!(header.size.height > gpui::px(140.), "{header:?}");
    assert!(header.size.height < window.height / 2., "{header:?}");

    // Rechargé après un changement sur le disque : la position reste.
    opened.mode(Mode::Source);
    let state = opened.page.read_with(opened.cx, |page, _| {
        page.open.as_ref().unwrap().text.state.clone()
    });
    state.update(opened.cx, |state, cx| {
        state.set_scroll_offset(gpui::point(gpui::px(0.), gpui::px(-200.)), cx)
    });
    frame(opened.cx);
    let before = opened.source_scroll();
    assert!(before < gpui::px(0.));
    std::fs::write(&file, long_skill("Autre fin")).unwrap();
    let page = opened.page.clone();
    page.update(opened.cx, |page, cx| page.refresh(cx));
    wait(opened.cx, "rechargé", |cx| {
        state.read_with(cx, |state, _| {
            state.value().contains("Autre fin").then_some(())
        })
    });
    frame(opened.cx);
    assert_eq!(opened.source_scroll(), before);
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn a_user_skill_is_saved_and_a_plugin_skill_is_read_only(cx: &mut TestAppContext) {
    let base = base("origines");
    let mine = base.join("claude/skills/perso/SKILL.md");
    put(mine.clone(), MINE);
    // Installé hors de `plugins/`, et aussi atteint par un lien parmi les skills de l'utilisateur.
    let plugin = base.join("ailleurs/p");
    let theirs = plugin.join("skills/s/SKILL.md");
    put(theirs.clone(), MINE);
    let installed = serde_json::json!({ "plugins": { "p@m": [{ "installPath": plugin }] } });
    put(
        base.join("claude/plugins/installed_plugins.json"),
        &installed.to_string(),
    );
    std::os::unix::fs::symlink(plugin.join("skills/s"), base.join("claude/skills/lien")).unwrap();
    let mut opened = open(&base, cx);
    let ids: Vec<_> = opened.page.read_with(opened.cx, |page, cx| {
        page.shown(cx).iter().map(|e| e.id.clone()).collect()
    });
    assert_eq!(
        ids,
        [
            "ideuh:ideuh",
            "user:lien",
            "user:perso",
            "project:essai",
            "plugin:p:s"
        ]
    );

    opened.select("user:perso");
    opened.type_text("a");
    let text = opened.text();
    let page = opened.page.clone();
    page.update_in(opened.cx, |page, window, cx| page.save(window, cx));
    if opened.asked() {
        confirm(opened.cx);
    }
    wait(opened.cx, "écrit", |_| {
        (std::fs::read_to_string(&mine).unwrap() == text).then_some(())
    });
    wait(opened.cx, "plus rien à enregistrer", |cx| {
        page.read_with(cx, |page, _| (!page.is_dirty()).then_some(()))
    });

    for id in ["plugin:p:s", "user:lien"] {
        opened.select(id);
        assert!(
            opened.cx.debug_bounds("enregistrer-le-skill").is_none(),
            "{id}"
        );
        opened.type_text("a");
        assert_eq!(opened.text(), MINE, "{id}");
        assert!(!opened.dirty(), "{id}");
    }
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), MINE);
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn keeping_my_version_removes_the_mark_and_keeps_the_text(cx: &mut TestAppContext) {
    let base = base("garder");
    let file = base.join("config/skills/ideuh/SKILL.md");
    put(file.clone(), MINE);
    put(file.with_file_name("shipped.sha256"), "ancienne");
    let mut opened = open(&base, cx);
    opened.select("ideuh:ideuh");
    let update = |cx: &mut VisualTestContext, page: &Entity<SkillsPage>| {
        page.read_with(cx, |page, _| {
            page.open.as_ref().unwrap().entry.update_available
        })
    };
    let page = opened.page.clone();
    assert!(update(opened.cx, &page));
    let button = opened.cx.debug_bounds("garder-ma-version").unwrap();
    opened
        .cx
        .simulate_click(button.center(), gpui::Modifiers::default());
    wait(opened.cx, "repère retiré", |cx| {
        (!update(cx, &page)).then_some(())
    });
    frame(opened.cx);
    assert!(opened.cx.debug_bounds("garder-ma-version").is_none());
    assert_eq!(opened.text(), MINE);
    assert!(!opened.dirty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);
    let _ = std::fs::remove_dir_all(base);
}

/// En-tête long, que l'aperçu ne montre pas, puis des paragraphes numérotés.
fn linked_skill() -> String {
    let description: String = (0..12).map(|n| format!("  ligne {n}\n")).collect();
    let body: String = (0..150).map(|n| format!("Paragraphe {n}\n\n")).collect();
    format!("---\nname: long\ndescription: |\n{description}---\n\n# Long\n\n{body}")
}

/// Ligne du fichier où est le paragraphe `n`, à partir de 0.
fn line_of(text: &str, n: usize) -> f32 {
    let wanted = format!("Paragraphe {n}");
    text.lines().position(|line| line == wanted).unwrap() as f32
}

impl Opened<'_> {
    fn source_line(&mut self) -> f32 {
        self.page.read_with(self.cx, |page, cx| {
            let height = page.editor.read(cx).text_line_height();
            let open = page.open.as_ref().unwrap();
            scrolled_line(open.text.state.read(cx), height)
        })
    }

    fn preview_line(&mut self) -> f32 {
        self.page.read_with(self.cx, |page, cx| {
            let preview = page.open.as_ref().unwrap().preview.read(cx);
            preview.top_line().unwrap_or(-1.)
        })
    }

    /// Molette au milieu d'une moitié : 0.25 pour la source, 0.75 pour l'aperçu.
    fn wheel(&mut self, side: f32, pixels: f32) {
        let link = self.cx.debug_bounds("defilement-lie").unwrap();
        let position = gpui::point(
            link.left() + link.size.width * side,
            link.top() + link.size.height * 0.75,
        );
        self.cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(pixels))),
            ..Default::default()
        });
        self.settle();
    }

    /// Laisse passer le découpage de l'aperçu et l'alignement.
    fn settle(&mut self) {
        for _ in 0..4 {
            self.cx.executor().advance_clock(Duration::from_millis(150));
            self.cx.run_until_parked();
            frame(self.cx);
        }
    }

    /// Ouvre le skill long et attend son aperçu.
    fn open_linked(&mut self) {
        self.select("user:long");
        self.preview_top();
    }
}

#[gpui::test]
fn the_source_and_the_preview_of_a_skill_scroll_together(cx: &mut TestAppContext) {
    let base = base("lie");
    let text = linked_skill();
    put(base.join("claude/skills/long/SKILL.md"), &text);
    let mut opened = open(&base, cx);
    opened.open_linked();
    opened.mode(Mode::Split);
    opened.settle();
    assert_eq!(opened.source_line(), 0.);
    assert_eq!(opened.preview_top(), (0, gpui::px(0.)));

    // La source mène.
    opened.wheel(0.25, -2000.);
    let line = opened.source_line();
    assert!(line > line_of(&text, 0), "{line}");
    let shown = opened.preview_line();
    assert!((shown - line).abs() < 2., "source {line}, aperçu {shown}");
    // Rien ne bouge de soi-même ensuite.
    opened.settle();
    assert_eq!((opened.source_line(), opened.preview_line()), (line, shown));

    // L'aperçu mène.
    opened.wheel(0.75, -1000.);
    let shown = opened.preview_line();
    assert!(shown > line + 5., "{shown}");
    let followed = opened.source_line();
    assert!(
        (followed - shown).abs() < 2.,
        "source {followed}, aperçu {shown}"
    );
    opened.settle();
    assert_eq!(
        (opened.source_line(), opened.preview_line()),
        (followed, shown)
    );

    // Revenu tout en haut de l'aperçu : la source montre aussi l'en-tête.
    opened.wheel(0.75, 100000.);
    assert_eq!(opened.source_line(), 0.);

    // La source dans l'en-tête, que l'aperçu n'a pas : il reste en haut, sans la ramener.
    opened.wheel(0.25, -60.);
    let line = opened.source_line();
    assert!(line > 0. && line < 16., "{line}");
    assert_eq!(opened.preview_top(), (0, gpui::px(0.)));
    opened.settle();
    assert_eq!(opened.source_line(), line);
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn typing_at_the_end_of_a_skill_brings_the_preview_along(cx: &mut TestAppContext) {
    let base = base("saisie");
    let text = linked_skill();
    put(base.join("claude/skills/long/SKILL.md"), &text);
    let mut opened = open(&base, cx);
    opened.open_linked();
    opened.mode(Mode::Split);
    opened.settle();
    // L'aperçu a mené en dernier.
    opened.wheel(0.75, -200.);
    let before = opened.preview_line();

    let page = opened.page.clone();
    page.update_in(opened.cx, |page, window, cx| {
        let state = page.open.as_ref().unwrap().text.state.clone();
        state.focus_handle(cx).focus(window, cx);
    });
    frame(opened.cx);
    opened.cx.simulate_keystrokes("ctrl-end");
    opened.cx.simulate_input("Fin");
    opened.settle();
    assert!(opened.dirty());
    let line = opened.source_line();
    let shown = opened.preview_line();
    assert!(line > line_of(&text, 100), "{line}");
    assert!(shown > before + 100., "source {line}, aperçu {shown}");
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn the_line_read_in_a_skill_follows_the_mode(cx: &mut TestAppContext) {
    let base = base("modes");
    let text = linked_skill();
    put(base.join("claude/skills/long/SKILL.md"), &text);
    let mut opened = open(&base, cx);
    opened.open_linked();
    let wanted = line_of(&text, 60);
    let preview = opened.page.read_with(opened.cx, |page, _| {
        page.open.as_ref().unwrap().preview.clone()
    });
    preview.update(opened.cx, |preview, cx| preview.scroll_to_line(wanted, cx));
    opened.settle();

    for mode in [Mode::Source, Mode::Preview, Mode::Split, Mode::Source] {
        opened.mode(mode);
        opened.settle();
        let line = match mode {
            Mode::Preview => opened.preview_line(),
            _ => opened.source_line(),
        };
        assert!((line - wanted).abs() < 1., "{mode:?} : {line}");
    }
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn the_comparison_with_the_shipped_version_keeps_the_link(cx: &mut TestAppContext) {
    let base = base("comparaison");
    let file = base.join("config/skills/ideuh/SKILL.md");
    put(file.clone(), &linked_skill());
    put(file.with_file_name("shipped.sha256"), "ancienne");
    let mut opened = open(&base, cx);
    opened.select("ideuh:ideuh");
    opened.preview_top();
    opened.mode(Mode::Split);
    let page = opened.page.clone();
    page.update_in(opened.cx, |page, window, cx| {
        page.toggle_shipped(window, cx)
    });
    opened.settle();
    assert!(opened.cx.debug_bounds("version-livree").is_some());

    opened.wheel(0.25, -2000.);
    let (line, shown) = (opened.source_line(), opened.preview_line());
    assert!(line > 20., "{line}");
    assert!((shown - line).abs() < 2., "source {line}, aperçu {shown}");
    let _ = std::fs::remove_dir_all(base);
}

#[gpui::test]
fn keeping_my_version_keeps_an_unsaved_text_that_still_saves(cx: &mut TestAppContext) {
    let base = base("garder-modifie");
    let file = base.join("config/skills/ideuh/SKILL.md");
    put(file.clone(), MINE);
    put(file.with_file_name("shipped.sha256"), "ancienne");
    let mut opened = open(&base, cx);
    opened.select("ideuh:ideuh");
    opened.type_text("a");
    let text = opened.text();
    assert!(opened.dirty());
    let button = opened.cx.debug_bounds("garder-ma-version").unwrap();
    opened
        .cx
        .simulate_click(button.center(), gpui::Modifiers::default());
    let page = opened.page.clone();
    wait(opened.cx, "repère retiré", |cx| {
        page.read_with(cx, |page, _| {
            let update = page.open.as_ref()?.entry.update_available;
            (!update && !page.saving).then_some(())
        })
    });
    frame(opened.cx);
    assert_eq!(opened.text(), text);
    assert!(opened.dirty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);

    page.update_in(opened.cx, |page, window, cx| page.save(window, cx));
    if opened.asked() {
        confirm(opened.cx);
    }
    wait(opened.cx, "écrit", |_| {
        (std::fs::read_to_string(&file).unwrap() == text).then_some(())
    });
    wait(opened.cx, "plus rien à enregistrer", |cx| {
        page.read_with(cx, |page, _| (!page.is_dirty()).then_some(()))
    });
    let _ = std::fs::remove_dir_all(base);
}
