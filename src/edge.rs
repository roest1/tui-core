//! What is a box's edge drawn with, and where does the surface inside it end?
//!
//! The dock and the menu are the same kind of box: a line around a surface
//! that is lighter than the screen. A cell has two colors and such a line
//! needs three, so the line is pictures where the terminal has them and
//! glyphs on the edges of cells where it does not. A `pill` is the same
//! problem in one row: a rounded button is the button and what is behind it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use crate::dock::Look;

pub(crate) const OFF: &str = "\x1b[0m";

/// The colors of a raised box, for the pictures its line is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Paint {
    /// The line while the box has the keys.
    pub lit: [u8; 3],
    /// The line while it does not.
    pub dim: [u8; 3],
    /// The surface.
    pub fill: [u8; 3],
}

/// The edge of one box, with room for `inner` cells between its sides.
pub(crate) struct Edge<'a> {
    inner: usize,
    /// The escape sequence of a line that is glyphs.
    ink: String,
    /// The surface, as an escape sequence, or nothing for the screen's own.
    surface: &'a str,
    line: Line,
    pictured: Option<Pictured>,
    /// The colors the pictures are in: the line's and the surface's.
    painted: Option<([u8; 3], [u8; 3])>,
}

/// What a card is drawn with: a thin line through the middle of its cells, as
/// an outline has, and the fill ending at that line.
///
/// Not an `Edge`, whose line is on the edges of its cells. That one is thicker,
/// and two cards with one row between their lines came out touching.
///
/// Where the terminal draws no pictures the line is glyphs and the fill starts
/// at the next cell.
pub(crate) struct CardEdge {
    pub top: String,
    /// A row of the inside, blank, between its sides.
    pub row: String,
    pub bottom: String,
    /// The left and the right cell of a row, for one whose inside is drawn by
    /// somebody else.
    pub sides: [String; 2],
}

impl CardEdge {
    /// With `inner` cells between its sides, a line in `colour`, one of the
    /// 256, and `fill` inside it, or the screen's own background without one.
    pub fn new(inner: usize, colour: u8, fill: Option<[u8; 3]>) -> Self {
        let pieces = fill.and_then(|fill| {
            let stroke = crate::term_info().color(colour, crate::app::xterm(colour));
            Pictured::of(Weight::Thin, stroke, fill)
        });
        let glyph = |c: &str| format!("\x1b[38;5;{colour}m{c}{OFF}");
        let ([tl, t, tr], [l, r], [bl, b, br]) = match pieces {
            Some(p) => (
                [p.top_left, p.top, p.top_right],
                [p.left, p.right],
                [p.bottom_left, p.bottom, p.bottom_right],
            ),
            None => (
                ["\u{256d}", ROUND.top, "\u{256e}"].map(glyph),
                [ROUND.left, ROUND.right].map(glyph),
                ["\u{2570}", ROUND.bottom, "\u{256f}"].map(glyph),
            ),
        };
        let blank = on(&fill.map_or(String::new(), background), " ".repeat(inner));
        Self {
            top: format!("{tl}{}{tr}", t.repeat(inner)),
            row: format!("{l}{blank}{r}"),
            bottom: format!("{bl}{}{br}", b.repeat(inner)),
            sides: [l, r],
        }
    }
}

impl<'a> Edge<'a> {
    /// In the colors of `look`, its lit one when the box has the keys.
    pub fn new(inner: usize, lit: bool, look: &'a Look) -> Self {
        let raised = !look.surface.is_empty();
        let colour = if lit { look.lit } else { look.dim };
        // The line as pictures, where they can be drawn: the corners are
        // rounded, and every side is one thickness whatever size the cell
        // is. A corner is two cells, so two of them need four.
        let painted = look
            .corners
            .filter(|_| raised && inner >= 2)
            .map(|paint| (if lit { paint.lit } else { paint.dim }, paint.fill));
        Self {
            inner,
            ink: format!("\x1b[0;38;5;{colour}m"),
            surface: &look.surface,
            line: if raised { RAISED } else { ROUND },
            pictured: painted.and_then(|(stroke, fill)| Pictured::of(Weight::Heavy, stroke, fill)),
            painted,
        }
    }

