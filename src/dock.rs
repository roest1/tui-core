//! How is a box under a column written in, and how much of the column does it
//! take?
//!
//! `Screen::dock` says there is one. Everything about it that is not the
//! screen's is here: the text and the caret, what each key does to them and
//! where it leaves the box, the rows the box takes from its column, and its
//! lines as they are drawn. `app` decides who has the keys, and so which of
//! two boxes is the quiet one, and sends the lines.

use std::io;

use crossterm::{cursor, queue, style};

use crate::edge::{Edge, Paint, OFF};
use crate::menu::{Door, Lap, Menu};
use crate::nav::Action;
use crate::screen::{Dock, DockEdit, DockEvent, Offers};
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
    /// What could be written at the caret, while it is offered.
    offered: Option<Offered>,
    /// The `Offers::from` that `esc` closed the menu of.
    waved: Option<usize>,
}

/// `Offers`, as they are on the screen.
struct Offered {
    offers: Offers,
    menu: Menu,
}

impl Docked {
    fn of(key: u64, text: &str) -> Self {
        Self {
            key,
            text: lines(text),
            stop: 0,
            offered: None,
            waved: None,
        }
    }

    /// The text up to the caret, for `Screen::offers`.
    pub fn before(&self) -> &str {
        &self.text.text[..self.text.cursor]
    }

    /// Offer these from now on, or nothing. The menu's cursor stays where it
    /// is while they are the same ones, and is on the first of any others.
    pub fn offer(&mut self, offers: Option<Offers>) {
        let Some(offers) = offers.filter(|o| !o.items.is_empty()) else {
            (self.offered, self.waved) = (None, None);
            return;
        };
        if self.waved == Some(offers.from) {
            return;
        }
        self.waved = None;
        if self.offered.as_ref().is_some_and(|o| o.offers == offers) {
            return;
        }
        let labels = offers.items.iter().map(|o| o.label.clone()).collect();
        self.offered = Menu::new(labels, 0).map(|menu| Offered { offers, menu });
    }

    /// Nothing is offered while nobody types. What `esc` closed stays closed.
    pub fn withdraw(&mut self) {
        self.offered = None;
    }

    /// The menu of what is offered.
    pub fn menu(&self) -> Option<&Menu> {
        self.offered.as_ref().map(|offered| &offered.menu)
    }

    /// What the menu opens from: the first cell of the piece a pick would
    /// replace. Always over it, as under it is the rest of the box. `pictured`
    /// says the box's line is pictures, so that a menu's can cross it.
    pub fn door(&mut self, berth: &Berth, floor: u16, pictured: bool) -> Option<Door> {
        let from = self.offered.as_ref()?.offers.from;
        let lines = self.text.wrap_lines(berth.wrap());
        let (at_row, _) = self.text.cursor_visual(&lines);
        self.text.follow(at_row, berth.lines.into());
        let (row, col) = self.text.visual_of(from, &lines);
        // The piece can begin on a line scrolled off the top of the box.
        let down = row.saturating_sub(self.text.scroll) as u16;
        Some(Door {
            // The border and the space inside it.
            x: berth.x + INSET + 2 + col as u16,
            under: floor,
            over: berth.y + 1 + down,
            lap: pictured.then(|| berth.lap()),
            end: false,
        })
    }

    /// A key of the menu's, or `None` for one that is the text's.
    fn picking(&mut self, action: Action) -> Option<Typed> {
        let offered = self.offered.as_mut()?;
        match action {
            Action::Up | Action::Down => offered.menu.walk(action),
            Action::Cancel => {
                self.waved = Some(offered.offers.from);
                self.offered = None;
            }
            Action::Accept => {
                let Offered { offers, menu } = self.offered.take()?;
                let picked = offers.items.get(menu.at())?;
                self.text.replace_back(offers.from, &picked.text);
                return Some(Typed::Tell(self.changed()));
            }
            _ => return None,
        }
        Some(Typed::Nothing)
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
        if let Some(done) = self.picking(action) {
            return done;
        }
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
            Action::Alt(_) | Action::Ctrl(_) => return Typed::Tell(DockEvent::Key(action)),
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

        let edge = Edge::new(inner, look.at.is_some(), look);
        let mut bodies = vec![edge.top()];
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
            bodies.push(edge.row(format!("{OFF} {text}{pad} ")));
        }
        for line in dock.shown.iter().take(berth.shown.into()) {
            let text = truncate(&clean(line), content);
            let pad = " ".repeat(content.saturating_sub(width(&text)));
            bodies.push(edge.row(format!("{OFF} {text}{OFF}{pad} ")));
        }
        let on = (look.at == Some(At::Tools)).then_some(self.stop);
        let first = berth.x + INSET + 1;
        if berth.ruled {
            let line = "\u{2500}".repeat(content);
            bodies.push(edge.row(format!("{OFF} {}{line}{OFF} ", look.faint)));
        }
        if berth.tools_row {
            bodies.push(edge.row(strip(tools, first, inner, on, look.lit)));
        }
        bodies.push(edge.bottom());
        across(berth, &bodies)
    }
}

