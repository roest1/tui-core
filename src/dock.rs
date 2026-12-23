//! How is a box under a column written in, and how much of the column does it
//! take?
//!
//! `Screen::dock` says there is one. Everything about it that is not the
//! screen's is here: the text and the caret, what each key does to them and
//! where it leaves the box, the rows the box takes from its column, and its
//! lines as they are drawn. `app` decides who has the keys and sends the
//! lines.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, LazyLock, Mutex};

use crossterm::{cursor, queue, style};

use crate::nav::Action;
use crate::screen::{Dock, DockEdit, DockEvent};
use crate::textbox::{TextBox, BLOCK};
use crate::width::{clean, truncate, width};

/// Which part of a dock the keys are in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum At {
    /// On the text, with nobody typing: letters are keys, and `h j k l` move
    /// the caret.
    Text,
    /// On the text, typing: letters are text.
    Typing,
    /// On a stop of the toolbar, `Docked::stop`.
    Tools,
}

/// What a key did in a dock that nobody is typing in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Walked {
    /// Nothing that moves the keys: the caret went somewhere, or could not.
    Stayed,
    /// Out of the top of the box, to the column it is under.
    Up,
    /// Out of the side of the text, to the column on the left.
    Left,
    /// The same, on the right.
    Right,
    /// Onto the text.
    Text,
    /// Typing starts.
    Typing,
    /// Onto the toolbar, at `Docked::stop`.
    Tools,
    /// The screen is to be told this.
    Tell(DockEvent),
}

/// What a key did in a dock that is being typed in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// The caret moved, or the key is not one a box has.
    Nothing,
    /// Typing stops, and the keys stay on the text.
    Stop,
    /// `ctrl-c`, which leaves the program from anywhere.
    Quit,
    /// The screen is to be told this.
    Tell(DockEvent),
}

/// Whether `action`, pressed at `at`, is the box's own to act on. Any other
/// key is the framework's or the screen's, as it would be in the column.
pub(crate) fn walks(at: At, action: Action) -> bool {
    match action {
        Action::Cancel
        | Action::Down
        | Action::Up
        | Action::Top
        | Action::Bottom
        | Action::Close
        | Action::Open
        | Action::Leftmost
        | Action::Rightmost
        | Action::Activate => at != At::Typing,
        Action::Key('i') => at == At::Text,
        _ => false,
    }
}

/// The text of one dock, and the caret in it.
///
/// No `Debug`, as `TextBox` has none: what is written is not for a log.
pub(crate) struct Docked {
    /// The `Dock::key` this text was opened for.
    key: u64,
    text: TextBox,
    /// The stop of the toolbar the keys are on, or were on last.
    pub stop: usize,
}

impl Docked {
    fn of(key: u64, text: &str) -> Self {
        Self {
            key,
            text: lines(text),
            stop: 0,
        }
    }

    /// Make `slot` hold the text of `dock`: what it had, while the key is the
    /// same, and `Dock::text` with the caret at its end when the key is new.
    /// Nothing, when there is no dock.
    pub fn hold(slot: &mut Option<Docked>, dock: Option<&Dock>) {
        match dock {
            None => *slot = None,
            Some(dock) if slot.as_ref().is_some_and(|held| held.key == dock.key) => {}
            Some(dock) => *slot = Some(Self::of(dock.key, &dock.text)),
        }
    }

    #[cfg(test)]
    fn text(&self) -> &str {
        &self.text.text
    }

    /// A change that is the screen's doing. The answer is what to tell it the
    /// text has become, since where an insert went is not something it knows.
    pub fn edit(&mut self, edit: DockEdit) -> DockEvent {
        match edit {
            DockEdit::Insert(text) => self.text.insert_str(&text),
            // The stop is kept: the box is emptied by the screen after
            // `enter` on one, and the keys are still there.
            DockEdit::Replace(text) => self.text = lines(&text),
        }
        self.changed()
    }

    /// A paste, whole and with its line breaks, at the caret.
    pub fn paste(&mut self, text: &str) -> DockEvent {
        self.text.insert_str(text);
        self.changed()
    }

    fn changed(&self) -> DockEvent {
        DockEvent::Changed(self.text.text.clone())
    }

    /// A key of the typing table, while the box is being typed in. `wrap` is
    /// `Berth::wrap`.
    pub fn typed(&mut self, action: Action, wrap: usize) -> Typed {
        // Every edit there is makes the text longer or shorter.
        let was = self.text.text.len();
        match action {
            Action::Type(c) => self.text.insert_char(c),
            // A line is ended here and the text is sent from the toolbar: a
            // message is as often three lines as one.
            Action::Accept => self.text.insert_char('\n'),
            Action::Backspace => self.text.backspace(),
            Action::Delete => self.text.delete(),
            Action::DeleteWord => self.text.delete_word_back(),
            Action::Clear => self.text.clear(),
            Action::Left => self.text.move_left(),
            Action::Right => self.text.move_right(),
            Action::WordLeft => self.text.move_word_left(),
            Action::WordRight => self.text.move_word_right(),
            Action::Home => self.text.move_home(),
            Action::End => self.text.move_end(),
            Action::Up => self.text.move_up(wrap),
            Action::Down => self.text.move_down(wrap),
            // The screen's own shortcut, which has to work where the text is
            // written: an emoji is wanted in the middle of a sentence.
            Action::Alt(_) => return Typed::Tell(DockEvent::Key(action)),
            Action::Cancel => return Typed::Stop,
            Action::Quit => return Typed::Quit,
            _ => {}
        }
        if self.text.text.len() == was {
            Typed::Nothing
        } else {
            Typed::Tell(self.changed())
        }
    }

