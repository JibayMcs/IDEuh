//! Rendu de la grille : on copie les cellules visibles sous le verrou de l'émulateur, puis on
//! met en forme et on peint sans le tenir.

use std::sync::atomic::Ordering;
use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, BorderStyle, Bounds, CursorStyle, DispatchPhase, ElementInputHandler, Entity, Font,
    FontFeatures, FontStyle, FontWeight, Hitbox, HitboxBehavior, Hsla, IntoElement, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, ShapedLine, SharedString,
    StrikethroughStyle, Styled, TextAlign, TextRun, UnderlineStyle, Window, canvas, fill, outline,
    point, px, rgb, size,
};
use gpui_component::ActiveTheme;

use super::colors::{self, Palette};
use super::links::Link;
use super::search::Search;
use super::session::{GridSize, Session};
use super::view::TerminalView;
use crate::fonts;

/// Marge entre le bord du volet et la grille.
const PADDING: f32 = 4.;

/// Position et dimensions de la grille à l'écran, pour situer la souris et le curseur.
#[derive(Debug, Clone, Copy, Default)]
pub struct Geometry {
    pub origin: Point<Pixels>,
    pub cell_width: Pixels,
    pub line_height: Pixels,
    pub columns: usize,
    pub lines: usize,
}

impl Geometry {
    /// Cellule sous le pointeur (bornée à la grille) et moitié droite ou non de la cellule.
    pub fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, bool) {
        let x = ((position.x - self.origin.x) / self.cell_width).max(0.);
        let y = ((position.y - self.origin.y) / self.line_height).max(0.);
        let column = (x as usize).min(self.columns.saturating_sub(1));
        let line = (y as usize).min(self.lines.saturating_sub(1));
        (column, line, x - column as f32 > 0.5)
    }

    fn cell(&self, line: usize, column: usize, width: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(
                self.origin.x + self.cell_width * column as f32,
                self.origin.y + self.line_height * line as f32,
            ),
            size(self.cell_width * width as f32, self.line_height),
        )
    }
}

#[derive(Clone, PartialEq)]
struct Style {
    fg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    wavy: bool,
    strikeout: bool,
}

struct SnapCell {
    column: usize,
    c: char,
    zero_width: Option<String>,
    wide: bool,
    bg: u32,
    style: Style,
}

struct Cursor {
    line: usize,
    column: usize,
    shape: CursorShape,
    wide: bool,
    color: u32,
}

struct Snapshot {
    lines: Vec<Vec<SnapCell>>,
    cursor: Option<Cursor>,
    display_offset: usize,
    history: usize,
    over_link: bool,
}

fn snapshot(
    session: &Session,
    link: Option<&Link>,
    search: Option<&mut Search>,
    palette: &Palette,
) -> Snapshot {
    // Baissé avant de lire : une sortie arrivée ensuite redemandera une image.
    session.dirty.store(false, Ordering::Release);
    let emulator = session.emulator.lock();
    let term = &emulator.term;
    let display_offset = term.grid().display_offset();
    let found = search.map_or_else(Vec::new, |search| search.visible(term));

    let content = term.renderable_content();
    let mut lines: Vec<Vec<SnapCell>> = (0..term.screen_lines())
        .map(|_| Vec::with_capacity(term.columns()))
        .collect();
    for indexed in content.display_iter {
        let cell = indexed.cell;
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let line = indexed.point.line.0 + display_offset as i32;
        let Some(row) = usize::try_from(line).ok().and_then(|l| lines.get_mut(l)) else {
            continue;
        };
        let (fg, mut bg) =
            colors::cell_colors(cell.fg, cell.bg, cell.flags, content.colors, palette);
        if content.selection.is_some_and(|s| s.contains(indexed.point)) {
            bg = palette.selection;
        } else if found.iter().any(|found| found.contains(&indexed.point)) {
            bg = palette.found;
        }
        let hovered = link.is_some_and(|l| l.start <= indexed.point && indexed.point <= l.end);
        row.push(SnapCell {
            column: indexed.point.column.0,
            c: if cell.flags.contains(Flags::HIDDEN) || cell.c == '\t' {
                ' '
            } else {
                cell.c
            },
            zero_width: cell.zerowidth().map(|z| z.iter().collect()),
            wide: cell.flags.contains(Flags::WIDE_CHAR),
            bg,
            style: Style {
                fg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: hovered || cell.flags.intersects(Flags::ALL_UNDERLINES),
                wavy: cell.flags.contains(Flags::UNDERCURL),
                strikeout: cell.flags.contains(Flags::STRIKEOUT),
            },
        });
    }

    let cursor_line = content.cursor.point.line.0 + display_offset as i32;
    let cursor = usize::try_from(cursor_line)
        .ok()
        .filter(|&line| line < term.screen_lines())
        .filter(|_| content.cursor.shape != CursorShape::Hidden)
        .map(|line| Cursor {
            line,
            column: content.cursor.point.column.0,
            shape: content.cursor.shape,
            wide: term.grid()[content.cursor.point]
                .flags
                .contains(Flags::WIDE_CHAR),
            color: content.colors[alacritty_terminal::vte::ansi::NamedColor::Cursor]
                .map_or(palette.cursor, colors::pack),
        });

    Snapshot {
        lines,
        cursor,
        display_offset,
        history: term.grid().history_size(),
        over_link: link.is_some(),
    }
}