/// The rows of a box that is not drawn (`Dock::quiet`): `line` where the first
/// line of the text was, and the others empty. As many as the box has, each as
/// wide as the column.
pub(crate) fn quiet(line: &str, berth: &Berth) -> io::Result<Vec<Vec<u8>>> {
    let inner = usize::from(berth.width.saturating_sub(2 * INSET));
    // In from the box's side by the border and the space, as the text is.
    let line = truncate(&clean(line), inner.saturating_sub(4));
    let pad = " ".repeat(inner.saturating_sub(2 + width(&line)));
    let mut bodies = vec![" ".repeat(inner); berth.height().into()];
    // After the top border's row.
    if let Some(body) = bodies.get_mut(1) {
        *body = format!("  \x1b[38;5;{QUIET}m{line}{OFF}{pad}");
    }
    across(berth, &bodies)
}

/// `bodies` as the rows of `berth`, each sent to its place and with the cells
/// a box leaves empty at its sides.
fn across(berth: &Berth, bodies: &[String]) -> io::Result<Vec<Vec<u8>>> {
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

/// The rows a column has when its dock can spare one for the line between the
/// text and the toolbar. A window 24 rows tall has 20 or so; in a shorter one
/// the row is worth more as a message.
const RULED_FROM: u16 = 16;

/// The narrowest column a dock is drawn in. In less, the border, the space
/// inside it and the caret's cell leave no word room to be written.
const NARROWEST: u16 = 16;

/// The cursor of a box that has the keys and is not being typed in: under the
/// character, where the reversed block says a letter would be text.
const UNDER: (&str, &str) = ("\x1b[4m", "\x1b[24m");

/// The grey of what is read and not pressed: the placeholder, and the words of
/// a toolbar. The modal box's hints are the same.
const QUIET: u8 = 245;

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
    /// Whether there is a line between the text and the toolbar.
    pub ruled: bool,
    /// The rows of `Dock::shown`.
    pub shown: u16,
}

impl Berth {
    /// The rows it takes: the text, the two borders, the toolbar's row and the
    /// line over it.
    pub fn height(&self) -> u16 {
        self.lines + self.shown + 2 + u16::from(self.tools_row) + u16::from(self.ruled)
    }

    /// Where a menu can cross its top border: between the corners, which are
    /// two cells each.
    fn lap(&self) -> Lap {
        Lap {
            top: self.y,
            left: self.x + INSET + 2,
            right: (self.x + self.width).saturating_sub(INSET + 2),
        }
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
    docked: &mut Docked,
    (x0, x1): (u16, u16),
    floor: u16,
    have: u16,
) -> Option<Berth> {
    let width = x1.saturating_sub(x0);
    if width < NARROWEST {
        return None;
    }
    let tools_row = !(dock.tools.left.is_empty() && dock.tools.right.is_empty());
    let mut berth = Berth {
        x: x0,
        y: 0,
        width,
        lines: 0,
        tools_row,
        ruled: tools_row && have >= RULED_FROM,
        shown: 0,
    };
    let room = have.checked_sub(berth.height() + 1).filter(|&r| r > 0)?;
    // Before anything is measured, and here because only here is it known how
    // wide a line is.
    docked.text.stand(&dock.stands, berth.wrap());
    let text = docked.text.wrap_lines(berth.wrap()).len();
    let most = usize::from(dock.max_lines.max(1).min(room));
    berth.lines = text.clamp(1, most) as u16;
    // What is written comes first where there is not room for both.
    let left = usize::from(room.saturating_sub(berth.lines));
    berth.shown = dock.shown.len().min(left) as u16;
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
    /// The color of the line between the text and the toolbar, as an escape
    /// sequence: it parts two things in one box, so it is fainter than the
    /// box's own.
    pub faint: String,
    /// What the line of a raised box is painted in, where the terminal can be
    /// sent it as pictures. `None` is the glyphs, with square corners.
    pub corners: Option<Paint>,
}

/// What a cell of a toolbar is drawn in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
    Plain,
    /// A word that is read.
    Word,
    /// The stop with the keys.
    On,
    /// The brackets around it.
    Bracket,
}