    /// A key `walks` says is the box's, pressed at `at` with nobody typing.
    /// `reach` is the toolbar's stops that are drawn, left to right.
    pub fn walked(&mut self, at: At, action: Action, wrap: usize, reach: &[usize]) -> Walked {
        if at == At::Tools {
            return match action {
                Action::Up | Action::Cancel => Walked::Text,
                Action::Activate => Walked::Tell(DockEvent::Tool(self.stop)),
                _ => {
                    self.stop = along(reach, self.stop, action);
                    Walked::Stayed
                }
            };
        }
        let (row, rows) = self.text.row_of(wrap);
        match action {
            Action::Up if row == 0 => return Walked::Up,
            Action::Up => self.text.move_up(wrap),
            // Onto the last stop: the one a toolbar ends in is what the text
            // was written for, and it is one more key away.
            Action::Down if row + 1 == rows => {
                if let Some(&stop) = reach.last() {
                    self.stop = stop;
                    return Walked::Tools;
                }
            }
            Action::Down => self.text.move_down(wrap),
            Action::Close if !self.text.step(wrap, false) => return Walked::Left,
            Action::Open if !self.text.step(wrap, true) => return Walked::Right,
            Action::Top => self.text.move_to_end(wrap, false),
            Action::Bottom => self.text.move_to_end(wrap, true),
            Action::Leftmost => self.text.move_edge(wrap, false),
            Action::Rightmost => self.text.move_edge(wrap, true),
            Action::Activate | Action::Key('i') => return Walked::Typing,
            Action::Cancel => return Walked::Up,
            _ => {}
        }
        Walked::Stayed
    }

    /// The box, a line of bytes to each of its rows from `berth.y` down, each
    /// as wide as the column so that nothing of what was there is left.
    pub fn rows(
        &mut self,
        dock: &Dock,
        berth: &Berth,
        tools: &[Tool],
        look: &Look,
    ) -> io::Result<Vec<Vec<u8>>> {
        let inner = usize::from(berth.width.saturating_sub(2 * INSET + 2));
        // A space inside each border.
        let content = inner.saturating_sub(2);
        let colour = if look.at.is_some() {
            look.lit
        } else {
            look.dim
        };
        let edge = format!("\x1b[0;38;5;{colour}m");
        let shown = usize::from(berth.lines);

        let lines = self.text.wrap_lines(berth.wrap());
        let (at_row, _) = self.text.cursor_visual(&lines);
        self.text.follow(at_row, shown);
        // A box that got shorter with its text has no lines to show under it.
        self.text.scroll = self.text.scroll.min(lines.len().saturating_sub(shown));
        let caret = match look.at {
            Some(At::Typing) => Some(BLOCK),
            Some(At::Text) => Some(UNDER),
            _ => None,
        };
        let prompting = self.text.text.is_empty() && look.at != Some(At::Typing);

        let raised = !look.surface.is_empty();
        let on_surface = |cells: String| match raised {
            false => cells,
            true => {
                let laid = crate::app::laid(cells.as_bytes(), &look.surface, 0);
                String::from_utf8_lossy(&laid).into_owned()
            }
        };
        let line = if raised { RAISED } else { ROUND };
        let across = |glyph: &str| glyph.repeat(inner);
        // The line as pictures, where they can be drawn: the corners are
        // rounded, and every side is one thickness whatever size the cell is.
        let lit = look.at.is_some();
        let pictured = look
            .corners
            .filter(|_| raised && inner >= 2)
            .and_then(|paint| Pictured::of(if lit { paint.lit } else { paint.dim }, paint.fill));
        let row = |inside: String| {
            let inside = on_surface(inside);
            match &pictured {
                Some(p) => format!("{OFF}{}{inside}{OFF}{}", p.left, p.right),
                None => format!("{edge}{}{inside}{edge}{}", line.left, line.right),
            }
        };
        let ends = |(first, last): (&str, &str), inside: String| match raised {
            true => row(inside),
            false => format!("{edge}{first}{inside}{edge}{last}"),
        };
        // A corner's picture is the border's cell and the one beside it.
        let rounded = |(first, last): (&str, &str), side: &str| {
            let between = on_surface(side.repeat(inner - 2));
            format!("{OFF}{first}{between}{OFF}{last}")
        };
        let top = match &pictured {
            Some(p) => rounded((&p.top_left, &p.top_right), &p.top),
            None => {
                let top = format!("{edge}{}", across(line.top));
                ends(("\u{256d}", "\u{256e}"), top)
            }
        };
        let mut bodies = vec![top];
        for i in 0..shown {
            let line = self.text.scroll + i;
            let (text, cells) = match lines.get(line) {
                Some(_) if prompting => prompt(&dock.placeholder, content, caret),
                Some(l) => self
                    .text
                    .drawn(l, caret.filter(|_| line == at_row), content),
                None => Default::default(),
            };
            let pad = " ".repeat(content.saturating_sub(cells));
            bodies.push(row(format!("{OFF} {text}{pad} ")));
        }
        let on = (look.at == Some(At::Tools)).then_some(self.stop);
        let first = berth.x + INSET + 1;
        let strip = |fill| {
            strip(
                tools,
                first,
                inner,
                fill,
                line.bottom,
                on,
                (colour, look.lit),
            )
        };
        if berth.tools_row {
            bodies.push(row(strip(Ink::Plain)));
        }
        // A toolbar in the border goes from corner to corner, so its corners
        // stay square.
        let foot = match (&pictured, dock.tools_in_border) {
            (_, true) => ends(("\u{2570}", "\u{256f}"), strip(Ink::Edge)),
            (Some(p), false) => rounded((&p.bottom_left, &p.bottom_right), &p.bottom),
            (None, false) => {
                let foot = format!("{edge}{}", across(line.bottom));
                ends(("\u{2570}", "\u{256f}"), foot)
            }
        };
        bodies.push(foot);

        let gap = " ".repeat(INSET.into());
        let mut out = Vec::with_capacity(bodies.len());
        for (i, body) in bodies.iter().enumerate() {
            let mut row = Vec::new();
            queue!(
                row,
                cursor::MoveTo(berth.x, berth.y + i as u16),
                style::Print(format!("{OFF}{gap}{body}{OFF}{gap}"))
            )?;
            out.push(row);
        }
        Ok(out)
    }
}

