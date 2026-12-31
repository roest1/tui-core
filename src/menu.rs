//! Which of a few things is meant, asked beside what was pressed?
//!
//! `Flow::Menu` opens it. A screen pushed over the whole window is a place to
//! go and look for something; this is for a choice small enough to be read at
//! a glance, where losing sight of what it is about would be the larger cost.

use std::io::{self, Write};

use crossterm::{cursor, queue, style};

use crate::dock::Look;
use crate::edge::{Edge, OFF};
use crate::grid::Grid;
use crate::nav::Action;
use crate::screen::FooterItem;
use crate::width::{clean, truncate, width};

/// The cells of a row before an item's text: the space a bracket is in, and
/// one on each side of it. As many are after it.
const PAD: u16 = 3;

/// What is open over the screen, with every key until it is closed.
/// `Screen::chosen` is told what came of it.
pub(crate) enum Popup {
    Menu(Menu),
    Grid(Grid),
}

impl Popup {
    pub fn pressed(&mut self, action: Action) -> Pressed {
        match self {
            Popup::Menu(menu) => menu.pressed(action),
            Popup::Grid(grid) => grid.pressed(action),
        }
    }

    /// Whether letters are text and not keys.
    pub fn typing(&self) -> bool {
        matches!(self, Popup::Grid(grid) if grid.typing())
    }

    /// Where it goes: a menu by its `door`, a grid in the middle.
    pub fn place(&mut self, door: Option<Door>, cols: u16, floor: u16) -> Option<Spot> {
        match self {
            Popup::Menu(menu) => menu.place(door?, cols, floor),
            Popup::Grid(grid) => grid.place(cols, floor),
        }
    }

    /// What the keys do meanwhile, whatever region it is over.
    pub fn keys(&self) -> Vec<FooterItem> {
        let key = FooterItem::new;
        match self {
            Popup::Menu(menu) if menu.checks => vec![
                key("j/k", "move"),
                key("space", "on or off"),
                key("enter", "done"),
            ],
            Popup::Menu(_) => vec![
                key("j/k", "move"),
                key("enter", "pick"),
                key("esc", "close"),
            ],
            Popup::Grid(grid) if grid.typing() => {
                vec![key("enter", "to the tiles"), key("esc", "clear")]
            }
            Popup::Grid(_) => vec![
                key("hjkl", "move"),
                key("/", "filter"),
                key("enter", "pick"),
                key("esc", "close"),
            ],
        }
    }
}

/// The choices, and the one the cursor is on.
pub(crate) struct Menu {
    items: Vec<String>,
    sel: usize,
    /// Opened beside a mark that keeps the cursor on it meanwhile, so only
    /// sideways, `esc` and `-` leave: see `Screen::menu_at_end`.
    pub beside: bool,
    /// Its lines are turned on and off: see `Flow::Checks`.
    pub checks: bool,
}

/// What a key did in a popup.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pressed {
    /// The cursor moved, or the key is not one it has.
    Stayed,
    /// `space` on a line of a menu of checks.
    Toggled(usize),
    /// `l` on a menu of checks: closed, and the key goes on to the pane.
    Onward,
    /// Closed, with the item picked or with none.
    Done(Option<usize>),
}

impl Menu {
    /// With the cursor on item `at`, or the last when there are fewer. `None`
    /// with no items: a menu with nothing in it cannot be answered.
    pub fn new(items: Vec<String>, at: usize) -> Option<Self> {
        let sel = at.min(items.len().checked_sub(1)?);
        let items = items.iter().map(|item| clean(item).into_owned()).collect();
        Some(Self {
            items,
            sel,
            beside: false,
            checks: false,
        })
    }

    /// Show these lines from now on, with the cursor where it was.
    pub fn relabel(&mut self, items: Vec<String>) {
        if items.is_empty() {
            return;
        }
        self.sel = self.sel.min(items.len() - 1);
        self.items = items.iter().map(|item| clean(item).into_owned()).collect();
    }

