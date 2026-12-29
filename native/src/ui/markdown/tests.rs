//! Structure produite, liens et images, puis l'aperçu dans une fenêtre sans affichage.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::input::Rope;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};

use super::blocks::{Document, Kind, hard_breaks, parse};
use super::images::{Images, data};
use super::links::{Link, Picture, Place};
use super::{Preview, is_markdown};
use crate::app;

const SAMPLE: &str = "\
---
titre: essai
---

# Un titre `codé`

Du **gras** et un [lien][doc].

- [x] fait
- [ ] à faire
  - dessous

| a | b |
|---|---|
| 1 | 2 |

```rust
# pas un titre
fn main() {}
```

> citation

***

<script>alert(1)</script>

<!-- caché -->

# Un titre codé

[doc]: guide/page.md \"Le guide\"
";

fn outline(document: &Document) -> Vec<(usize, Kind)> {
    let blocks = document.blocks.iter();
    blocks.map(|b| (b.line, b.kind.clone())).collect()
}

#[test]
fn a_document_is_cut_into_blocks_at_their_lines() {
    let document = parse(SAMPLE);
    let expected = [
        (0, Kind::Metadata),
        (4, Kind::Heading(1, "un-titre-codé".into())),
        (6, Kind::Paragraph),
        (8, Kind::List),
        (12, Kind::Table),
        (16, Kind::Code("rust".into())),
        (21, Kind::Quote),
        (23, Kind::Rule),
        (25, Kind::Html),
        (29, Kind::Heading(1, "un-titre-codé-1".into())),
    ];
    assert_eq!(outline(&document), expected);
    let source = |index: usize| document.blocks[index].source.to_string();
    assert_eq!(source(0), "````yaml\ntitre: essai\n````");
    // Le bloc emporte la définition de son lien, dessiné sans le reste du document.
    assert_eq!(
        source(2),
        "Du **gras** et un [lien][doc].\n\n[doc]: guide/page.md \"Le guide\""
    );
    assert_eq!(source(3), "- [x] fait\n- [ ] à faire\n  - dessous");
    assert_eq!(source(8), "<script>alert(1)</script>");
    assert_eq!(document.anchor("un-titre-codé-1"), Some(9));
    assert_eq!(parse("").blocks, []);
    // Fins de ligne de Windows.
    let crlf = parse(&SAMPLE.replace('\n', "\r\n"));
    assert_eq!(outline(&crlf), expected);
}

#[test]
fn a_long_list_is_drawn_in_pieces() {
    let items: String = (0..150).map(|i| format!("  1. élément {i}\n")).collect();
    let document = parse(&format!("Avant\n\n{items}"));
    assert_eq!(
        outline(&document),
        [
            (0, Kind::Paragraph),
            (2, Kind::List),
            (62, Kind::List),
            (122, Kind::List)
        ]
    );
    // Le retrait et la numérotation continuent.
    assert!(document.blocks[2].source.starts_with("  61. élément 60\n"));
    assert!(
        document.blocks[3]
            .source
            .starts_with("  121. élément 120\n")
    );
    assert!(document.blocks[3].source.ends_with("élément 149"));
}

#[test]
fn lines_and_blocks_answer_each_other() {
    let document = parse("# a\n\nun\ndeux\n\nfin");
    assert_eq!(document.at_line(0.), Some((0, 0.)));
    assert_eq!(document.at_line(3.5), Some((1, 0.5)));
    assert_eq!(document.line_at(1, 0.5), Some(3.5));
    assert_eq!(document.at_line(99.), Some((2, 1.)));
    assert_eq!(parse("").at_line(0.), None);
}

#[test]
fn an_edit_changes_only_its_blocks() {
    let old = parse("a\n\nb\n\nc");
    let ranges = |text: &str| parse(text).changed_from(&old);
    assert_eq!(ranges("a\n\nB\n\nc"), (1..2, 1..2));
    assert_eq!(ranges("a\n\nx\n\nb\n\nc"), (1..1, 1..2));
    assert_eq!(ranges("a\n\nc"), (1..2, 1..1));
    assert_eq!(ranges("a\n\nb\n\nc"), (3..3, 3..3));
}

#[test]
fn messages_keep_their_line_breaks() {
    let text = "un\ndeux\n\n```sh\nls\n~~~\n\npwd\n```\nfin";
    assert_eq!(
        hard_breaks(text),
        "un  \ndeux\n\n```sh\nls\n~~~\n\npwd\n```\nfin"
    );
}