/// `text` as a box of any number of lines, the caret at its end.
fn lines(text: &str) -> TextBox {
    TextBox::new(String::new(), text.into(), true, false, None)
}

/// The stop `action` goes to from `stop`, among those of `reach`: one along
/// for `h` and `l`, the ends for `0` and `$`. `stop` itself where there is
/// none that way.
pub(crate) fn along(reach: &[usize], stop: usize, action: Action) -> usize {
    let here = reach.iter().position(|&s| s == stop);
    let to = match (action, here) {
        (Action::Leftmost, _) => reach.first(),
        (Action::Rightmost, _) => reach.last(),
        (Action::Open, Some(i)) => reach.get(i + 1),
        (Action::Close, Some(i)) => i.checked_sub(1).and_then(|i| reach.get(i)),
        _ => None,
    };
    to.copied().unwrap_or(stop)
}

/// The cells of its column a box leaves empty on each side, so that its
/// border does not run into the divider or the edge of the window.
const INSET: u16 = 1;

/// The narrowest column a dock is drawn in. In less, the border, the space
/// inside it and the caret's cell leave no word room to be written.
const NARROWEST: u16 = 16;

/// The cursor of a box that has the keys and is not being typed in: under the
/// character, where the reversed block says a letter would be text.
const UNDER: (&str, &str) = ("\x1b[4m", "\x1b[24m");

/// The grey of what is read and not pressed: the placeholder, and the words of
/// a toolbar. The modal box's hints are the same.
const QUIET: u8 = 245;

const OFF: &str = "\x1b[0m";

/// Where a dock is, and how tall.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Berth {
    /// The first cell of its column.
    pub x: u16,
    /// The row of its top border. Its column's own rows end above this.
    pub y: u16,
    /// The cells of its column.
    pub width: u16,
    /// The lines of text shown.
    pub lines: u16,
    /// Whether the toolbar has a row inside the box.
    pub tools_row: bool,
}

impl Berth {
    /// The rows it takes: the text, the two borders, and the toolbar's row.
    pub fn height(&self) -> u16 {
        self.lines + 2 + u16::from(self.tools_row)
    }

    /// The cells the text wraps at.
    pub fn wrap(&self) -> usize {
        // A border and a space on each side, and a cell for the caret after
        // the last character of a full line.
        usize::from(self.width.saturating_sub(2 * INSET + 5))
    }
}

/// Where `dock` goes in a column that is the cells of `span` and has `have`
/// rows ending above the row `floor`: across its bottom, as tall as the text
/// up to `Dock::max_lines`.
///
/// `None` in a column too narrow for a box, or with too few rows to keep one
/// of its own above it.
pub(crate) fn berth(
    dock: &Dock,
    docked: &Docked,
    (x0, x1): (u16, u16),
    floor: u16,
    have: u16,
) -> Option<Berth> {
    let width = x1.saturating_sub(x0);
    if width < NARROWEST {
        return None;
    }
    let tools_row =
        !dock.tools_in_border && !(dock.tools.left.is_empty() && dock.tools.right.is_empty());
    let mut berth = Berth {
        x: x0,
        y: 0,
        width,
        lines: 0,
        tools_row,
    };
    let room = have.checked_sub(berth.height() + 1).filter(|&r| r > 0)?;
    let text = docked.text.wrap_lines(berth.wrap()).len();
    let most = usize::from(dock.max_lines.max(1).min(room));
    berth.lines = text.clamp(1, most) as u16;
    berth.y = floor.saturating_sub(berth.height());
    Some(berth)
}