/// A toolbar: `inner` cells, the first of them at `first`. `on` is the stop the
/// brackets are around, and `bracket` their color.
fn strip(tools: &[Tool], first: u16, inner: usize, on: Option<usize>, bracket: u8) -> String {
    let mut cells: Vec<(Ink, &str)> = vec![(Ink::Plain, " "); inner];
    let mut set = |at: Option<usize>, ink: Ink, text| {
        if let Some(cell) = at.and_then(|at| cells.get_mut(at)) {
            *cell = (ink, text);
        }
    };
    let inside = |tool: &Tool| {
        let at = usize::from(tool.x.checked_sub(first)?);
        (at + usize::from(tool.cells) <= inner).then_some(at)
    };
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
                Ink::Plain => OFF.to_string(),
                Ink::Word => format!("\x1b[0;38;5;{QUIET}m"),
                Ink::On => "\x1b[0;1;38;5;255m".to_string(),
                Ink::Bracket => format!("\x1b[0;38;5;{bracket}m"),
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
            ..Dock::default()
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
        let b = berth(&one, &mut held(&one), (0, 40), 30, 28).unwrap();
        // One line, two borders, the toolbar's row and the line over it.
        assert_eq!((b.lines, b.height(), b.y), (1, 5, 25));

        let three = dock("a\nb\nc", 4);
        let b = berth(&three, &mut held(&three), (0, 40), 30, 28).unwrap();
        assert_eq!((b.lines, b.height(), b.y), (3, 7, 23));

        let many = dock("a\nb\nc\nd\ne\nf", 4);
        let b = berth(&many, &mut held(&many), (0, 40), 30, 28).unwrap();
        assert_eq!((b.lines, b.y), (4, 22));
    }

    #[test]
    fn a_long_line_is_as_many_as_it_wraps_to() {
        let long = dock(&"word ".repeat(20), 6);
        let b = berth(&long, &mut held(&long), (10, 40), 30, 28).unwrap();
        // 30 cells of column, 23 of them the text's.
        assert_eq!(b.wrap(), 23);
        assert_eq!(b.lines, 5);
    }

    #[test]
    fn a_toolbar_with_nothing_in_it_costs_no_row() {
        let mut d = dock("", 4);
        d.tools = Header::default();
        assert_eq!(
            berth(&d, &mut held(&d), (0, 40), 30, 28).unwrap().height(),
            3
        );
    }

    #[test]
    fn a_column_keeps_a_row_of_its_own_or_has_no_dock() {
        let d = dock("a\nb\nc", 4);
        // Six rows: one for the column, and a box of five has two of text.
        let b = berth(&d, &mut held(&d), (0, 40), 10, 6).unwrap();
        assert_eq!((b.lines, b.y), (2, 5));
        assert_eq!(berth(&d, &mut held(&d), (0, 40), 10, 4), None);
        assert_eq!(berth(&d, &mut held(&d), (0, NARROWEST - 1), 30, 28), None);
        // No lines is one line.
        let none = dock("", 0);
        assert_eq!(
            berth(&none, &mut held(&none), (0, 40), 30, 28)
                .unwrap()
                .lines,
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
    fn a_chord_while_typing_is_told_to_the_screen() {
        let mut d = Docked::of(1, "");
        d.typed(Action::Type('a'), 20);
        for chord in [Action::Alt('e'), Action::Ctrl('v')] {
            assert_eq!(d.typed(chord, 20), Typed::Tell(DockEvent::Key(chord)));
        }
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
            faint: String::new(),
            corners: None,
        };
        let rows = d.rows(dock, &berth, &tools, &look).unwrap();
        assert_eq!(rows.len(), usize::from(berth.height()));
        rows.iter().map(|row| plain(row)).collect()
    }

    /// Every measurement goes by what is drawn, and every change is told with
    /// what the text has.
    #[test]
    fn a_piece_that_stands_for_something_is_one_letter_wide_as_it_is_drawn() {
        let mut dock = dock("hi <@U1> yo", 4);
        dock.stands = vec![("<@U1>".into(), "@Ada Lovelace".into())];
        let mut d = held(&dock);
        let row = drawn(&mut d, &dock, None).swap_remove(1);
        assert!(row.contains("\u{2502} hi @Ada Lovelace yo "), "{row:?}");
        assert_eq!(width(&row), 30);
        for _ in 0..3 {
            d.typed(Action::Left, 23);
        }
        assert_eq!(d.before(), "hi <@U1>");
        d.typed(Action::Left, 23);
        assert_eq!(d.before(), "hi ", "over the whole of it");
        d.typed(Action::Right, 23);
        assert_eq!(
            d.typed(Action::Backspace, 23),
            Typed::Tell(DockEvent::Changed("hi  yo".into()))
        );

        // One wider than the box is cut to it and not drawn over its border.
        dock.stands[0].1 = "@".to_string() + &"x".repeat(60);
        dock.text = "<@U1>".into();
        for row in drawn(&mut held(&dock), &dock, None) {
            assert_eq!(width(&row), 30, "{row:?}");
        }
    }

    fn offers(from: usize, items: &[&str]) -> Option<Offers> {
        let items = items.iter().map(|text| crate::screen::Offer {
            label: text.to_uppercase(),
            text: format!("<{text}>"),
        });
        Some(Offers {
            from,
            items: items.collect(),
        })
    }

    #[test]
    fn a_pick_replaces_the_piece_before_the_caret_and_no_more() {
        let mut d = held(&dock("hi @ad yo", 4));
        for _ in 0..3 {
            d.typed(Action::Left, 23);
        }
        assert_eq!(d.before(), "hi @ad");
        d.offer(offers(3, &["ada", "adam"]));
        assert_eq!(d.typed(Action::Down, 23), Typed::Nothing);
        // The same again is not a new menu.
        d.offer(offers(3, &["ada", "adam"]));
        assert_eq!(
            d.typed(Action::Accept, 23),
            Typed::Tell(DockEvent::Changed("hi <adam> yo".into()))
        );
        assert_eq!(d.before(), "hi <adam>");
        // With nothing offered `enter` is a line again.
        assert_eq!(
            d.typed(Action::Accept, 23),
            Typed::Tell(DockEvent::Changed("hi <adam>\n yo".into()))
        );
    }

    #[test]
    fn what_esc_closed_stays_closed_until_there_was_nothing_to_offer() {
        let mut d = held(&dock("@a", 4));
        d.offer(offers(0, &["ada"]));
        assert_eq!(d.typed(Action::Cancel, 23), Typed::Nothing);
        assert!(d.menu().is_none());
        d.offer(offers(0, &["ada", "alan"]));
        assert!(d.menu().is_none(), "the same piece, a letter later");
        assert_eq!(d.typed(Action::Cancel, 23), Typed::Stop);
        d.withdraw();
        d.offer(offers(0, &["ada"]));
        assert!(d.menu().is_none(), "typing again");
        d.offer(offers(5, &["ada"]));
        assert!(d.menu().is_some(), "another piece");
        d.typed(Action::Cancel, 23);
        d.offer(None);
        d.offer(offers(5, &["ada"]));
        assert!(d.menu().is_some(), "begun again");
    }

    #[test]
    fn the_menu_is_over_the_line_its_piece_is_on() {
        let d = dock("one\ntwo @a", 4);
        let mut held = held(&d);
        let b = berth(&d, &mut held, (10, 40), 30, 28).unwrap();
        assert!(held.door(&b, 30, false).is_none());
        held.offer(offers(8, &["ada"]));
        let door = held.door(&b, 30, false).unwrap();
        // The column's first cell, the inset, the border and the space.
        assert_eq!((door.x, door.over), (10 + 3 + 4, b.y + 2));
        let at = held.menu().unwrap().place(door, 80, 30).unwrap();
        assert_eq!(at.y + at.h, b.y + 2, "over it, wherever the room is");
        assert_eq!(at.laps, None, "glyphs cannot cross the box's line");

        let door = held.door(&b, 30, true).unwrap();
        let at = held.menu().unwrap().place(door, 80, 30).unwrap();
        assert_eq!((at.y + at.h, at.laps), (b.y + 2, Some(b.y)));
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
                " \u{2502} ──────────────────────── \u{2502} ",
                " \u{2502}   3 files         Send   \u{2502} ",
                " \u{2570}──────────────────────────\u{256f} ",
            ]
        );
        for row in &rows {
            assert_eq!(width(row), 30, "{row:?}");
        }
    }

    /// The line is between the text and the toolbar, a cell clear of the box at
    /// each end, and the first thing a short column gives up.
    #[test]
    fn a_quiet_box_is_one_line_where_its_text_was() {
        let dock = dock("one\ntwo", 4);
        let mut d = held(&dock);
        let berth = berth(&dock, &mut d, (0, 30), 20, 18).unwrap();
        let boxed = drawn(&mut d, &dock, None);
        let row = |line: &str| -> Vec<String> {
            let rows = super::quiet(line, &berth).unwrap();
            rows.iter().map(|row| plain(row)).collect()
        };
        let rows = row("one");
        // The same rows and the same cells, so nothing of the box is left.
        assert_eq!(rows.len(), boxed.len());
        assert!(rows.iter().all(|row| width(row) == 30), "{rows:?}");
        let at = |rows: &[String]| rows.iter().position(|row| row.contains("one"));
        assert_eq!(at(&rows), at(&boxed));
        let text = &boxed[at(&boxed).unwrap()];
        let cells = |row: &str| width(&row[..row.find("one").unwrap()]);
        assert_eq!(cells(&rows[1]), cells(text));
        assert!(rows
            .iter()
            .enumerate()
            .all(|(i, row)| i == 1 || row.trim().is_empty()));

        // Cut to the column, and what is in it cannot leave its row.
        let long = row(&"word ".repeat(20));
        assert!(long.iter().all(|row| width(row) == 30), "{long:?}");
        assert!(long[1].contains('\u{2026}'));
        assert!(row("a\x1b[2Jb\nc")[1].trim() == "abc");
    }

    #[test]
    fn a_line_parts_the_text_from_the_toolbar_where_there_is_room() {
        let dock = dock("hello", 4);
        let of = |have| berth(&dock, &mut held(&dock), (0, 30), 30, have).unwrap();
        assert!(of(RULED_FROM).ruled && !of(RULED_FROM - 1).ruled);
        let look = Look {
            at: None,
            lit: 211,
            dim: 240,
            surface: String::new(),
            faint: "\x1b[38;2;50;50;50m".into(),
            corners: None,
        };
        let rows = held(&dock).rows(&dock, &of(RULED_FROM), &[], &look);
        let row = rows.unwrap().swap_remove(2);
        let line = "\u{2500}".repeat(24);
        assert_eq!(plain(&row), format!(" \u{2502} {line} \u{2502} "));
        assert!(String::from_utf8(row)
            .unwrap()
            .contains(&format!("50m{line}")));
        // With no toolbar there is nothing to part.
        let bare = Dock {
            tools: Header::default(),
            ..dock.clone()
        };
        let b = berth(&bare, &mut held(&bare), (0, 30), 30, 28).unwrap();
        assert!(!b.ruled);
    }

    #[test]
    fn the_stop_with_the_keys_wears_the_brackets() {
        let dock = dock("hello", 4);
        let mut d = held(&dock);
        let rows = drawn(&mut d, &dock, Some(At::Tools));
        assert_eq!(rows[3], " \u{2502}   3 files       [ Send ] \u{2502} ");
    }

    /// A raised box is its surface between its two side lines and nowhere
    /// else, on every row, with its top and bottom lines on rows of it.
    #[test]
    fn the_surface_of_a_raised_box_ends_at_its_line() {
        let dock = dock("hi", 3);
        let mut d = held(&dock);
        let berth = berth(&dock, &mut d, (0, 40), 10, 20).unwrap();
        let surface = "\x1b[48;2;18;18;18m";
        let look = Look {
            at: None,
            lit: 211,
            dim: 240,
            surface: surface.into(),
            faint: String::new(),
            corners: None,
        };
        let rows: Vec<String> = d
            .rows(&dock, &berth, &[], &look)
            .unwrap()
            .into_iter()
            .map(|row| String::from_utf8(row).unwrap())
            .collect();
        for row in &rows {
            let from = row.find("\u{1fb87}").expect("a left line") + "\u{1fb87}".len();
            let to = row.rfind("\u{258e}").expect("a right line");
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
        let berth = berth(&dock, &mut held(&dock), (0, 30), 20, 18).unwrap();
        let line = |at| {
            let mut d = held(&dock);
            d.typed(Action::Left, 20);
            let look = Look {
                at,
                lit: 211,
                dim: 240,
                surface: String::new(),
                faint: String::new(),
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

    #[test]
    fn lines_shown_with_the_text_are_under_it_and_give_way_to_it() {
        let dock = Dock {
            shown: vec!["one".into(), "two".into()],
            ..dock("hello", 4)
        };
        let mut docked = held(&dock);
        let berth = berth(&dock, &mut docked, (0, 40), 30, 20).unwrap();
        assert_eq!((berth.lines, berth.shown), (1, 2));
        // A column with a row for the text and one more has the first of them.
        let short = berth_of(&dock, 6);
        assert_eq!((short.lines, short.shown), (1, 1));
    }

    fn berth_of(dock: &Dock, have: u16) -> Berth {
        berth(dock, &mut held(dock), (0, 40), 30, have).unwrap()
    }
}
