//! Which of many small things is meant, when they are told apart by sight?
//!
//! `Flow::Grid` opens it: a window over the middle of the screen with the
//! things side by side, as emoji are. A list has one to a row, so two thousand
//! of them are two thousand rows, and a `Menu` is read at a glance or not at
//! all. Here a screenful is a hundred, and `/` finds the rest by name.

use std::io::{self, Write};

use crossterm::{cursor, queue, style};

use crate::dock::Look;
use crate::edge::{Edge, OFF};
use crate::menu::{Pressed, Spot};
use crate::nav::Action;
use crate::width::{clean, truncate, width};

/// The cells a tile is drawn in: an emoji is two wide.
const TILE: usize = 2;
/// From one tile to the next: the tile, a bracket on each side of it, and a
/// cell so that two tiles' brackets are never side by side.
const PITCH: usize = TILE + 3;
/// The most tiles across, which with `DOWN` is a window that leaves some of
/// what it was opened over in sight on a screen of 100 columns.
const ACROSS: usize = 12;
/// The most rows of tiles.
const DOWN: usize = 8;
/// The rows that are not tiles: the two edges, the title, the name, and the
/// line that sets each of those two apart.
const FIXED: usize = 6;

/// The things to pick from, what was typed to find one, and the cursor.
pub(crate) struct Grid {
    title: String,
    /// Each item's names, a space between them. The first is what it is
    /// called, and it is found by any.
    names: Vec<String>,
    /// What was typed, as it was typed.
    typed: String,
    typing: bool,
    /// The items that match, best first, by their place in `names`.
    found: Vec<usize>,
    /// The place in `found` the cursor is on.
    sel: usize,
    /// The first row of tiles shown.
    top: usize,
    /// How many tiles across and down the window has, as last placed.
    shape: (usize, usize),
}

impl Grid {
    /// `None` with no items, as for a menu.
    pub fn new(title: &str, names: Vec<String>) -> Option<Self> {
        if names.is_empty() {
            return None;
        }
        Some(Self {
            title: clean(title).into_owned(),
            found: (0..names.len()).collect(),
            names: names.iter().map(|n| clean(n).into_owned()).collect(),
            typed: String::new(),
            typing: false,
            sel: 0,
            top: 0,
            shape: (1, 1),
        })
    }

    /// Whether letters are for the filter and not for moving.
    pub fn typing(&self) -> bool {
        self.typing
    }

    pub fn pressed(&mut self, action: Action) -> Pressed {
        if self.typing {
            return self.typed(action);
        }
        let (across, down) = self.shape;
        let last = self.found.len().saturating_sub(1);
        let from = self.sel - self.sel % across;
        match action {
            // Nothing found is nothing to pick, and not a reason to close.
            Action::Activate => {
                if let Some(&item) = self.found.get(self.sel) {
                    return Pressed::Done(Some(item));
                }
            }
            Action::Find => self.typing = true,
            // What was typed goes first, as it does for a list.
            Action::Cancel if !self.typed.is_empty() => {
                self.typed.clear();
                self.find();
            }
            Action::Cancel | Action::Back => return Pressed::Done(None),
            // Off an edge is nowhere: the window stands alone, so there is
            // nothing beside it that a held key should arrive at.
            Action::Close if self.sel > from => self.sel -= 1,
            Action::Open if self.sel < (from + across - 1).min(last) => self.sel += 1,
            Action::Up if self.sel >= across => self.sel -= across,
            Action::Down => self.down(across),
            Action::PageDown => (0..down.div_ceil(2)).for_each(|_| self.down(across)),
            Action::PageUp => {
                let rows = (self.sel / across).min(down.div_ceil(2));
                self.sel -= rows * across;
            }
            Action::Top => self.sel = 0,
            Action::Bottom => self.sel = last,
            Action::Leftmost => self.sel = from,
            Action::Rightmost => self.sel = (from + across - 1).min(last),
            _ => {}
        }
        Pressed::Stayed
    }

    /// A row down, onto the last tile where the row under is short of this
    /// column: it is the one `j` can only have meant.
    fn down(&mut self, across: usize) {
        let last = self.found.len().saturating_sub(1);
        if self.sel / across < last / across {
            self.sel = (self.sel + across).min(last);
        }
    }