/// Mise en forme d'un morceau de ligne dont toutes les cellules ont le même style.
fn shape(
    window: &Window,
    base: &Font,
    font_size: Pixels,
    text: String,
    style: &Style,
    cell_width: Option<Pixels>,
) -> ShapedLine {
    let mut font = base.clone();
    if style.bold {
        font.weight = FontWeight::BOLD;
    }
    if style.italic {
        font.style = FontStyle::Italic;
    }
    let color: Hsla = rgb(style.fg).into();
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: style.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: style.wavy,
        }),
        strikethrough: style.strikeout.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: Some(color),
        }),
    };
    window
        .text_system()
        .shape_line(SharedString::from(text), font_size, &[run], cell_width)
}

struct Prepared {
    palette: &'static Palette,
    started: Instant,
    geometry: Geometry,
    hitbox: Hitbox,
    backgrounds: Vec<(Bounds<Pixels>, u32)>,
    texts: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<(Bounds<Pixels>, CursorShape, u32, Option<ShapedLine>)>,
    preedit: Option<(Point<Pixels>, ShapedLine)>,
    scrollbar: Option<Bounds<Pixels>>,
    over_link: bool,
}

pub fn grid(view: Entity<TerminalView>) -> impl IntoElement {
    let painted = view.clone();
    canvas(
        move |bounds, window, cx| prepare(&view, bounds, window, cx),
        move |bounds, prepared, window, cx| paint(&painted, bounds, prepared, window, cx),
    )
    .size_full()
}