#[test]
fn links_open_the_web_a_heading_or_a_file() {
    let root = PathBuf::from(if cfg!(windows) { "C:\\p" } else { "/p" });
    let place = Place::of(&root.join("docs").join("lisez.md"), Some(&root));
    let file = |parts: &[&str], line| {
        let path = parts
            .iter()
            .fold(root.clone(), |path, part| path.join(part));
        Some(Link::File(path, line))
    };
    let web = |url: &str| Some(Link::Web(url.into()));
    assert_eq!(place.link("https://a.fr/x#y"), web("https://a.fr/x#y"));
    assert_eq!(place.link("mailto:a@b.fr"), web("mailto:a@b.fr"));
    assert_eq!(place.link("//a.fr/x"), web("https://a.fr/x"));
    assert_eq!(
        place.link("#un-titre%20"),
        Some(Link::Anchor("un-titre ".into()))
    );
    assert_eq!(place.link("suite.md"), file(&["docs", "suite.md"], None));
    assert_eq!(
        place.link("./a%20b/%C3%A9t%C3%A9.md?x=1#ancre"),
        file(&["docs", "a b", "été.md"], None)
    );
    assert_eq!(
        place.link("../src/main.rs#L12-L20"),
        file(&["src", "main.rs"], Some(12))
    );
    assert_eq!(place.link("/README.md"), file(&["README.md"], None));
    let absolute = root.join("a.md");
    assert_eq!(
        place.link(&absolute.to_string_lossy()),
        Some(Link::File(absolute, None))
    );
    // Rien d'autre ne s'ouvre.
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "vscode://x",
        "",
    ] {
        assert_eq!(place.link(url), None, "{url}");
    }
}

#[test]
fn images_come_from_the_disk_next_to_the_document() {
    let root = PathBuf::from(if cfg!(windows) { "C:\\p" } else { "/p" });
    let place = Place::of(&root.join("docs").join("lisez.md"), Some(&root));
    let path = |url: &str| match place.image(url) {
        Some(Picture::File(path)) => Some(path),
        _ => None,
    };
    let image = root.join("img").join("vue 1.png");
    assert_eq!(path("../img/vue%201.png"), Some(image.clone()));
    assert_eq!(path("/img/vue%201.png"), Some(image));
    for url in ["https://a.fr/x.png", "data:image/png;base64,AAAA"] {
        assert_eq!(path(url), None, "{url}");
    }
    assert_eq!(place.image("https://a.fr/x.png"), None);
    assert_eq!(place.image("//a.fr/x.png"), None);
}

#[test]
fn data_urls_carry_their_content() {
    let text = |url: &str| data(url).map(|bytes| String::from_utf8(bytes).unwrap());
    assert_eq!(text("data:a/b;base64,YWJjZA=="), Some("abcd".into()));
    assert_eq!(text("data:a/b;BASE64,YWJj%0AZGU"), Some("abcde".into()));
    assert_eq!(text("data:image/svg+xml,%3Csvg/%3E"), Some("<svg/>".into()));
    assert_eq!(data("data:a/b;base64,*"), None);
    assert_eq!(data("data:a/b"), None);
}

#[test]
fn markdown_files_are_known_by_their_extension() {
    for name in ["a.md", "b.MARKDOWN", "c.mdx"] {
        assert!(is_markdown(Path::new(name)), "{name}");
    }
    assert!(!is_markdown(Path::new("md")));
    assert!(!is_markdown(Path::new("a.rs")));
}

/// Un projet ouvert, et un document à sa racine.
fn project() -> (tempfile::TempDir, PathBuf, Core) {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap();
    let settings = SettingsState::new(Settings::default());
    let (core, _) = app::core(AppPaths::under(base.path()), settings);
    ideuh_core::tabs::open_folder(&core, Some(&root)).unwrap();
    (base, root, core)
}

fn picture(path: &Path, width: u32) {
    image::RgbaImage::new(width, 4).save(path).unwrap();
}

fn show<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Preview>, &'a mut VisualTestContext) {
    let (_base, root, core) = project();
    show_in(&root, core, text, cx)
}

fn show_in<'a>(
    root: &Path,
    core: Core,
    text: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Preview>, &'a mut VisualTestContext) {
    cx.update(gpui_component::init);
    let place = Place::of(&root.join("doc.md"), Some(root));
    let images = cx.new(|cx| Images::new(core, cx));
    let preview = cx.new(|_| Preview::new(place, images));
    let (_, cx) = cx.add_window_view({
        let preview = preview.clone();
        |window, cx| Root::new(preview, window, cx)
    });
    preview.update(cx, |preview, cx| preview.set_text(Rope::from(text), cx));
    settle(cx);
    (preview, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            let drawn = window.draw(cx);
            drawn.clear(cx);
        });
    }
}

#[gpui::test]
fn every_kind_of_block_is_drawn(cx: &mut TestAppContext) {
    let (preview, cx) = show(SAMPLE, cx);
    let (drawn, blocks) = preview.read_with(cx, |p, _| (p.measured(), p.document().blocks.len()));
    assert_eq!(drawn, blocks);
}