    /// A key while the filter is typed in.
    fn typed(&mut self, action: Action) -> Pressed {
        match action {
            Action::Type(c) => self.typed.push(c),
            Action::Backspace => {
                self.typed.pop();
            }
            Action::DeleteWord => {
                let kept = self.typed.trim_end();
                let at = kept.rfind(' ').map_or(0, |space| space + 1);
                self.typed.truncate(at);
            }
            Action::Clear => self.typed.clear(),
            // The tiles have the keys next: `enter` again picks the first.
            Action::Accept => {
                self.typing = false;
                return Pressed::Stayed;
            }
            Action::Cancel => {
                self.typing = false;
                self.typed.clear();
            }
            // The arrows, which are not text.
            Action::Down => {
                self.typing = false;
                return Pressed::Stayed;
            }
            _ => return Pressed::Stayed,
        }
        self.find();
        Pressed::Stayed
    }

    /// Look for what is typed, and put the cursor on the first.
    ///
    /// Best first, where a list keeps its order (`filter`). A list's order is
    /// part of what it says. Here it is only where a thing is kept, and
    /// whoever types `fire` means the one called that and not `fire_engine`.
    fn find(&mut self) {
        let typed = self.typed.trim().to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        let mut found: Vec<(u8, usize)> = Vec::new();
        for (i, names) in self.names.iter().enumerate() {
            let names = names.to_lowercase();
            if words.iter().all(|word| names.contains(word)) {
                let rank = |name: &str| match name.strip_prefix(typed.as_str()) {
                    Some("") => 0,
                    Some(_) => 1,
                    None => 2,
                };
                found.push((names.split(' ').map(rank).min().unwrap_or(2), i));
            }
        }
        if !typed.is_empty() {
            found.sort_by_key(|(rank, _)| *rank);
        }
        self.found = found.into_iter().map(|(_, i)| i).collect();
        (self.sel, self.top) = (0, 0);
    }

    /// The middle of a window `cols` wide whose rows end above `floor`, and as
    /// many tiles as it has room for. `None` when not one fits.
    ///
    /// The size does not follow what is found: a window that shrank under each
    /// letter would move the tiles being looked at.
    pub fn place(&mut self, cols: u16, floor: u16) -> Option<Spot> {
        let (cols, floor) = (usize::from(cols), usize::from(floor));
        let across = (cols.saturating_sub(4) / PITCH).min(ACROSS);
        let down = floor.saturating_sub(FIXED).min(DOWN);
        if across == 0 || down == 0 {
            return None;
        }
        self.shape = (across, down);
        let row = self.sel / across;
        self.top = self.top.clamp((row + 1).saturating_sub(down), row);
        // A cell clear inside each edge.
        let (w, h) = (across * PITCH + 3, down + FIXED);
        let cells = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        Some(Spot {
            x: cells((cols - w.min(cols)) / 2),
            y: cells((floor - h) / 2),
            w: cells(w),
            h: cells(h),
            laps: None,
        })
    }

    /// Drawn at `at`, over whatever is there. `tile` says what an item looks
    /// like, and is asked only for those in sight.
    pub fn draw(
        &self,
        out: &mut impl Write,
        at: Spot,
        look: &Look,
        tile: &dyn Fn(usize) -> String,
    ) -> io::Result<()> {
        let inner = usize::from(at.w - 2);
        let edge = Edge::new(inner, true, look);
        let (across, down) = self.shape;
        let rule = format!("{OFF} {}{}{OFF} ", look.faint, "\u{2500}".repeat(inner - 2));

        let mut lines = vec![
            edge.top(),
            edge.row(self.heading(inner)),
            edge.row(rule.clone()),
        ];
        for row in self.top..self.top + down {
            let mut line = format!("{OFF} ");
            for place in row * across..(row + 1) * across {
                let room = " ".repeat(TILE);
                if place == self.sel && !self.typing && place < self.found.len() {
                    let bracket = format!("\x1b[0;38;5;{}m", look.lit);
                    line.push_str(&format!("{bracket}[{room}]{OFF} "));
                } else {
                    line.push_str(&format!(" {room}  "));
                }
            }
            lines.push(edge.row(line));
        }
        lines.push(edge.row(rule));
        lines.push(edge.row(self.name(inner)));
        lines.push(edge.bottom());

        for (y, line) in (at.y..).zip(lines) {
            out.write_all(&crate::image::before_line(&line))?;
            queue!(
                out,
                cursor::MoveTo(at.x, y),
                style::Print(line),
                style::Print(OFF)
            )?;
        }
        // Each at its own column, over the row it is in. Terminals do not agree
        // on how wide every emoji is, and written one after another, one that
        // is a cell off takes the rest of its row and the box's side with it.
        let shown = self.found.iter().enumerate();
        for (place, &item) in shown.skip(self.top * across).take(across * down) {
            let cell = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
            let x = at.x + 3 + cell(place % across * PITCH);
            let y = at.y + 3 + cell(place / across - self.top);
            let tile = edge.on_surface(truncate(&clean(&tile(item)), TILE));
            out.write_all(&crate::image::before_line(&tile))?;
            queue!(
                out,
                cursor::MoveTo(x, y),
                style::Print(tile),
                style::Print(OFF)
            )?;
        }
        Ok(())
    }