    /// `cells` over the surface, for what is drawn inside the box by itself.
    pub fn on_surface(&self, cells: String) -> String {
        on(self.surface, cells)
    }

    /// A row of the box: `inside`, which is `inner` cells, between its sides.
    pub fn row(&self, inside: String) -> String {
        let inside = self.on_surface(inside);
        let (ink, line) = (&self.ink, &self.line);
        match &self.pictured {
            Some(p) => format!("{OFF}{}{inside}{OFF}{}", p.left, p.right),
            None => format!("{ink}{}{inside}{ink}{}", line.left, line.right),
        }
    }

    pub fn top(&self) -> String {
        let pieces = self.pictured.as_ref();
        self.end(
            pieces.map(|p| [&p.top_left, &p.top, &p.top_right]),
            self.line.top,
            ["\u{256d}", "\u{256e}"],
        )
    }

    pub fn bottom(&self) -> String {
        let pieces = self.pictured.as_ref();
        self.end(
            pieces.map(|p| [&p.bottom_left, &p.bottom, &p.bottom_right]),
            self.line.bottom,
            ["\u{2570}", "\u{256f}"],
        )
    }

    /// `row`, over a raised box of the same colors and not over the screen.
    /// `seam` on the row of that box's top border, whose line goes on up to
    /// this one's sides: whole cells of this box would cut a gap in it.
    pub fn row_over(&self, inside: String, seam: bool) -> String {
        let sides = self
            .lapped(Piece::Left, seam)
            .zip(self.lapped(Piece::Right, seam));
        match sides {
            Some((left, right)) => self.on_surface(format!("{OFF}{left}{OFF}{inside}{OFF}{right}")),
            None => self.row(inside),
        }
    }

    /// `bottom`, over a raised box as `row_over` is. The line is through the
    /// middle of the row, clear of the box's own line and of the text under it.
    pub fn bottom_over(&self, seam: bool) -> String {
        let pieces = (|| {
            Some([
                self.lapped(Piece::BottomLeft, seam)?,
                self.lapped(Piece::Bottom, seam)?.repeat(self.inner - 2),
                self.lapped(Piece::BottomRight, seam)?,
            ])
        })();
        match pieces {
            Some([left, across, right]) => {
                self.on_surface(format!("{OFF}{left}{across}{right}{OFF}"))
            }
            None => self.bottom(),
        }
    }

    fn lapped(&self, which: Piece, seam: bool) -> Option<String> {
        let (stroke, fill) = self.painted?;
        piece(which, Weight::Lapped { seam }, stroke, fill)
    }

    /// The first or the last row: `pieces` where they are pictures, else
    /// `glyph` across, between `corners` on a box with no surface.
    fn end(&self, pieces: Option<[&String; 3]>, glyph: &str, corners: [&str; 2]) -> String {
        let ink = &self.ink;
        if let Some([first, side, last]) = pieces {
            // A corner's picture is the border's cell and the one beside it.
            let between = self.on_surface(side.repeat(self.inner - 2));
            return format!("{OFF}{first}{between}{OFF}{last}");
        }
        let across = format!("{ink}{}", glyph.repeat(self.inner));
        match self.surface.is_empty() {
            true => format!("{ink}{}{across}{ink}{}", corners[0], corners[1]),
            false => self.row(across),
        }
    }
}

/// `color` as the escape sequence of a background.
pub(crate) fn background([r, g, b]: [u8; 3]) -> String {
    format!("\x1b[48;2;{r};{g};{b}m")
}

/// `text` on `surface`, an escape sequence or nothing. What in the text has a
/// surface of its own keeps it.
pub(crate) fn on(surface: &str, text: String) -> String {
    if surface.is_empty() {
        return text;
    }
    let laid = crate::app::laid(text.as_bytes(), surface, 0);
    String::from_utf8_lossy(&laid).into_owned()
}

