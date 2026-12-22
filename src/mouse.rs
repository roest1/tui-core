//! What is under the pointer?
//!
//! Answered from where the regions were drawn and nothing else. What a click
//! there DOES is `app::point`'s, beside the keys that do the same things.
//!
//! ─── What is asked of the terminal ───────────────────────────────────────
//!
//! Buttons and the wheel (`?1000`), and not movement. crossterm's own
//! `EnableMouseCapture` asks for that too (`?1002`, `?1003`), and every cell
//! the pointer crossed then woke the loop and drew a frame. Without it, a
//! mouse nobody clicks costs nothing.
//!
//! `?1006` is how they are reported: in digits. The older form puts each
//! coordinate in one byte and has no way to say a column past 223.
//!
//! What it does cost, whoever has it on: the terminal hands over the buttons
//! it used to keep, so selecting text and pasting with the middle button need
//! shift held.

use std::ops::Range;
use std::time::Duration;

/// Ask for clicks and the wheel.
pub(crate) const ON: &str = "\x1b[?1000h\x1b[?1006h";
/// Give them back.
pub(crate) const OFF: &str = "\x1b[?1006l\x1b[?1000l";

/// Rows for one notch of the wheel. WezTerm sends three arrow keys for one when
/// nobody has asked for the mouse, so the wheel moves as far as it did.
pub(crate) const NOTCH: usize = 3;

/// The longest two clicks may be apart and be one double click. GTK's default.
pub(crate) const DOUBLE: Duration = Duration::from_millis(400);

/// What was drawn in a cell. Lines are counted from the top of their region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// A tab's name, by its place in `Tabs::names`.
    Tab(usize),
    Sidebar(usize),
    List(usize),
    Pane,
    /// The title, a rule, the divider, the footer.
    Nothing,
}

/// Where this frame put each region. `None` is one that is not on the screen.
/// Ranges are of columns, the end not included.
pub(crate) struct Regions {
    /// Each tab that was drawn, and which one it is.
    pub tabs: Vec<(Range<u16>, usize)>,
    pub sidebar: Option<Range<u16>>,
    pub list: Option<Range<u16>>,
    pub pane: Option<Range<u16>>,
    /// The rows of the two lists.
    pub lines: Range<u16>,
    /// The first row of the footer. The pane reaches it and the lists stop one
    /// short.
    pub footer: u16,
}

impl Regions {
    /// What is at a cell, both counted from 0.
    pub fn at(&self, col: u16, row: u16) -> Spot {
        let within =
            |region: &Option<Range<u16>>| region.as_ref().is_some_and(|r| r.contains(&col));
        if row == 0 {
            let tab = self.tabs.iter().find(|(cells, _)| cells.contains(&col));
            return tab.map_or(Spot::Nothing, |&(_, tab)| Spot::Tab(tab));
        }
        if row >= self.lines.start && row < self.footer && within(&self.pane) {
            return Spot::Pane;
        }
        if !self.lines.contains(&row) {
            return Spot::Nothing;
        }
        let line = usize::from(row - self.lines.start);
        if within(&self.sidebar) {
            Spot::Sidebar(line)
        } else if within(&self.list) {
            Spot::List(line)
        } else {
            Spot::Nothing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regions() -> Regions {
        Regions {
            tabs: vec![(1..8, 0), (10..14, 2)],
            sidebar: None,
            list: Some(0..30),
            pane: Some(31..100),
            lines: 2..20,
            footer: 21,
        }
    }

    #[test]
    fn a_cell_is_what_was_drawn_there() {
        let on = regions();
        assert_eq!(on.at(7, 0), Spot::Tab(0));
        assert_eq!(on.at(8, 0), Spot::Nothing, "between two tabs");
        assert_eq!(on.at(10, 0), Spot::Tab(2));
        assert_eq!(on.at(5, 1), Spot::Nothing, "the rule under the strip");
        assert_eq!(on.at(0, 2), Spot::List(0));
        assert_eq!(on.at(29, 19), Spot::List(17));
        assert_eq!(on.at(5, 20), Spot::Nothing, "the blank line under the list");
        assert_eq!(on.at(30, 5), Spot::Nothing, "the divider");
        assert_eq!(on.at(31, 20), Spot::Pane, "the pane has that line");
        assert_eq!(on.at(31, 21), Spot::Nothing, "the footer");
    }

    #[test]
    fn a_region_that_is_not_drawn_is_not_there() {
        let on = Regions {
            sidebar: Some(0..30),
            list: Some(31..100),
            pane: None,
            ..regions()
        };
        assert_eq!(on.at(3, 4), Spot::Sidebar(2));
        assert_eq!(on.at(40, 4), Spot::List(2));
    }
}