    /// The first row: what is asked, or what was typed, and how many there are.
    fn heading(&self, inner: usize) -> String {
        let left = match self.typing || !self.typed.is_empty() {
            true => {
                let caret = if self.typing { "\x1b[7m \x1b[27m" } else { "" };
                format!("\x1b[38;5;211m/\x1b[39m {}{caret}", clean(&self.typed))
            }
            false => format!("\x1b[1m{}\x1b[22m", self.title),
        };
        ends(&left, &format!("{DIM}{}", self.found.len()), inner)
    }

    /// The last row: what the tile under the cursor is called.
    fn name(&self, inner: usize) -> String {
        let Some(&item) = self.found.get(self.sel) else {
            return ends(&format!("{DIM}nothing by that name"), "", inner);
        };
        let (first, others) = match self.names[item].split_once(' ') {
            Some((first, others)) => (first, others),
            None => (self.names[item].as_str(), ""),
        };
        ends(&format!("\x1b[1m{first}\x1b[22m  {DIM}{others}"), "", inner)
    }
}

/// What is there to be read once and not again.
const DIM: &str = "\x1b[38;5;245m";

/// `left` and `right` at the two ends of `inner` cells, two clear at each.
fn ends(left: &str, right: &str, inner: usize) -> String {
    let room = inner.saturating_sub(4 + width(right));
    let left = truncate(left, room);
    let between = " ".repeat(room - width(&left));
    format!("{OFF}  {left}{OFF}{between}{right}{OFF}  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(names: &[&str]) -> Grid {
        let names = names.iter().map(|n| n.to_string()).collect();
        Grid::new("Pick", names).expect("a grid with items")
    }

    fn type_in(g: &mut Grid, text: &str) {
        g.pressed(Action::Find);
        for c in text.chars() {
            g.pressed(Action::Type(c));
        }
    }

    /// The names found, best first.
    fn found(g: &Grid) -> Vec<&str> {
        g.found.iter().map(|&i| g.names[i].as_str()).collect()
    }

    #[test]
    fn it_is_walked_in_both_directions_and_not_off_its_edges() {
        let names: Vec<String> = (0..30).map(|i| format!("n{i}")).collect();
        let mut g = Grid::new("Pick", names).unwrap();
        // 12 across, so rows of 12, 12 and 6.
        g.place(80, 24).unwrap();
        let mut at = |keys: &[Action]| {
            for &key in keys {
                assert_eq!(g.pressed(key), Pressed::Stayed);
            }
            g.sel
        };
        use Action::*;
        assert_eq!(at(&[Close, Up]), 0);
        assert_eq!(at(&[Open, Open, Down]), 14);
        assert_eq!(at(&[Rightmost, Open]), 23, "the end of a row is its end");
        assert_eq!(at(&[Down]), 29, "a short row is entered at its last");
        assert_eq!(at(&[Down]), 29);
        assert_eq!(at(&[Leftmost]), 24);
        assert_eq!(at(&[Up, Up]), 0);
        assert_eq!(at(&[Bottom]), 29);
        assert_eq!(at(&[Top]), 0);
        // Half a window: more than there is stops at what there is.
        assert_eq!(at(&[PageDown]), 24);
        assert_eq!(at(&[PageUp]), 0);
        assert_eq!(g.pressed(Activate), Pressed::Done(Some(0)));
        assert_eq!(g.pressed(Cancel), Pressed::Done(None));
        assert!(Grid::new("Pick", Vec::new()).is_none());
    }

    #[test]
    fn what_is_typed_finds_by_any_name_the_one_called_that_first() {
        let mut g = grid(&[
            "campfire",
            "fire_engine",
            "fire flame",
            "+1 thumbsup",
            "wave",
        ]);
        g.place(80, 24).unwrap();
        type_in(&mut g, "fire");
        assert_eq!(found(&g), ["fire flame", "fire_engine", "campfire"]);
        // `enter` gives the tiles the keys, and again picks.
        assert_eq!(g.pressed(Action::Accept), Pressed::Stayed);
        assert!(!g.typing());
        assert_eq!(g.pressed(Action::Activate), Pressed::Done(Some(2)));
        // `esc` takes what was typed away first, and then closes.
        assert_eq!(g.pressed(Action::Cancel), Pressed::Stayed);
        assert_eq!(g.found.len(), 5);
        type_in(&mut g, "THUMBS");
        assert_eq!(found(&g), ["+1 thumbsup"]);
        g.pressed(Action::Clear);
        type_in(&mut g, "engine fi");
        assert_eq!(found(&g), ["fire_engine"], "words in any order");
        g.pressed(Action::Cancel);
        type_in(&mut g, "zzz");
        g.pressed(Action::Accept);
        assert_eq!(g.pressed(Action::Activate), Pressed::Stayed);
        assert_eq!(g.pressed(Action::Down), Pressed::Stayed);
    }

    #[test]
    fn it_shows_fewer_in_a_small_window_and_keeps_the_cursor_in_sight() {
        let names: Vec<String> = (0..500).map(|i| format!("n{i}")).collect();
        let mut g = Grid::new("Pick", names).unwrap();
        let at = g.place(80, 23).unwrap();
        assert_eq!((g.shape, at.w, at.h), ((12, 8), 63, 14));
        assert_eq!((at.x, at.y), (8, 4));
        g.pressed(Action::Bottom);
        g.place(80, 23).unwrap();
        assert_eq!(g.top, 500 / 12 - 7);
        // Up inside what is shown does not scroll it.
        g.pressed(Action::Up);
        g.place(80, 23).unwrap();
        assert_eq!(g.top, 500 / 12 - 7);
        // The cursor stays on its item when the window is made smaller.
        let at = g.place(30, 10).unwrap();
        assert_eq!((g.shape, at.w), ((5, 4), 28));
        assert!((g.top..g.top + 4).contains(&(g.sel / 5)));
        assert!(g.place(8, 23).is_none() && g.place(80, 6).is_none());
    }

    #[test]
    fn only_the_tiles_in_sight_are_asked_for() {
        let names: Vec<String> = (0..500).map(|i| format!("n{i}")).collect();
        let mut g = Grid::new("Pick", names).unwrap();
        let at = g.place(80, 23).unwrap();
        let look = Look {
            at: None,
            lit: 211,
            dim: 240,
            surface: String::new(),
            faint: String::new(),
            corners: None,
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let mut out = Vec::new();
        g.draw(&mut out, at, &look, &|item| {
            asked.borrow_mut().push(item);
            "\u{1f525}".into()
        })
        .unwrap();
        assert_eq!(*asked.borrow(), (0..96).collect::<Vec<_>>());
        let line = |row: usize| {
            let out = String::from_utf8(out.clone()).unwrap();
            let line = out.split('\u{2502}').nth(2 * row - 1).unwrap().to_string();
            crate::width::unstyled(&line).into_owned()
        };
        // Every row is as wide as the box, whatever is on it.
        for row in 1..=12 {
            assert_eq!(width(&line(row)), 61, "{:?}", line(row));
        }
        assert!(line(3).starts_with(" [  ]  "), "{:?}", line(3));
        // The first tile is between the brackets, the next a pitch along.
        let out = String::from_utf8(out.clone()).unwrap();
        for x in [at.x + 3, at.x + 8] {
            let tile = format!("\x1b[{};{}H\u{1f525}", at.y + 4, x + 1);
            assert!(out.contains(&tile), "{tile:?}");
        }
        assert!(line(12).starts_with("  n0"), "{:?}", line(12));
    }
}