/// `label` as a button: in `ink` on `fill`, a cell of `fill` on each side of
/// it, with rounded corners where the terminal draws pictures in text and
/// square ones elsewhere. As wide either way.
///
/// Text, for wherever a label goes: a `HeaderItem`, a `Row`, a pane's line.
/// What is behind it shows at the corners.
pub fn pill(label: &str, ink: [u8; 3], fill: [u8; 3]) -> String {
    let [r, g, b] = ink;
    let [fr, fg, fb] = fill;
    let on = format!("\x1b[1;38;2;{r};{g};{b};48;2;{fr};{fg};{fb}m");
    match (
        piece(Piece::CapLeft, Weight::Heavy, fill, fill),
        piece(Piece::CapRight, Weight::Heavy, fill, fill),
    ) {
        (Some(left), Some(right)) => format!("{OFF}{left}{on}{label}{OFF}{right}{OFF}"),
        _ => format!("{on} {label} {OFF}"),
    }
}

/// The four sides of a box: the glyph of its left and right border cells, and
/// the one its top and bottom rows are made of.
struct Line {
    left: &'static str,
    right: &'static str,
    top: &'static str,
    bottom: &'static str,
}

/// A border drawn through the middle of its cells, with rounded corners.
const ROUND: Line = Line {
    left: "\u{2502}",
    right: "\u{2502}",
    top: "\u{2500}",
    bottom: "\u{2500}",
};

/// The line around a raised box, which the surface ends at exactly.
///
/// A cell has two colors, and a line with the screen on one side of it and
/// the surface on the other is three, so the line is on the edge of its cell
/// and the two sides are different cells. Down the sides it is the inner
/// quarter of the border's cell, which is otherwise the screen's. Across the
/// top and bottom it is the outer eighth of a row of the surface, and the rest
/// of that row is the room over and under the text. The corners are square
/// for it: a rounded one is three colors in one cell again.
///
/// A quarter and an eighth because a cell is about twice as tall as it is
/// wide: the two come out the same thickness, near three times a drawn line.
/// An eighth on every side was a hair down the sides and a bar across.
///
/// Where the terminal takes pictures the whole line is pictures instead
/// (`Pictured`): its corners are rounded, which a picture has the colors
/// for, and its sides are one thickness at any size of cell.
///
/// U+1FB87, the right quarter, is from Symbols for Legacy Computing. WezTerm
/// draws it itself (seen 2026-12-23), and a terminal that leaves it to a font
/// without it shows a missing glyph down the left side.
const RAISED: Line = Line {
    left: "\u{1fb87}",
    right: "\u{258e}",
    top: "\u{2594}",
    bottom: "\u{2581}",
};

/// A piece of the line around a raised box that is a picture.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Piece {
    /// A corner: the border's cell and the one beside it.
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    /// A cell of a side, which every cell of that side is.
    Left,
    Right,
    Top,
    Bottom,
    /// The end of a `pill`: filled, with its two outer corners round.
    CapLeft,
    CapRight,
}

/// Which line a piece is of.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Weight {
    /// A raised box's, on the edge of its cell (`RAISED`).
    Heavy,
    /// A card's, through the middle of its cell. Every piece is one cell and
    /// has the fill on its inner side.
    Thin,
    /// A raised box's where it is over another one (`lapped_pixels`), with
    /// that box's top line outside it on the row of the `seam`.
    Lapped { seam: bool },
}

impl Piece {
    /// The cells its picture covers, side by side.
    fn cells(self) -> u16 {
        match self {
            Piece::TopLeft | Piece::TopRight | Piece::BottomLeft | Piece::BottomRight => 2,
            _ => 1,
        }
    }
}

