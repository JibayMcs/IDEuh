//! Structure produite, liens et images, puis l'aperçu dans une fenêtre sans affichage.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Entity, ImageSource, Resource, TestAppContext, VisualTestContext};
use gpui_component::Root;
use gpui_component::input::Rope;

use super::blocks::{Document, Kind, hard_breaks, parse};
use super::links::{Link, Place};
use super::{Preview, is_markdown};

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
    let path = |url: &str| match place.image(&url.to_string().into()) {
        ImageSource::Resource(Resource::Path(path)) => Some(path.to_path_buf()),
        _ => None,
    };
    let image = root.join("img").join("vue 1.png");
    assert_eq!(path("../img/vue%201.png"), Some(image.clone()));
    assert_eq!(path("/img/vue%201.png"), Some(image));
    for url in ["https://a.fr/x.png", "data:image/png;base64,AAAA"] {
        assert_eq!(path(url), None, "{url}");
    }
}

#[test]
fn markdown_files_are_known_by_their_extension() {
    for name in ["a.md", "b.MARKDOWN", "c.mdx"] {
        assert!(is_markdown(Path::new(name)), "{name}");
    }
    assert!(!is_markdown(Path::new("md")));
    assert!(!is_markdown(Path::new("a.rs")));
}

fn show<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Preview>, &'a mut VisualTestContext) {
    cx.update(gpui_component::init);
    let preview = cx.new(|_| Preview::new(Place::default()));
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