/// What `app::place` is to be told to put a toolbar in a column that is the
/// cells of `span`: its ends, and the margin.
///
/// One cell in from the border on each side, and a stop's bracket two cells
/// before its text.
pub(crate) fn tools_span((x0, x1): (u16, u16)) -> (u16, u16, u16) {
    (x0, x1.saturating_sub(INSET + 2), INSET + 4)
}

/// One item of a toolbar, where it is drawn: `app::Placed`, by another name
/// so that this does not reach into `app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tool {
    /// Its first cell, counted from the left of the window.
    pub x: u16,
    pub text: String,
    pub cells: u16,
    /// Its number, if the cursor stops on it.
    pub stop: Option<usize>,
}

/// The numbers of the stops among `tools`, left to right.
pub(crate) fn stops(tools: &[Tool]) -> Vec<usize> {
    tools.iter().filter_map(|tool| tool.stop).collect()
}

/// How a dock is drawn that is not its text.
pub(crate) struct Look {
    /// Where in it the keys are, or `None` when they are somewhere else.
    pub at: Option<At>,
    /// The color of what has the keys.
    pub lit: u8,
    /// The color of a border that does not.
    pub dim: u8,
    /// The background of the box, as an escape sequence (`Dock::raised`), or
    /// nothing for the screen's own.
    pub surface: String,
    /// What the line of a raised box is painted in, where the terminal can be
    /// sent it as pictures. `None` is the glyphs, with square corners.
    pub corners: Option<Paint>,
}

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

/// What a cell of a toolbar is drawn in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
    /// The border, where the toolbar is in it.
    Edge,
    Plain,
    /// A word that is read.
    Word,
    /// The stop with the keys.
    On,
    /// The brackets around it.
    Bracket,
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
}