/// The pixels of a piece's picture, four bytes each, `which.cells() * w` a row
/// and `h` rows, for a cell `w` by `h` pixels.
///
/// `stroke` where the line is, `fill` inside a corner's curve, and nothing
/// anywhere else: that is the screen outside the box, and inside it the
/// surface the cell already has. The line is on the edges the glyphs of
/// `RAISED` have theirs, and an eighth of a cell's height thick on every
/// side: a pixel is square where a cell is not, so one number does for all
/// four. The glyphs came out a pixel apart at a cell 10 wide, where wezterm
/// draws a quarter from the right as 2 and from the left as 3 (seen
/// 2026-12-23).
fn piece_pixels(which: Piece, (w, h): (u32, u32), stroke: [u8; 3], fill: [u8; 3]) -> Vec<u8> {
    let (wide, high) = (w as f32, h as f32);
    let thick = (high / 8.0).round().clamp(1.0, wide);
    // The outer edge of the left line, in the border's cell.
    let left = wide - thick;
    // A cell's width round: the most that fits beside the border's cell, and
    // near the corners of the window this is drawn in.
    let radius = wide.min(high / 2.0).max(thick);
    let (cx, cy) = (left + radius, radius);
    // A button is one row, so its corners turn tighter than a box's: a
    // quarter of the row each, which leaves half of its end straight.
    let turn = (high / 4.0).min(wide);
    let cover = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);

    let cells = w * u32::from(which.cells());
    let mut out = Vec::with_capacity((cells * h * 4) as usize);
    for py in 0..h {
        for px in 0..cells {
            // Each is drawn as the one on the left or at the top left, and
            // turned over.
            let px = match which {
                Piece::TopRight | Piece::BottomRight | Piece::Right | Piece::CapRight => {
                    cells - 1 - px
                }
                _ => px,
            };
            let py = match which {
                Piece::BottomLeft | Piece::BottomRight | Piece::Bottom => h - 1 - py,
                _ => py,
            };
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            // How far outside the box, and outside its surface: under zero is
            // inside. Round a corner both are arcs about one center.
            let (outside, off_surface) = match which {
                Piece::Left | Piece::Right => (left - x, 1.0),
                Piece::Top | Piece::Bottom => (y - thick, 1.0),
                Piece::CapLeft | Piece::CapRight => {
                    // The top corner and, turned over, the one under it.
                    let up = y.min(high - y);
                    match x < turn && up < turn {
                        true => ((turn - x).hypot(turn - up) - turn, 1.0),
                        false => (-1.0, 1.0),
                    }
                }
                _ if x < cx && y < cy => {
                    let from = (cx - x).hypot(cy - y);
                    (from - radius, from - (radius - thick))
                }
                _ => (-(x - left).min(y), -(x - left - thick).min(y - thick)),
            };
            let (shown, surface) = (cover(outside), cover(off_surface));
            for i in 0..3 {
                let mixed = f32::from(stroke[i]) * (1.0 - surface) + f32::from(fill[i]) * surface;
                out.push(mixed.round() as u8);
            }
            out.push((shown * 255.0).round() as u8);
        }
    }
    out
}

/// `piece_pixels` for a card: one cell, and `fill` everywhere inside the line.
fn thin_pixels(which: Piece, (w, h): (u32, u32), stroke: [u8; 3], fill: [u8; 3]) -> Vec<u8> {
    let (wide, high) = (w as f32, h as f32);
    // One pixel at the usual sizes of cell and two on a screen of twice the
    // density, as a terminal draws the glyph.
    let thick = (high / 25.0).round().max(1.0);
    let (left, top) = (
        ((wide - thick) / 2.0).floor(),
        ((high - thick) / 2.0).floor(),
    );
    let radius = (wide * 0.4).max(thick);
    let cover = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for py in 0..h {
        for px in 0..w {
            // Drawn as the left and the top, and turned over for the others.
            let px = match which {
                Piece::TopRight | Piece::BottomRight | Piece::Right => w - 1 - px,
                _ => px,
            };
            let py = match which {
                Piece::BottomLeft | Piece::BottomRight | Piece::Bottom => h - 1 - py,
                _ => py,
            };
            // How far inside the outer edge of the line.
            let (x, y) = (px as f32 + 0.5 - left, py as f32 + 0.5 - top);
            let depth = match which {
                Piece::Left | Piece::Right => x,
                Piece::Top | Piece::Bottom => y,
                _ if x < radius && y < radius => radius - (radius - x).hypot(radius - y),
                _ => x.min(y),
            };
            let (shown, surface) = (cover(-depth), cover(thick - depth));
            for i in 0..3 {
                let mixed = f32::from(stroke[i]) * (1.0 - surface) + f32::from(fill[i]) * surface;
                out.push(mixed.round() as u8);
            }
            out.push((shown * 255.0).round() as u8);
        }
    }
    out
}