    pub fn pressed(&mut self, action: Action) -> Pressed {
        match action {
            Action::Key(' ') if self.checks => return Pressed::Toggled(self.sel),
            Action::Close if self.checks => return Pressed::Done(None),
            Action::Open if self.checks && !self.beside => return Pressed::Onward,
            Action::Activate => return Pressed::Done(Some(self.sel)),
            // The edge is the door, as it is for a list: what is above the
            // first item is what the menu was opened from.
            Action::Up if self.sel == 0 && !self.beside => return Pressed::Done(None),
            Action::Close | Action::Open if self.beside => return Pressed::Done(None),
            Action::Cancel | Action::Back => return Pressed::Done(None),
            _ => self.walk(action),
        }
        Pressed::Stayed
    }

    /// Move the cursor, which stays on the first and the last item at the ends.
    pub fn walk(&mut self, action: Action) {
        let last = self.items.len() - 1;
        match action {
            Action::Up => self.sel = self.sel.saturating_sub(1),
            Action::Down => self.sel = (self.sel + 1).min(last),
            Action::Top => self.sel = 0,
            Action::Bottom => self.sel = last,
            _ => {}
        }
    }

    /// The item the cursor is on.
    pub fn at(&self) -> usize {
        self.sel
    }

    /// Where it goes: under `door`, or over it where there is more room, and
    /// never past the edges of a window `cols` wide whose rows end above
    /// `floor`. `None` when not one item fits.
    pub fn place(&self, door: Door, cols: u16, floor: u16) -> Option<Spot> {
        let widest = self.items.iter().map(|item| width(item)).max()?;
        let wanted = u16::try_from(widest).unwrap_or(u16::MAX);
        let w = wanted.saturating_add(2 * PAD + 2).min(cols);
        // Two cells of edge, and a cell to write in between the brackets.
        if w < 2 * PAD + 3 {
            return None;
        }
        let tall = u16::try_from(self.items.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        let (under, over) = (floor.saturating_sub(door.under), door.over);
        let (y, h) = if tall <= under || under >= over {
            (door.under, tall.min(under))
        } else {
            let h = tall.min(over);
            (over - h, h)
        };
        // Left of the mark it was opened from, so that sliding up to stay over
        // the box under the column never covers the mark.
        if let Some(limit) = door.end {
            let limit = limit.min(floor);
            let h = tall.min(limit);
            let y = door.under.min(limit - h);
            let x = door.x.saturating_sub(w);
            return (h > 2).then_some(Spot {
                x,
                y,
                w,
                h,
                laps: None,
            });
        }
        // Its text starts where that of what it was opened from does.
        let x = door.x.saturating_sub(PAD + 1);
        // One wider than the box it ends in has no line of the box to cross.
        let lap = door
            .lap
            .filter(|lap| y + h > lap.top && lap.left + w <= lap.right);
        let x = match lap {
            Some(lap) => x.clamp(lap.left, lap.right - w),
            None => x.min(cols - w),
        };
        let laps = lap.map(|lap| lap.top);
        (h > 2).then_some(Spot { x, y, w, h, laps })
    }

    /// Drawn at `at`, over whatever is there. More items than it has rows are
    /// scrolled to the cursor.
    pub fn draw(&self, out: &mut impl Write, at: Spot, look: &Look) -> io::Result<()> {
        let edge = Edge::new(usize::from(at.w - 2), true, look);
        let (rows, room) = (usize::from(at.h - 2), at.w - 2 - 2 * PAD);
        let top = (self.sel + 1).saturating_sub(rows);
        let mut lines = vec![edge.top()];
        for (i, item) in self.items.iter().enumerate().skip(top).take(rows) {
            let text = truncate(item, room.into());
            let after = " ".repeat(usize::from(room) - width(&text));
            let inside = match i == self.sel {
                true => {
                    let bracket = format!("\x1b[0;38;5;{}m", look.lit);
                    format!(" {bracket}[{OFF} \x1b[1;38;5;255m{text}{OFF} {bracket}]{OFF}{after} ")
                }
                false => format!("{OFF}   {text}{OFF}{after}   "),
            };
            let y = at.y + lines.len() as u16;
            lines.push(match at.laps {
                Some(top) if y >= top => edge.row_over(inside, y == top),
                _ => edge.row(inside),
            });
        }
        let last = at.y + lines.len() as u16;
        lines.push(match at.laps {
            Some(top) => edge.bottom_over(last == top),
            None => edge.bottom(),
        });
        for (y, line) in (at.y..).zip(lines) {
            out.write_all(&crate::image::before_line(&line))?;
            queue!(
                out,
                cursor::MoveTo(at.x, y),
                style::Print(line),
                style::Print(OFF)
            )?;
        }
        Ok(())
    }
}

/// What a menu was opened from: the first cell of its text, the first row
/// under it, and the row it begins on, which a menu over it ends above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Door {
    pub x: u16,
    pub under: u16,
    pub over: u16,
    /// The box it is in, when a menu over it ends inside that box.
    pub lap: Option<Lap>,
    /// `x` is instead the first cell past the menu, which is opened from a mark
    /// at the right of its column, and this is the first row the menu may not
    /// cover.
    pub end: Option<u16>,
}