impl Piece {
    /// The cells its picture covers, side by side.
    fn cells(self) -> u16 {
        match self {
            Piece::Left | Piece::Right | Piece::Top | Piece::Bottom => 1,
            _ => 2,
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
    let cover = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);

    let cells = w * u32::from(which.cells());
    let mut out = Vec::with_capacity((cells * h * 4) as usize);
    for py in 0..h {
        for px in 0..cells {
            // Each is drawn as the one on the left or at the top left, and
            // turned over.
            let px = match which {
                Piece::TopRight | Piece::BottomRight | Piece::Right => cells - 1 - px,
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

/// A piece's picture and the text that draws it. The picture is kept because
/// the text is blank without it (`image::tiles`).
type Drawn = (Arc<Vec<u8>>, String);

/// What a piece was drawn from: which, the cell's size, the line, the surface.
type From = (Piece, (u32, u32), [u8; 3], [u8; 3]);

/// The pieces drawn so far: a handful, eight in each color of the line.
static PIECES: LazyLock<Mutex<HashMap<From, Drawn>>> = LazyLock::new(Default::default);

/// `which` piece as text, `which.cells()` cells of it, or `None` where the
/// terminal draws no pictures in text.
fn piece(which: Piece, stroke: [u8; 3], fill: [u8; 3]) -> Option<String> {
    let cell = crate::term_info().cell;
    let mut held = PIECES.lock().ok()?;
    if let Some((_, text)) = held.get(&(which, cell, stroke, fill)) {
        return Some(text.clone());
    }
    let pixels = piece_pixels(which, cell, stroke, fill);
    let png = Arc::new(crate::image::png(
        cell.0 * u32::from(which.cells()),
        &pixels,
    ));
    let text = crate::image::tiles(&png, which.cells(), 1)?.pop()?;
    held.insert((which, cell, stroke, fill), (png, text.clone()));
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
    fn of(stroke: [u8; 3], fill: [u8; 3]) -> Option<Self> {
        let of = |which| piece(which, stroke, fill);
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

/// A toolbar: `inner` cells, the first of them at `first`, with `fill` where
/// no item is: `line`, the border's own, for `Ink::Edge`. `on` is the stop the
/// brackets are around, and `colours` the border's and the brackets'.
fn strip(
    tools: &[Tool],
    first: u16,
    inner: usize,
    fill: Ink,
    line: &str,
    on: Option<usize>,
    (edge, lit): (u8, u8),
) -> String {
    let filler = match fill {
        Ink::Edge => line,
        _ => " ",
    };
    let mut cells: Vec<(Ink, &str)> = vec![(fill, filler); inner];
    let mut set = |at: Option<usize>, ink: Ink, text| {
        if let Some(cell) = at.and_then(|at| cells.get_mut(at)) {
            *cell = (ink, text);
        }
    };
    let inside = |tool: &Tool| {
        let at = usize::from(tool.x.checked_sub(first)?);
        (at + usize::from(tool.cells) <= inner).then_some(at)
    };
    // The spaces first, then what they are around: a bracket is in the cell
    // the stop beside it has a space in.
    for tool in tools {
        let Some(at) = inside(tool) else { continue };
        set(at.checked_sub(1), Ink::Plain, " ");
        set(Some(at + usize::from(tool.cells)), Ink::Plain, " ");
    }
    for tool in tools {
        let Some(at) = inside(tool) else { continue };
        let lit = tool.stop.is_some() && tool.stop == on;
        let ink = match tool.stop {
            Some(_) if lit => Ink::On,
            Some(_) => Ink::Plain,
            None => Ink::Word,
        };
        set(Some(at), ink, &tool.text);
        // The cells a wide character runs on into are its own.
        for more in 1..usize::from(tool.cells) {
            set(Some(at + more), ink, "");
        }
        if lit {
            set(at.checked_sub(2), Ink::Bracket, "[");
            set(Some(at + usize::from(tool.cells) + 1), Ink::Bracket, "]");
        }
    }
    let mut out = String::new();
    let mut last = None;
    for (ink, text) in cells {
        if last != Some(ink) {
            out.push_str(&match ink {
                Ink::Edge => format!("\x1b[0;38;5;{edge}m"),
                Ink::Plain => OFF.to_string(),
                Ink::Word => format!("\x1b[0;38;5;{QUIET}m"),
                Ink::On => "\x1b[0;1;38;5;255m".to_string(),
                Ink::Bracket => format!("\x1b[0;38;5;{lit}m"),
            });
            last = Some(ink);
        }
        out.push_str(text);
    }
    out.push_str(OFF);
    out
}

/// The placeholder in `room` cells, and the cells it takes. With the keys on
/// the text the `caret` is on its first character: there is nowhere else in an
/// empty box for it to be.
fn prompt(placeholder: &str, room: usize, caret: Option<(&str, &str)>) -> (String, usize) {
    let text = truncate(&clean(placeholder), room);
    let mut chars = text.chars();
    let (body, cells) = match (caret, chars.next()) {
        (Some((on, off)), Some(first)) => {
            (format!("{on}{first}{off}{}", chars.as_str()), width(&text))
        }
        (Some((on, off)), None) if room > 0 => (format!("{on} {off}"), 1),
        _ => (text.to_string(), width(&text)),
    };
    (format!("\x1b[38;5;{QUIET}m{body}{OFF}"), cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Header, HeaderItem};

    fn dock(text: &str, max_lines: u16) -> Dock {
        Dock {
            key: 1,
            text: text.into(),
            placeholder: "Message #general".into(),
            max_lines,
            tools: Header {
                left: vec![HeaderItem::text("3 files")],
                right: vec![HeaderItem::stop("Send")],
            },
            tools_in_border: false,
            raised: false,
        }
    }

    fn held(dock: &Dock) -> Docked {
        let mut slot = None;
        Docked::hold(&mut slot, Some(dock));
        slot.expect("a dock is held")
    }

    /// The bytes of a row without the escapes that color it or place it.
    fn plain(row: &[u8]) -> String {
        let text = String::from_utf8_lossy(row);
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn a_box_is_as_tall_as_its_text_up_to_the_most_it_may_be() {
        let one = dock("", 4);
        let b = berth(&one, &held(&one), (0, 40), 30, 28).unwrap();
        // One line, two borders, the toolbar's row.
        assert_eq!((b.lines, b.height(), b.y), (1, 4, 26));

        let three = dock("a\nb\nc", 4);
        let b = berth(&three, &held(&three), (0, 40), 30, 28).unwrap();
        assert_eq!((b.lines, b.height(), b.y), (3, 6, 24));

        let many = dock("a\nb\nc\nd\ne\nf", 4);
        let b = berth(&many, &held(&many), (0, 40), 30, 28).unwrap();
        assert_eq!((b.lines, b.y), (4, 23));
    }

    #[test]
    fn a_long_line_is_as_many_as_it_wraps_to() {
        let long = dock(&"word ".repeat(20), 6);
        let b = berth(&long, &held(&long), (10, 40), 30, 28).unwrap();
        // 30 cells of column, 23 of them the text's.
        assert_eq!(b.wrap(), 23);
        assert_eq!(b.lines, 5);
    }

    #[test]
    fn a_toolbar_in_the_border_costs_no_row() {
        let mut d = dock("", 4);
        d.tools_in_border = true;
        let b = berth(&d, &held(&d), (0, 40), 30, 28).unwrap();
        assert_eq!((b.tools_row, b.height()), (false, 3));
        // Nor does one with nothing in it.
        let mut d = dock("", 4);
        d.tools = Header::default();
        assert_eq!(berth(&d, &held(&d), (0, 40), 30, 28).unwrap().height(), 3);
    }

    #[test]
    fn a_column_keeps_a_row_of_its_own_or_has_no_dock() {
        let d = dock("a\nb\nc", 4);
        // Six rows: one for the column, and a box of five has two of text.
        let b = berth(&d, &held(&d), (0, 40), 10, 6).unwrap();
        assert_eq!((b.lines, b.y), (2, 5));
        assert_eq!(berth(&d, &held(&d), (0, 40), 10, 4), None);
        assert_eq!(berth(&d, &held(&d), (0, NARROWEST - 1), 30, 28), None);
        // No lines is one line.
        let none = dock("", 0);
        assert_eq!(
            berth(&none, &held(&none), (0, 40), 30, 28).unwrap().lines,
            1
        );
    }

    #[test]
    fn the_text_is_taken_when_the_key_is_new_and_kept_while_it_is_not() {
        let mut slot = None;
        Docked::hold(&mut slot, Some(&dock("first", 4)));
        let held = slot.as_mut().unwrap();
        assert_eq!(held.typed(Action::Type('!'), 20), {
            Typed::Tell(DockEvent::Changed("first!".into()))
        });
        // The screen still says what it opened on, and is not listened to.
        Docked::hold(&mut slot, Some(&dock("first", 4)));
        assert_eq!(slot.as_ref().unwrap().text(), "first!");

        let other = Dock {
            key: 2,
            ..dock("second", 4)
        };
        Docked::hold(&mut slot, Some(&other));
        assert_eq!(slot.as_ref().unwrap().text(), "second");
        Docked::hold(&mut slot, None);
        assert!(slot.is_none());
    }

    #[test]
    fn an_alt_chord_while_typing_is_told_to_the_screen() {
        let mut d = Docked::of(1, "");
        d.typed(Action::Type('a'), 20);
        assert_eq!(
            d.typed(Action::Alt('e'), 20),
            Typed::Tell(DockEvent::Key(Action::Alt('e')))
        );
        assert_eq!(d.text.text, "a");
    }

    #[test]
    fn enter_is_a_new_line_and_no_key_sends() {
        let mut d = held(&dock("one", 4));
        assert_eq!(
            d.typed(Action::Accept, 20),
            Typed::Tell(DockEvent::Changed("one\n".into()))
        );
        d.typed(Action::Type('2'), 20);
        // `ctrl-s` is no key here: what the text is for is a stop's to do.
        assert_eq!(d.typed(Action::Save, 20), Typed::Nothing);
        assert_eq!(d.text.text, "one\n2");
        // A key that moves the caret is not a change to tell of.
        assert_eq!(d.typed(Action::Left, 20), Typed::Nothing);
        assert_eq!(d.typed(Action::Cancel, 20), Typed::Stop);
        assert_eq!(d.typed(Action::Quit, 20), Typed::Quit);
        // Nor is a backspace with nothing before it.
        let mut empty = held(&dock("", 4));
        assert_eq!(empty.typed(Action::Backspace, 20), Typed::Nothing);
    }

    #[test]
    fn the_edges_of_the_text_are_the_ways_out_of_it() {
        let mut d = held(&dock("ab\ncd", 4));
        let reach = [0, 1];
        let walk = |d: &mut Docked, action| d.walked(At::Text, action, 20, &reach);
        // It opens with the caret at the end: the last line, its last cell.
        assert_eq!(walk(&mut d, Action::Open), Walked::Right);
        assert_eq!(walk(&mut d, Action::Close), Walked::Stayed);
        assert_eq!(walk(&mut d, Action::Close), Walked::Stayed);
        assert_eq!(walk(&mut d, Action::Close), Walked::Left);
        // `h` at the start of a line does not go back onto the one above.
        assert_eq!(d.text.cursor, 3);

        assert_eq!(walk(&mut d, Action::Up), Walked::Stayed);
        assert_eq!(d.text.cursor, 0);
        assert_eq!(walk(&mut d, Action::Up), Walked::Up);
        assert_eq!(walk(&mut d, Action::Cancel), Walked::Up);

        assert_eq!(walk(&mut d, Action::Down), Walked::Stayed);
        assert_eq!(walk(&mut d, Action::Down), Walked::Tools);
        assert_eq!(d.stop, 1, "the last stop is the one landed on");
    }

    #[test]
    fn the_ends_of_a_line_and_of_the_text_are_one_key_away() {
        let mut d = held(&dock("abc\nde\nfgh", 4));
        let walk = |d: &mut Docked, action| d.walked(At::Text, action, 20, &[]);
        assert_eq!(walk(&mut d, Action::Top), Walked::Stayed);
        // The first line, in the column it was in.
        assert_eq!(d.text.cursor, 3);
        walk(&mut d, Action::Leftmost);
        assert_eq!(d.text.cursor, 0);
        walk(&mut d, Action::Bottom);
        assert_eq!(d.text.cursor, 7);
        walk(&mut d, Action::Rightmost);
        assert_eq!(d.text.cursor, 10);
        // With no stop to go down to, `j` on the last line has nowhere to go.
        assert_eq!(walk(&mut d, Action::Down), Walked::Stayed);
        assert_eq!(walk(&mut d, Action::Key('i')), Walked::Typing);
        assert_eq!(walk(&mut d, Action::Activate), Walked::Typing);
    }

    #[test]
    fn a_line_that_wraps_ends_where_it_is_drawn_to_end() {
        // Six cells to a line: "abcdef" and "gh".
        let mut d = held(&dock("abcdefgh", 4));
        let walk = |d: &mut Docked, action| d.walked(At::Text, action, 6, &[]);
        walk(&mut d, Action::Up);
        walk(&mut d, Action::Rightmost);
        // Its last character: the cell after it is the next line's first.
        assert_eq!(d.text.cursor, 5);
        assert_eq!(walk(&mut d, Action::Open), Walked::Right);
        assert_eq!(d.text.cursor, 5);
        walk(&mut d, Action::Down);
        walk(&mut d, Action::Leftmost);
        assert_eq!(d.text.cursor, 6);
        assert_eq!(walk(&mut d, Action::Close), Walked::Left);
    }

    #[test]
    fn a_toolbar_is_walked_along_its_stops() {
        let mut d = held(&dock("text", 4));
        d.stop = 2;
        let reach = [0, 2, 3];
        let walk = |d: &mut Docked, action| d.walked(At::Tools, action, 20, &reach);
        assert_eq!(walk(&mut d, Action::Close), Walked::Stayed);
        assert_eq!(d.stop, 0);
        assert_eq!(walk(&mut d, Action::Close), Walked::Stayed);
        assert_eq!(d.stop, 0);
        walk(&mut d, Action::Rightmost);
        assert_eq!(d.stop, 3);
        walk(&mut d, Action::Leftmost);
        walk(&mut d, Action::Open);
        assert_eq!(d.stop, 2);
        assert_eq!(
            walk(&mut d, Action::Activate),
            Walked::Tell(DockEvent::Tool(2))
        );
        assert_eq!(walk(&mut d, Action::Down), Walked::Stayed);
        assert_eq!(walk(&mut d, Action::Up), Walked::Text);
        assert_eq!(walk(&mut d, Action::Cancel), Walked::Text);
        assert!(!walks(At::Text, Action::Ctrl('s')));
        assert!(!walks(At::Tools, Action::Ctrl('s')));
    }

    #[test]
    fn the_keys_of_the_box_are_not_the_ones_it_is_typed_with() {
        assert!(walks(At::Text, Action::Key('i')));
        assert!(!walks(At::Tools, Action::Key('i')));
        assert!(walks(At::Tools, Action::Activate));
        assert!(!walks(At::Text, Action::Key('r')));
        assert!(!walks(At::Text, Action::PageDown));
        assert!(!walks(At::Typing, Action::Down));
    }

    #[test]
    fn an_edit_of_the_screens_is_told_back_as_the_text_it_made() {
        let mut d = held(&dock("ab", 4));
        d.typed(Action::Left, 20);
        assert_eq!(
            d.edit(DockEdit::Insert(":tada:".into())),
            DockEvent::Changed("a:tada:b".into())
        );
        d.stop = 2;
        assert_eq!(
            d.edit(DockEdit::Replace(String::new())),
            DockEvent::Changed(String::new())
        );
        assert_eq!(d.stop, 2, "the keys are where they were");
        assert_eq!(
            d.paste("two\r\nlines"),
            DockEvent::Changed("two\nlines".into())
        );
    }

    fn drawn(d: &mut Docked, dock: &Dock, at: Option<At>) -> Vec<String> {
        let berth = berth(dock, d, (0, 30), 20, 18).unwrap();
        let (x0, x1, margin) = tools_span((0, 30));
        assert_eq!((x0, x1, margin), (0, 27, 5));
        // As `app::place` puts them: the word from the margin, the stop
        // against the other end.
        let tools = [
            Tool {
                x: 5,
                text: "3 files".into(),
                cells: 7,
                stop: None,
            },
            Tool {
                x: 21,
                text: "Send".into(),
                cells: 4,
                stop: Some(0),
            },
        ];
        let look = Look {
            at,
            lit: 211,
            dim: 240,
            surface: String::new(),
            corners: None,
        };
        let rows = d.rows(dock, &berth, &tools, &look).unwrap();
        assert_eq!(rows.len(), usize::from(berth.height()));
        rows.iter().map(|row| plain(row)).collect()
    }

    #[test]
    fn the_box_is_drawn_across_its_column() {
        let dock = dock("hello", 4);
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, None);
        assert_eq!(
            rows,
            [
                " \u{256d}──────────────────────────\u{256e} ",
                " \u{2502} hello                    \u{2502} ",
                " \u{2502}   3 files         Send   \u{2502} ",
                " \u{2570}──────────────────────────\u{256f} ",
            ]
        );
        for row in &rows {
            assert_eq!(width(row), 30, "{row:?}");
        }
    }

    #[test]
    fn the_stop_with_the_keys_wears_the_brackets() {
        let dock = dock("hello", 4);
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, Some(At::Tools));
        assert_eq!(rows[2], " \u{2502}   3 files       [ Send ] \u{2502} ");
    }

    #[test]
    fn a_toolbar_in_the_border_is_drawn_in_it() {
        let mut dock = dock("hello", 4);
        dock.tools_in_border = true;
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, Some(At::Tools));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2], " \u{2570}── 3 files ──────[ Send ]─\u{256f} ");
        let rows = drawn(&mut d, &dock, None);
        assert_eq!(rows[2], " \u{2570}── 3 files ─────── Send ──\u{256f} ");
    }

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

    /// A raised box is its surface between its two side lines and nowhere
    /// else, on every row, with its top and bottom lines on rows of it.
    #[test]
    fn the_surface_of_a_raised_box_ends_at_its_line() {
        let dock = dock("hi", 3);
        let mut d = held(&dock);
        let berth = berth(&dock, &d, (0, 40), 10, 20).unwrap();
        let surface = "\x1b[48;2;18;18;18m";
        let look = Look {
            at: None,
            lit: 211,
            dim: 240,
            surface: surface.into(),
            corners: None,
        };
        let rows: Vec<String> = d
            .rows(&dock, &berth, &[], &look)
            .unwrap()
            .into_iter()
            .map(|row| String::from_utf8(row).unwrap())
            .collect();
        for row in &rows {
            let from = row.find(RAISED.left).expect("a left line") + RAISED.left.len();
            let to = row.rfind(RAISED.right).expect("a right line");
            let (before, inside, after) = (&row[..from], &row[from..to], &row[to..]);
            assert!(
                !before.contains(surface) && !after.contains(surface),
                "{row:?}"
            );
            assert!(inside.starts_with(surface), "{row:?}");
            // Put back after every reset but the one that ends it, so no cell
            // between the lines is left on the screen's background.
            let resets: Vec<usize> = inside.match_indices("\x1b[0m").map(|(at, _)| at).collect();
            let (end, others) = resets.split_last().expect("a reset after it");
            for at in others {
                assert!(inside[at + 4..].starts_with(surface), "{row:?}");
            }
            assert!(!inside[*end..].contains(surface), "{row:?}");
        }
        // As wide as the box without a surface, with its lines where that
        // one has its border.
        let flat = Look {
            surface: String::new(),
            ..look
        };
        let drawn = |rows: Vec<Vec<u8>>| rows.iter().map(|r| plain(r)).collect::<Vec<_>>();
        let was = drawn(d.rows(&dock, &berth, &[], &flat).unwrap());
        let is: Vec<String> = rows.iter().map(|r| plain(r.as_bytes())).collect();
        let cells = |row: &String| row.chars().count();
        assert_eq!(
            was.iter().map(cells).collect::<Vec<_>>(),
            is.iter().map(cells).collect::<Vec<_>>()
        );
        assert!(
            is[0]
                .trim()
                .chars()
                .skip(1)
                .take(5)
                .all(|c| c == '\u{2594}'),
            "{:?}",
            is[0]
        );
        let last = is.last().unwrap().trim();
        assert!(
            last.chars().skip(1).take(5).all(|c| c == '\u{2581}'),
            "{last:?}"
        );
    }

    #[test]
    fn an_empty_box_says_what_it_is_for_until_it_is_typed_in() {
        let dock = dock("", 4);
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, None);
        assert_eq!(rows[1], " \u{2502} Message #general         \u{2502} ");
        let rows = drawn(&mut d, &dock, Some(At::Typing));
        assert_eq!(rows[1], " \u{2502}                          \u{2502} ");
    }

    #[test]
    fn the_caret_is_a_block_while_typing_and_a_line_under_while_not() {
        let dock = dock("hello", 4);
        let berth = berth(&dock, &held(&dock), (0, 30), 20, 18).unwrap();
        let line = |at| {
            let mut d = held(&dock);
            d.typed(Action::Left, 20);
            let look = Look {
                at,
                lit: 211,
                dim: 240,
                surface: String::new(),
                corners: None,
            };
            let rows = d.rows(&dock, &berth, &[], &look).unwrap();
            String::from_utf8(rows[1].clone()).unwrap()
        };
        assert!(line(Some(At::Typing)).contains("hell\x1b[7mo\x1b[27m"));
        assert!(line(Some(At::Text)).contains("hell\x1b[4mo\x1b[24m"));
        assert!(line(Some(At::Tools)).contains("hello"));
        assert!(line(None).contains("hello"));
        // The border says who has the keys.
        assert!(line(Some(At::Text)).contains("\x1b[0;38;5;211m\u{2502}"));
        assert!(line(None).contains("\x1b[0;38;5;240m\u{2502}"));
    }

    #[test]
    fn more_lines_than_are_shown_scroll_with_the_caret() {
        let dock = dock("one\ntwo\nthree\nfour", 2);
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, Some(At::Text));
        assert!(rows[1].contains("three") && rows[2].contains("four"));
        d.walked(At::Text, Action::Top, 23, &[]);
        let rows = drawn(&mut d, &dock, Some(At::Text));
        assert!(rows[1].contains("one") && rows[2].contains("two"));
    }
}