/// `piece_pixels` for the sides and the bottom of a box that ends inside
/// another one of the same colors.
///
/// Only lines: all that is around them is the surface, which the cell has. The
/// bottom one is half way down its cell, where a whole box has it at the end.
/// With `seam` the other box's top line is there too, up to this box and not
/// in it. A glyph has no way to be both.
fn lapped_pixels(which: Piece, (w, h): (u32, u32), stroke: [u8; 3], seam: bool) -> Vec<u8> {
    let (wide, high) = (w as f32, h as f32);
    // As in `piece_pixels`, whose lines these go on from.
    let thick = (high / 8.0).round().clamp(1.0, wide);
    let left = wide - thick;
    let end = ((high + thick) / 2.0).round();
    let radius = wide.min(end).max(thick);
    let (cx, cy) = (left + radius, end - radius);
    let cover = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);

    let cells = w * u32::from(which.cells());
    let mut out = Vec::with_capacity((cells * h * 4) as usize);
    for py in 0..h {
        for px in 0..cells {
            // Drawn as the left, and turned over for the right.
            let px = match which {
                Piece::BottomRight | Piece::Right => cells - 1 - px,
                _ => px,
            };
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            // How far outside the box: under zero is inside.
            let outside = match which {
                Piece::Left | Piece::Right => left - x,
                Piece::Bottom => y - end,
                _ if x < cx && y > cy => (cx - x).hypot(y - cy) - radius,
                _ => (left - x).max(y - end),
            };
            let line = cover(outside) * (1.0 - cover(outside + thick));
            let other = match seam && y < thick {
                true => cover(-outside),
                false => 0.0,
            };
            out.extend(stroke);
            out.push(((line + other).min(1.0) * 255.0).round() as u8);
        }
    }
    out
}

/// A piece's picture and the text that draws it. The picture is kept because
/// the text is blank without it (`image::tiles`).
type Drawn = (Arc<Vec<u8>>, String);

/// What a piece was drawn from: which, of which line, the cell's size, the
/// line's color, the surface.
type From = (Piece, Weight, (u32, u32), [u8; 3], [u8; 3]);

/// The pieces drawn so far: a handful, eight in each color of the line.
static PIECES: LazyLock<Mutex<HashMap<From, Drawn>>> = LazyLock::new(Default::default);

/// `which` piece as text, `which.cells()` cells of it, or `None` where the
/// terminal draws no pictures in text.
fn piece(which: Piece, weight: Weight, stroke: [u8; 3], fill: [u8; 3]) -> Option<String> {
    let cell = crate::term_info().cell;
    let mut held = PIECES.lock().ok()?;
    if let Some((_, text)) = held.get(&(which, weight, cell, stroke, fill)) {
        return Some(text.clone());
    }
    let (cells, pixels) = match weight {
        Weight::Heavy => (which.cells(), piece_pixels(which, cell, stroke, fill)),
        Weight::Thin => (1, thin_pixels(which, cell, stroke, fill)),
        Weight::Lapped { seam } => (which.cells(), lapped_pixels(which, cell, stroke, seam)),
    };
    let png = Arc::new(crate::image::png(cell.0 * u32::from(cells), &pixels));
    let text = crate::image::tiles(&png, cells, 1)?.pop()?;
    held.insert((which, weight, cell, stroke, fill), (png, text.clone()));
    Some(text)
}

/// The line around a raised box as pictures: each piece as the text that
/// draws it.
struct Pictured {
    top_left: String,
    top_right: String,
    bottom_left: String,
    bottom_right: String,
    left: String,
    right: String,
    top: String,
    bottom: String,
}