/// The top border of a raised box, where a menu may cross it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lap {
    /// The row the border is on.
    pub top: u16,
    /// The first cell between its corners, and the first one after those.
    pub left: u16,
    pub right: u16,
}

/// The cells a popup covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// The row of the top border it crosses, of the box it ends inside.
    pub laps: Option<u16>,
}

impl Spot {
    /// Whether it covers any of the `w` cells from `x` on row `y`.
    pub fn covers(&self, x: u16, y: u16, w: u16) -> bool {
        (self.y..self.y + self.h).contains(&y) && x < self.x + self.w && self.x < x + w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(items: &[&str], at: usize) -> Menu {
        let items = items.iter().map(|item| item.to_string()).collect();
        Menu::new(items, at).expect("a menu with items")
    }

    #[test]
    fn it_is_walked_and_left_by_its_top_edge() {
        let mut m = menu(&["Acme", "Globex", "Initech"], 9);
        assert_eq!(m.sel, 2, "past the end is the last");
        assert_eq!(m.pressed(Action::Down), Pressed::Stayed);
        assert_eq!(m.sel, 2);
        assert_eq!(m.pressed(Action::Up), Pressed::Stayed);
        assert_eq!(m.pressed(Action::Activate), Pressed::Done(Some(1)));
        m.pressed(Action::Top);
        assert_eq!(m.pressed(Action::Up), Pressed::Done(None));
        assert_eq!(m.pressed(Action::Cancel), Pressed::Done(None));
        // Not its own, and not passed on to act on a row under it.
        assert_eq!(m.pressed(Action::Key('d')), Pressed::Stayed);
        assert!(Menu::new(Vec::new(), 0).is_none());
    }

    #[test]
    fn space_ticks_a_line_of_checks_and_leaves_it_open() {
        let mut m = menu(&["[ ] --now", "[ ] --force"], 0);
        assert_eq!(m.pressed(Action::Key(' ')), Pressed::Stayed, "a plain menu");
        m.checks = true;
        m.pressed(Action::Down);
        assert_eq!(m.pressed(Action::Key(' ')), Pressed::Toggled(1));
        m.relabel(vec!["[ ] --now".into(), "[x] --force".into()]);
        assert_eq!(m.at(), 1, "the cursor stays");
        assert_eq!(m.pressed(Action::Close), Pressed::Done(None));
        assert_eq!(m.pressed(Action::Open), Pressed::Onward);
    }

    #[test]
    fn it_opens_under_its_door_or_over_it_and_stays_in_the_window() {
        let m = menu(&["Acme", "Globex", "Initech"], 0);
        let header = Door {
            x: 10,
            under: 2,
            over: 0,
            lap: None,
            end: None,
        };
        // "Initech" is 7 cells, with 3 on each side and the two edges.
        let at = m.place(header, 80, 23).unwrap();
        assert_eq!((at.x, at.y, at.w, at.h), (6, 2, 15, 5));
        // Near the right edge it moves left, near the left it starts there.
        assert_eq!(m.place(Door { x: 78, ..header }, 80, 23).unwrap().x, 65);
        assert_eq!(m.place(Door { x: 3, ..header }, 80, 23).unwrap().x, 0);
        // A box at the bottom has its room above it.
        let tool = Door {
            x: 10,
            under: 22,
            over: 18,
            lap: None,
            end: None,
        };
        let at = m.place(tool, 80, 23).unwrap();
        assert_eq!((at.y, at.h), (13, 5));
        // Short of rows it shows fewer, and with none it is not drawn.
        assert_eq!(m.place(header, 80, 6).unwrap().h, 4);
        assert!(m.place(header, 80, 4).is_none());
        assert!(m.place(header, 8, 23).is_none());
    }

    #[test]
    fn a_menu_from_a_mark_goes_under_it_or_up_beside_it() {
        let m = menu(&["Acme", "Globex", "Initech"], 0);
        let door = |under| Door {
            x: 60,
            under,
            over: under - 1,
            lap: None,
            end: Some(20),
        };
        let at = m.place(door(2), 80, 23).unwrap();
        assert_eq!((at.x, at.y, at.w, at.h), (45, 2, 15, 5));
        // By the box it ends on the row over it, still left of the mark.
        let at = m.place(door(19), 80, 23).unwrap();
        assert_eq!((at.x, at.y + at.h), (45, 20));
        // In a column narrower than it is, it starts at the window's edge.
        let narrow = Door { x: 9, ..door(2) };
        assert_eq!(m.place(narrow, 80, 23).unwrap().x, 0);
    }

    #[test]
    fn beside_a_mark_it_is_left_sideways_and_not_by_its_top() {
        let mut m = menu(&["Acme", "Globex"], 0);
        m.beside = true;
        assert_eq!(m.pressed(Action::Up), Pressed::Stayed);
        assert_eq!(m.pressed(Action::Down), Pressed::Stayed);
        for action in [Action::Close, Action::Open, Action::Cancel, Action::Back] {
            assert_eq!(m.pressed(action), Pressed::Done(None), "{action:?}");
        }
    }

    /// Between the corners of the box, by its door, and over its line.
    #[test]
    fn it_ends_inside_the_box_it_laps() {
        let m = menu(&["Acme", "Globex", "Initech"], 0);
        let lap = Lap {
            top: 17,
            left: 12,
            right: 60,
        };
        let door = |x, over| Door {
            x,
            under: 23,
            over,
            lap: Some(lap),
            end: None,
        };
        let at = |x, over| m.place(door(x, over), 80, 23).unwrap();
        let first = at(30, 18);
        assert_eq!((first.x, first.y + first.h), (26, 18));
        assert_eq!(first.laps, Some(17));
        // On the third line it is as near, over the two before it.
        assert_eq!(at(30, 20).y + at(30, 20).h, 20);
        // At either end of a line it is at that end of the box.
        assert_eq!((at(12, 18).x, at(59, 18).x), (12, 45));
        let narrow = Door {
            lap: Some(Lap { right: 20, ..lap }),
            end: None,
            ..door(12, 18)
        };
        assert_eq!(m.place(narrow, 80, 23).unwrap().laps, None);
    }

    #[test]
    fn it_covers_what_it_is_drawn_over() {
        let at = Spot {
            x: 6,
            y: 2,
            w: 15,
            h: 5,
            laps: None,
        };
        assert!(at.covers(5, 2, 2) && at.covers(20, 6, 1));
        assert!(!at.covers(4, 2, 2) && !at.covers(21, 2, 9) && !at.covers(6, 7, 1));
    }

    #[test]
    fn more_than_it_has_rows_for_scroll_to_the_cursor() {
        let look = Look {
            at: None,
            lit: 211,
            dim: 240,
            surface: String::new(),
            faint: String::new(),
            corners: None,
        };
        let m = menu(&["one", "two", "three", "four"], 2);
        let at = Spot {
            x: 0,
            y: 0,
            w: 13,
            h: 4,
            laps: None,
        };
        let mut out = Vec::new();
        m.draw(&mut out, at, &look).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("one") && !out.contains("four"));
        assert!(out.contains("two") && out.contains("three"));
        // The brackets hug the one the cursor is on.
        let text = clean(&out);
        assert_eq!(text.matches('[').count(), 1 + text.matches("\x1b[").count());
    }
}