fn prepare(
    view: &Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Prepared {
    let started = Instant::now();
    let (style, light) = {
        let view = view.read(cx);
        (view.style.clone(), view.light(cx))
    };
    let palette = colors::palette(light);
    let requested = style
        .font_family
        .unwrap_or_else(|| cx.theme().mono_font_family.clone());
    // Famille absente : une autre police à chasse fixe, jamais le repli proportionnel de gpui.
    let family = fonts::resolve(&requested, cx);
    let font = Font {
        features: FontFeatures::disable_ligatures(),
        ..gpui::font(family)
    };
    let font_size = style.font_size.map_or(cx.theme().mono_font_size, px);
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&font);
    let cell_width = text_system
        .advance(font_id, font_size, 'm')
        .map_or(font_size * 0.6, |advance| advance.width);
    // Hauteur entière : les traits de cadre de deux lignes successives se rejoignent.
    let line_height = (font_size * 1.2).round();

    let columns = ((bounds.size.width - px(2. * PADDING)) / cell_width).max(2.) as usize;
    let lines = (bounds.size.height / line_height).max(1.) as usize;
    let geometry = Geometry {
        origin: bounds.origin + point(px(PADDING), px(0.)),
        cell_width,
        line_height,
        columns,
        lines,
    };
    let grid_size = GridSize {
        columns: u16::try_from(columns).unwrap_or(u16::MAX),
        lines: u16::try_from(lines).unwrap_or(u16::MAX),
        cell_width: f32::from(cell_width).round() as u16,
        cell_height: f32::from(line_height) as u16,
    };

    let mouse = window.mouse_position();
    let hover = (window.modifiers().secondary(cx) && bounds.contains(&mouse)).then_some(mouse);

    let (snapshot, marked, focused) = view.update(cx, |view, cx| {
        view.geometry = geometry;
        view.ensure_session(grid_size, window, cx);
        if let Some(session) = &view.session {
            session.set_light(light);
            session.resize(grid_size);
        }
        let link = hover.and_then(|position| view.link_under(position));
        let search = view.search.as_mut();
        let snapshot = view
            .session
            .as_ref()
            .map(|session| snapshot(session, link.as_ref(), search, palette));
        (snapshot, view.marked.clone(), view.focus.is_focused(window))
    });

    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
    let mut prepared = Prepared {
        palette,
        started,
        geometry,
        hitbox,
        backgrounds: Vec::new(),
        texts: Vec::new(),
        cursor: None,
        preedit: None,
        scrollbar: None,
        over_link: false,
    };
    let Some(snapshot) = snapshot else {
        return prepared;
    };

    for (line, cells) in snapshot.lines.iter().enumerate() {
        // Fonds : les cellules voisines de même couleur forment un seul rectangle.
        let mut background: Option<(usize, usize, u32)> = None;
        for cell in cells {
            let width = if cell.wide { 2 } else { 1 };
            match &mut background {
                Some((start, length, bg)) if *bg == cell.bg && *start + *length == cell.column => {
                    *length += width;
                }
                _ => {
                    if let Some((start, length, bg)) = background.take() {
                        prepared
                            .backgrounds
                            .push((geometry.cell(line, start, length), bg));
                    }
                    if cell.bg != palette.background {
                        background = Some((cell.column, width, cell.bg));
                    }
                }
            }
        }
        if let Some((start, length, bg)) = background {
            prepared
                .backgrounds
                .push((geometry.cell(line, start, length), bg));
        }

        // Texte : un morceau par suite de cellules simples de même style. Les caractères larges
        // et les caractères combinés sont mis en forme seuls, pour rester sur la grille.
        let mut index = 0;
        while index < cells.len() {
            let first = &cells[index];
            let decorated = first.style.underline || first.style.strikeout;
            if first.c == ' ' && !decorated && first.zero_width.is_none() {
                index += 1;
                continue;
            }
            let mut text = String::from(first.c);
            if let Some(zero_width) = &first.zero_width {
                text.push_str(zero_width);
            }
            let alone = first.wide || first.zero_width.is_some();
            index += 1;
            while !alone
                && index < cells.len()
                && !cells[index].wide
                && cells[index].zero_width.is_none()
                && cells[index].style == first.style
            {
                text.push(cells[index].c);
                index += 1;
            }
            let origin = geometry.cell(line, first.column, 1).origin;
            let shaped = shape(
                window,
                &font,
                font_size,
                text,
                &first.style,
                (!alone).then_some(cell_width),
            );
            prepared.texts.push((origin, shaped));
        }
    }

    if let Some(cursor) = &snapshot.cursor {
        let shape_kind = if focused {
            cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        let area = geometry.cell(cursor.line, cursor.column, if cursor.wide { 2 } else { 1 });
        // Sous un curseur plein, le caractère est redessiné en couleur de fond.
        let glyph = (shape_kind == CursorShape::Block)
            .then(|| {
                snapshot.lines[cursor.line]
                    .iter()
                    .find(|c| c.column == cursor.column && c.c != ' ')
            })
            .flatten()
            .map(|cell| {
                let style = Style {
                    fg: palette.background,
                    ..cell.style.clone()
                };
                shape(window, &font, font_size, cell.c.to_string(), &style, None)
            });
        prepared.cursor = Some((area, shape_kind, cursor.color, glyph));
    }

    // Composition en cours (touche morte, IME) : affichée à la place du curseur.
    if let Some(marked) = marked.filter(|m| !m.is_empty()) {
        let (line, column) = snapshot
            .cursor
            .as_ref()
            .map_or((0, 0), |c| (c.line, c.column));
        let style = Style {
            fg: palette.foreground,
            bold: false,
            italic: false,
            underline: true,
            wavy: false,
            strikeout: false,
        };
        let shaped = shape(window, &font, font_size, marked, &style, None);
        prepared.preedit = Some((geometry.cell(line, column, 1).origin, shaped));
    }

    if snapshot.display_offset > 0 {
        let total = (snapshot.history + lines) as f32;
        let height = (bounds.size.height * (lines as f32 / total)).max(px(16.));
        let travel = bounds.size.height - height;
        let above = (snapshot.history - snapshot.display_offset) as f32;
        let top = travel * (above / snapshot.history.max(1) as f32);
        prepared.scrollbar = Some(Bounds::new(
            point(bounds.right() - px(4.), bounds.top() + top),
            size(px(3.), height),
        ));
    }

    prepared.over_link = snapshot.over_link;
    prepared
}

fn paint(
    view: &Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    prepared: Prepared,
    window: &mut Window,
    cx: &mut App,
) {
    let line_height = prepared.geometry.line_height;
    let palette = prepared.palette;
    window.paint_quad(fill(bounds, rgb(palette.background)));
    for (area, color) in prepared.backgrounds {
        window.paint_quad(fill(area, rgb(color)));
    }
    // Une erreur de peinture d'un glyphe ne concerne que lui : l'image continue.
    for (origin, text) in &prepared.texts {
        let _ = text.paint(*origin, line_height, TextAlign::Left, None, window, cx);
    }
    if let Some((area, shape_kind, color, glyph)) = prepared.cursor {
        let color = rgb(color);
        match shape_kind {
            CursorShape::Block => window.paint_quad(fill(area, color)),
            CursorShape::HollowBlock => {
                window.paint_quad(outline(area, color, BorderStyle::Solid));
            }
            CursorShape::Underline => window.paint_quad(fill(
                Bounds::new(
                    point(area.left(), area.bottom() - px(2.)),
                    size(area.size.width, px(2.)),
                ),
                color,
            )),
            CursorShape::Beam => window.paint_quad(fill(
                Bounds::new(area.origin, size(px(2.), area.size.height)),
                color,
            )),
            CursorShape::Hidden => {}
        }
        if let Some(glyph) = glyph {
            let _ = glyph.paint(area.origin, line_height, TextAlign::Left, None, window, cx);
        }
    }
    if let Some((origin, text)) = prepared.preedit {
        let area = Bounds::new(origin, size(text.width, line_height));
        window.paint_quad(fill(area, rgb(palette.background)));
        let _ = text.paint(origin, line_height, TextAlign::Left, None, window, cx);
    }
    if let Some(area) = prepared.scrollbar {
        window.paint_quad(fill(area, rgb(palette.scrollbar)));
    }

    let focus = view.read(cx).focus.clone();
    window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
    let cursor_style = if prepared.over_link {
        CursorStyle::PointingHand
    } else {
        CursorStyle::IBeam
    };
    window.set_cursor_style(cursor_style, &prepared.hitbox);
    listen_mouse(view, prepared.hitbox, window);

    view.update(cx, |view, _| {
        if let Some(bench) = &mut view.bench {
            let geometry = prepared.geometry;
            bench.grid = (geometry.columns as u16, geometry.lines as u16);
            bench.frame(prepared.started);
        }
    });
}

/// Écoute la souris sur toute la fenêtre : un glisser peut sortir du volet.
fn listen_mouse(view: &Entity<TerminalView>, hitbox: Hitbox, window: &mut Window) {
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && area.is_hovered(window) {
            entity.update(cx, |view, cx| view.mouse_down(event, window, cx));
        }
    });
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            let inside = area.is_hovered(window);
            entity.update(cx, |view, cx| view.mouse_move(event, inside, cx));
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble {
            entity.update(cx, |view, cx| view.mouse_up(event, cx));
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
            entity.update(cx, |view, cx| view.scroll_wheel(event, cx));
        }
    });
}

/// Vrai si le programme demande les rapports de souris et que l'utilisateur ne force pas la
/// sélection avec Maj.
pub fn wants_mouse(mode: TermMode, shift: bool) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && !shift
}