impl Pictured {
    /// In `stroke` around `fill`, or `None` where the terminal draws no
    /// pictures in text.
    fn of(weight: Weight, stroke: [u8; 3], fill: [u8; 3]) -> Option<Self> {
        let of = |which| piece(which, weight, stroke, fill);
        Some(Self {
            top_left: of(Piece::TopLeft)?,
            top_right: of(Piece::TopRight)?,
            bottom_left: of(Piece::BottomLeft)?,
            bottom_right: of(Piece::BottomRight)?,
            left: of(Piece::Left)?,
            right: of(Piece::Right)?,
            top: of(Piece::Top)?,
            bottom: of(Piece::Bottom)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A corner's picture is the screen outside the curve, the line along it
    /// and the surface inside, and it meets the pieces beside it: a side's is
    /// the same line and nothing else.
    #[test]
    fn the_pieces_of_the_line_are_one_thickness_and_meet() {
        let (stroke, fill) = ([200, 0, 0], [0, 0, 200]);
        let line = [200, 0, 0, 255];
        let surface = [0, 0, 200, 255];
        // An eighth of 25 is three pixels, at a cell 10 wide as at one 11.
        for (w, h) in [(10, 25), (11, 25)] {
            let at = |pixels: &[u8], cells: u32, x: u32, y: u32| -> [u8; 4] {
                let i = ((y * w * cells + x) * 4) as usize;
                pixels[i..i + 4].try_into().unwrap()
            };
            let corner = piece_pixels(Piece::TopLeft, (w, h), stroke, fill);
            let c = |x, y| at(&corner, 2, x, y);
            // Down the side, under the curve: the screen, three of line, surface.
            assert_eq!(c(w - 4, h - 1)[3], 0);
            assert_eq!([3, 2, 1].map(|n| c(w - n, h - 1)), [line; 3]);
            assert_eq!(c(w, h - 1), surface);
            // Across the top, past the curve: three of line, then surface.
            assert_eq!([0, 1, 2].map(|y| c(2 * w - 1, y)), [line; 3]);
            assert_eq!(c(2 * w - 1, 3), surface);
            // The corner itself is off, and nothing left of the line is drawn.
            assert_eq!(c(w - 3, 0)[3], 0);
            assert!((0..h).all(|y| c(0, y)[3] == 0));

            // A side is the corner's last row or column, without the surface.
            let left = piece_pixels(Piece::Left, (w, h), stroke, fill);
            let top = piece_pixels(Piece::Top, (w, h), stroke, fill);
            for y in [0, h / 2, h - 1] {
                let lined: Vec<bool> = (0..w).map(|x| at(&left, 1, x, y) == line).collect();
                let cornered: Vec<bool> = (0..w).map(|x| c(x, h - 1) == line).collect();
                assert_eq!(lined, cornered);
                assert!((0..w).all(|x| at(&left, 1, x, y) == line || at(&left, 1, x, y)[3] == 0));
            }
            for x in [0, w - 1] {
                let lined: Vec<bool> = (0..h).map(|y| at(&top, 1, x, y) == line).collect();
                let cornered: Vec<bool> = (0..h).map(|y| c(2 * w - 1, y) == line).collect();
                assert_eq!(lined, cornered);
            }
            // The others are these turned over.
            let right = piece_pixels(Piece::Right, (w, h), stroke, fill);
            let under = piece_pixels(Piece::BottomRight, (w, h), stroke, fill);
            assert_eq!(at(&right, 1, 0, 5), line);
            assert_eq!(at(&right, 1, 3, 5)[3], 0);
            for (x, y) in [
                (w - 3, 0),
                (w - 2, h - 1),
                (w, h - 1),
                (2 * w - 1, 1),
                (w + 3, 6),
            ] {
                assert_eq!(at(&under, 2, 2 * w - 1 - x, h - 1 - y), c(x, y));
            }
        }
    }

    /// Over another box both lines are whole: this one's meets its sides and
    /// ends clear of the text, and the other's reaches it and stops.
    #[test]
    fn a_box_over_another_leaves_no_gap_in_its_line() {
        for (w, h) in [(10, 25), (11, 25), (8, 16), (20, 50)] {
            let draw = |which: Piece, seam| {
                let pixels = lapped_pixels(which, (w, h), [200, 0, 0], seam);
                let wide = w * u32::from(which.cells());
                move |x: u32, y: u32| pixels[((y * wide + x) * 4 + 3) as usize]
            };
            let side = piece_pixels(Piece::Left, (w, h), [200, 0, 0], [0; 3]);
            let (left, seamed) = (draw(Piece::Left, false), draw(Piece::Left, true));
            let corner = draw(Piece::BottomLeft, true);
            let bottom = draw(Piece::Bottom, true);
            // The sides go on from those over the screen, into the corner.
            for x in 0..w {
                assert_eq!(left(x, h - 1), side[(((h - 1) * w + x) * 4 + 3) as usize]);
                assert_eq!(seamed(x, 0), 255, "{w}x{h}: the other line, up to the side");
                assert_eq!(corner(x, 0), 255, "{w}x{h}");
                assert_eq!(seamed(x, h - 1), left(x, h - 1));
            }
            // Not on inside it, and nothing under its end.
            assert_eq!((corner(2 * w - 1, 0), bottom(0, 0)), (0, 0));
            assert_eq!((corner(w, h - 1), bottom(0, h - 1)), (0, 0));
            assert_eq!(bottom(0, h / 2), 255);
            assert!((0..h).all(|y| corner(2 * w - 1, y) == bottom(0, y)));
        }
    }

    /// A card's pieces are the screen outside a thin line and the fill inside
    /// it, and a corner meets the sides beside it.
    #[test]
    fn a_card_is_filled_up_to_its_line() {
        let (stroke, fill) = ([200, 0, 0], [0, 0, 200]);
        for (w, h) in [(10, 25), (11, 22), (20, 50)] {
            let draw = |which| {
                let pixels = thin_pixels(which, (w, h), stroke, fill);
                move |x: u32, y: u32| -> [u8; 4] {
                    let i = ((y * w + x) * 4) as usize;
                    pixels[i..i + 4].try_into().unwrap()
                }
            };
            let (left, right) = (draw(Piece::Left), draw(Piece::Right));
            let (top, corner) = (draw(Piece::Top), draw(Piece::TopLeft));
            assert_eq!((left(0, 0)[3], top(0, 0)[3], corner(0, 0)[3]), (0, 0, 0));
            let inside = [0, 0, 200, 255];
            assert_eq!([left(w - 1, 0), right(0, 0), top(0, h - 1)], [inside; 3]);
            let line = (0..w).filter(|&x| left(x, 0) == [200, 0, 0, 255]).count();
            assert_eq!(line, if h == 50 { 2 } else { 1 });
            assert!((0..w).all(|x| corner(x, h - 1) == left(x, h - 1)));
            assert!((0..h).all(|y| corner(w - 1, y) == top(w - 1, y)));
        }
    }

    /// A button's ends are its fill to the edge of the cell beside the label,
    /// and off at the two corners away from it.
    #[test]
    fn the_ends_of_a_pill_are_round_on_the_outside() {
        let fill = [34, 197, 94];
        for (w, h) in [(10, 25), (11, 25), (8, 16)] {
            let alpha = |which, x: u32, y: u32| {
                let pixels = piece_pixels(which, (w, h), fill, fill);
                pixels[((y * w + x) * 4 + 3) as usize]
            };
            for y in [0, h - 1] {
                assert_eq!(alpha(Piece::CapLeft, 0, y), 0, "{w}x{h}");
                assert_eq!(alpha(Piece::CapRight, w - 1, y), 0, "{w}x{h}");
            }
            for y in 0..h {
                assert_eq!(alpha(Piece::CapLeft, w - 1, y), 255);
                assert_eq!(alpha(Piece::CapRight, 0, y), 255);
            }
            assert_eq!(alpha(Piece::CapLeft, 0, h / 2), 255);
        }
    }

    /// Where the terminal draws no pictures in text it is a plain block of the
    /// fill, as wide as with them.
    #[test]
    fn a_pill_without_pictures_is_square() {
        let plain = pill("Send", [5, 46, 22], [34, 197, 94]);
        assert_eq!(plain, "\x1b[1;38;2;5;46;22;48;2;34;197;94m Send \x1b[0m");
        assert_eq!(crate::width::width(&plain), 6);
    }
}