#[gpui::test]
fn the_preview_goes_to_lines_and_headings(cx: &mut TestAppContext) {
    let mut text: String = (0..200)
        .map(|i| format!("Paragraphe {i}\nsuite\n\n"))
        .collect();
    text.push_str("## La fin\n\n");
    text.push_str(&"dernier\n\n".repeat(80));
    let (preview, cx) = show(&text, cx);
    let top = |cx: &mut VisualTestContext| preview.read_with(cx, |p, _| p.top_line().unwrap());
    // Seuls les blocs proches de l'écran sont mesurés.
    assert!(preview.read_with(cx, |p, _| p.measured()) < 100);

    // Un bloc jamais dessiné : sa hauteur n'est connue qu'ensuite.
    preview.update(cx, |p, cx| p.scroll_to_line(301.5, cx));
    settle(cx);
    assert!((top(cx) - 301.5).abs() < 0.1, "{}", top(cx));
    preview.update(cx, |p, cx| p.scroll_to_line(31.5, cx));
    settle(cx);
    assert!((top(cx) - 31.5).abs() < 0.1, "{}", top(cx));

    preview.update(cx, |p, cx| p.follow("#la-fin", cx));
    settle(cx);
    assert!((top(cx) - 600.).abs() < 0.1, "{}", top(cx));

    // Un paragraphe ajouté au début ne déplace pas ce qui est lu.
    let text = format!("Nouveau\n\n{text}");
    preview.update(cx, |p, cx| p.set_text(Rope::from(text.as_str()), cx));
    settle(cx);
    assert!((top(cx) - 602.).abs() < 0.1, "{}", top(cx));
}

#[gpui::test]
fn images_are_read_again_when_the_disk_changes(cx: &mut TestAppContext) {
    let (_base, root, core) = project();
    let (a, b) = (root.join("a.png"), root.join("img").join("b.png"));
    picture(&a, 10);
    let (preview, cx) = show_in(&root, core, "![a](a.png)\n\n![b](img/b.png)", cx);
    let images = preview.read_with(cx, |p, _| p.images().clone());
    let width = |path: &Path, cx: &mut VisualTestContext| {
        let width = images.read_with(cx, |i, _| i.width(path));
        width.expect("image lue").ok()
    };
    let changed = |path: &Path, cx: &mut VisualTestContext| {
        images.update(cx, |i, cx| i.disk_changed(&[path.slash()], cx));
        settle(cx);
    };
    assert_eq!((width(&a, cx), width(&b, cx)), (Some(10), None));

    // Modifiée, puis créée (le dossier est annoncé), puis supprimée.
    picture(&a, 20);
    settle(cx);
    assert_eq!(width(&a, cx), Some(10), "rien n'est annoncé");
    changed(&a, cx);
    assert_eq!(width(&a, cx), Some(20));
    std::fs::create_dir(root.join("img")).unwrap();
    picture(&b, 30);
    changed(&root.join("img"), cx);
    assert_eq!(width(&b, cx), Some(30));
    std::fs::remove_file(&a).unwrap();
    changed(&a, cx);
    assert_eq!((width(&a, cx), width(&b, cx)), (None, Some(30)));
}

#[gpui::test]
fn images_outside_the_project_are_not_read(cx: &mut TestAppContext) {
    let (base, root, core) = project();
    picture(&base.path().join("dehors.png"), 10);
    picture(&root.join("dedans.png"), 10);
    let text = "![a](../dehors.png) ![b](dedans.png)";
    let (preview, cx) = show_in(&root, core, text, cx);
    let images = preview.read_with(cx, |p, _| p.images().clone());
    let outside = root.parent().unwrap().join("dehors.png");
    images.read_with(cx, |images, _| {
        assert!(images.width(&outside).unwrap().is_err());
        assert_eq!(images.width(&root.join("dedans.png")), Some(Ok(10)));
    });
}

#[gpui::test]
fn images_are_bounded_and_leave_with_the_preview(cx: &mut TestAppContext) {
    let (_base, root, core) = project();
    let place = Place::of(&root.join("doc.md"), Some(&root));
    let mut text = String::new();
    for i in 0..3 {
        picture(&root.join(format!("{i}.png")), 10);
        text.push_str(&format!("![{i}]({i}.png)\n\n"));
    }
    cx.update(gpui_component::init);
    // Deux images de 10 x 4 pixels y tiennent.
    let images = cx.new(|cx| {
        let mut images = Images::new(core, cx);
        images.set_budget(2 * 10 * 4 * 4);
        images
    });
    let preview = cx.new(|_| Preview::new(place, images.clone()));
    let shown = cx.new(|_| Holder(Some(preview.clone())));
    let (_, cx) = cx.add_window_view({
        let shown = shown.clone();
        |window, cx| Root::new(shown, window, cx)
    });
    preview.update(cx, |p, cx| p.set_text(Rope::from(text.as_str()), cx));
    settle(cx);
    let held = images.read_with(cx, |i, _| i.pictures());
    assert_eq!(held.len(), 2);
    let kept: Vec<_> = held.iter().map(std::sync::Arc::downgrade).collect();
    drop(held);

    let weak = images.downgrade();
    drop((preview, images));
    shown.update(cx, |shown, cx| {
        shown.0 = None;
        cx.notify();
    });
    settle(cx);
    assert!(weak.upgrade().is_none());
    assert!(kept.iter().all(|image| image.upgrade().is_none()));
}

/// Montre un aperçu, tant qu'il en a un.
struct Holder(Option<Entity<Preview>>);

impl gpui::Render for Holder {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement, Styled};
        gpui::div().size_full().children(self.0.clone())
    }
}
