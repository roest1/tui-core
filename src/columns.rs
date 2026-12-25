//! How the width is divided between the two columns, and when one of them has
//! all of it.
//!
//! One place, because three things decide it together: what the screen asked
//! for (`Split`), what the user picked with `<` and `>` (`Room`), and whether
//! the window has room for two. The drawing is told the answer and nothing
//! else.

use crate::screen::{Row, Split};
use crate::width::width;

/// The narrowest window a list and a pane are drawn side by side in. Under it
/// one of them has the window and `l` and `h` go between them, as a mail app
/// does on a phone.
const LIST_AND_PANE: u16 = 80;
/// The least a sidebar leaves the list. A pull request's title under this is a
/// few letters and an ellipsis, and the title is what the list is for.
const BESIDE_FILTERS: u16 = 60;
/// Minimum main-list width in a three-column (`SidebarListPane`) layout before
/// the sidebar automatically yields room.
const THREE_MIN_LIST: u16 = 40;
/// Minimum right-pane width in a three-column layout.
const THREE_MIN_PANE: u16 = 32;

/// What a card takes of its column's width: a border on each side.
///
/// Passed to `Columns::of` and `crowded` as `card` on a framed screen, and 0
/// on a flat one. Every least width here is of what is READ, so a card needs
/// that and its borders: three of them side by side need six cells more than
/// three flat columns do, and a window that is short of that shows two.
pub(crate) const CARD: u16 = 2;

/// The cells between two cards.
///
/// One, and it costs a framed screen nothing: it is the cell a flat one draws
/// its divider in, which `Columns` leaves between two spans either way.
#[cfg(test)]
pub(crate) const GAP: u16 = 1;

/// The left column(s) of one tab: how many levels `<` has collapsed, and the
/// width its rows have needed. One per tab, so a tab comes back as it was left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Room {
    /// 0 = all columns visible, 1 = left column hidden, 2 = left + middle
    /// hidden (full-width pane on `Split::SidebarListPane`).
    pub collapse: u8,
    /// The window's width, and the column's in it.
    fit: (u16, u16),
}

impl Room {
    /// The width for `rows`, in a window `cols` wide.
    ///
    /// It grows and does not shrink, until the window changes or the column is
    /// put away. A group opened and closed, or a list refreshed, would
    /// otherwise move the divider each time, and everything beside it.
    pub fn fit(&mut self, rows: &[Row], cols: u16) -> u16 {
        let now = fitted(rows, cols);
        let width = if self.fit.0 == cols {
            now.max(self.fit.1)
        } else {
            now
        };
        self.fit = (cols, width);
        width
    }

    pub fn hidden(&self) -> bool {
        self.collapse > 0
    }

    pub fn hide(&mut self) {
        self.collapse = 1;
        self.fit = (0, 0);
    }

    pub fn narrow(&mut self, max: u8) {
        if self.collapse < max {
            self.collapse += 1;
            self.fit = (0, 0);
        }
    }

    pub fn widen(&mut self) {
        self.collapse = self.collapse.saturating_sub(1);
    }

    pub fn show_all(&mut self) {
        self.collapse = 0;
    }
}

/// What is on the screen between the header and the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Columns {
    /// Three columns (`SidebarListPane`): sidebar ends at `0`, list ends at `1`,
    /// pane occupies everything after `1`.
    Three(u16, u16),
    /// Two columns, with the divider in this column. On `SidebarListPane` this
    /// represents `List | Pane` (with the sidebar hidden).
    Both(u16),
    /// The left region, or the only one, across the whole window.
    Left,
    /// The middle (`List`) region across the whole window on `SidebarListPane`.
    Middle,
    /// The right region across the whole window.
    Right,
}

fn list_pane_divider(cols: u16, card: u16) -> u16 {
    let pane_w = ((cols as u32 * 38 / 100) as u16).clamp(THREE_MIN_PANE + card, 52 + card);
    cols.saturating_sub(pane_w + 1).max(32 + card)
}

impl Columns {
    /// `left` is the width of the left column when drawn. `collapse` is the
    /// number of left columns collapsed via `<`. `on_left` and `on_right` say
    /// which edge region has the keys, and neither is true on the tab strip or
    /// middle column. `card` is what a border takes of each column: `CARD` on
    /// a framed screen, where `left` is still the width the rows need.
    pub fn of(
        split: &Split,
        cols: u16,
        left: u16,
        collapse: u8,
        on_left: bool,
        on_right: bool,
        card: u16,
    ) -> Self {
        // Two columns side by side, each with its borders.
        let two = LIST_AND_PANE + 2 * card;
        if matches!(split, Split::Full) {
            return Columns::Left;
        }
        if matches!(split, Split::SidebarListPane) {
            if collapse >= 2 {
                return Columns::Right;
            }
            if collapse == 1 {
                if cols >= two {
                    return Columns::Both(list_pane_divider(cols, card));
                }
                return if on_right {
                    Columns::Right
                } else {
                    Columns::Middle
                };
            }
            let side_w = left.min(34) + card;
            let rem = cols.saturating_sub(side_w + 1);
            let pane_w = ((rem as u32 * 38 / 100) as u16).clamp(THREE_MIN_PANE + card, 48 + card);
            if rem >= THREE_MIN_LIST + card + 1 + pane_w {
                return Columns::Three(side_w, cols.saturating_sub(pane_w + 1));
            }
            if cols >= two {
                return if on_left {
                    Columns::Left
                } else {
                    Columns::Both(list_pane_divider(cols, card))
                };
            }
            return if on_left {
                Columns::Left
            } else if on_right {
                Columns::Right
            } else {
                Columns::Middle
            };
        }
        if collapse > 0 {
            return Columns::Right;
        }
        if !crowded(split, cols, left, card) {
            return Columns::Both(left + card);
        }
        // The region with the keys is the one on the screen. From the tab strip
        // it is the LIST, whichever side that is on.
        let left = match split {
            Split::Sidebar => on_left,
            _ => !on_right,
        };
        if left {
            Columns::Left
        } else {
            Columns::Right
        }
    }

    pub fn left(self) -> bool {
        matches!(
            self,
            Columns::Three(_, _) | Columns::Both(_) | Columns::Left
        )
    }

    pub fn right(self) -> bool {
        matches!(
            self,
            Columns::Three(_, _) | Columns::Both(_) | Columns::Right
        )
    }

    pub fn sidebar_span(self, split: &Split, cols: u16) -> Option<(u16, u16)> {
        match (split, self) {
            (Split::Sidebar, Columns::Both(at))
            | (Split::SidebarListPane, Columns::Three(at, _)) => Some((0, at)),
            (Split::Sidebar | Split::SidebarListPane, Columns::Left) => Some((0, cols)),
            _ => None,
        }
    }

    pub fn list_span(self, split: &Split, cols: u16) -> Option<(u16, u16)> {
        match (split, self) {
            (Split::Full, _) => Some((0, cols)),
            (Split::ListPane, Columns::Both(at)) => Some((0, at)),
            (Split::ListPane, Columns::Left) => Some((0, cols)),
            (Split::Sidebar, Columns::Both(at)) => Some((at + 1, cols)),
            (Split::Sidebar, Columns::Right) => Some((0, cols)),
            (Split::SidebarListPane, Columns::Three(d1, d2)) => Some((d1 + 1, d2)),
            (Split::SidebarListPane, Columns::Both(d2)) => Some((0, d2)),
            (Split::SidebarListPane, Columns::Middle) => Some((0, cols)),
            _ => None,
        }
    }

    pub fn pane_span(self, split: &Split, cols: u16) -> Option<(u16, u16)> {
        match (split, self) {
            (Split::ListPane, Columns::Both(at)) => Some((at + 1, cols)),
            (Split::ListPane, Columns::Right) => Some((1, cols)),
            (Split::SidebarListPane, Columns::Three(_, d2)) => Some((d2 + 1, cols)),
            (Split::SidebarListPane, Columns::Both(d2)) => Some((d2 + 1, cols)),
            (Split::SidebarListPane, Columns::Right) => Some((1, cols)),
            _ => None,
        }
    }

    pub fn dividers(self) -> Vec<u16> {
        match self {
            Columns::Three(a, b) => vec![a, b],
            Columns::Both(a) => vec![a],
            Columns::Left | Columns::Middle | Columns::Right => Vec::new(),
        }
    }
}

/// Whether the window has no room for two columns, one of them `left` wide,
/// when a border takes `card` of each.
pub(crate) fn crowded(split: &Split, cols: u16, left: u16, card: u16) -> bool {
    match split {
        Split::Full => false,
        Split::ListPane => cols < LIST_AND_PANE + 2 * card,
        Split::Sidebar => cols < left + card + 1 + BESIDE_FILTERS + card,
        Split::SidebarListPane => cols < LIST_AND_PANE + 2 * card,
    }
}

/// The most the left column has, beside another: two fifths of the window, and
/// never more than 52, which holds a long family name, its badge and the
/// brackets at full spread. Half of a split terminal was too much for it.
fn most(cols: u16) -> u16 {
    (cols * 2 / 5).clamp(36, 52)
}

/// The width `rows` need to be read whole, up to the most a left column has.
fn fitted(rows: &[Row], cols: u16) -> u16 {
    let widest = rows.iter().map(row_width).max().unwrap_or(0);
    widest.clamp(24, most(cols))
}

/// The cells a plain row's label has in the list of a `Split::ListPane` screen,
/// in a window `cols` wide: for a screen that wraps its rows to the column
/// instead of having them cut.
pub fn list_label_cells(cols: u16) -> u16 {
    crate::app::full_label_cells(if cols < LIST_AND_PANE {
        cols
    } else {
        most(cols)
    })
}

/// The region a row needs to be drawn whole: `app::draw_rows`, added up.
fn row_width(row: &Row) -> u16 {
    let marker = if row.group { 2 } else { 0 };
    let detail = row
        .detail
        .as_ref()
        .map_or(0, |d| crate::app::SPREAD_ROOM + cells(d));
    let picture = if row.picture.is_some() && crate::image::supported() {
        crate::image::ROW_CELLS + 1
    } else {
        0
    };
    // Two borders of its own, and those of the box it is in.
    let card = row.card.iter().flat_map(|c| &c.lines);
    let card = card.map(|(l, r)| cells(l) + cells(r) + 10).max();
    let name = crate::app::indent(row)
        + marker
        + picture
        + cells(&row.label)
        + detail
        + badges_width(row, 0).max(1)
        + 1;
    name.max(card.unwrap_or(0))
}

/// The cells a row's badges take, with a space before each and one before the
/// divider, once the first `dropped` of its spare columns are gone.
pub(crate) fn badges_width(row: &Row, dropped: usize) -> u16 {
    let taken: u16 = row
        .badges
        .iter()
        .enumerate()
        .filter(|(i, _)| !is_dropped(row, *i, dropped))
        .map(|(_, (text, _))| cells(text) + 1)
        .sum();
    if taken == 0 {
        0
    } else {
        taken + 1
    }
}

/// Whether badge `i` is in one of the first `dropped` spare columns.
pub(crate) fn is_dropped(row: &Row, i: usize, dropped: usize) -> bool {
    row.spare.iter().take(dropped).any(|c| c.contains(&i))
}

/// The most of a label that is worth a column of the table. A longer one is cut
/// before the columns go.
const NAME: u16 = 40;

/// How many of their spare columns the rows of a table give up, so that their
/// names can be read in `cols` cells.
///
/// One answer for the WHOLE table, rows scrolled off it included: a column that
/// is there on one row and not the next is not a column, and one that came and
/// went with the scrolling would move all the others.
pub(crate) fn dropped(rows: &[Row], cols: u16) -> usize {
    rows.iter()
        .filter(|r| !r.spare.is_empty())
        .map(|row| {
            let name = cells(row.label.trim_end()).min(NAME);
            (0..row.spare.len())
                .find(|&n| crate::app::indent(row) + name + badges_width(row, n).max(1) < cols)
                .unwrap_or(row.spare.len())
        })
        .max()
        .unwrap_or(0)
}

fn cells(text: &str) -> u16 {
    width(&crate::width::clean(text)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(cols: u16, hidden: bool, on_right: bool) -> Columns {
        Columns::of(
            &Split::ListPane,
            cols,
            36,
            u8::from(hidden),
            !on_right,
            on_right,
            0,
        )
    }

    /// Eighty columns is what every screen was laid out for. One fewer and the
    /// region with the keys has the window.
    #[test]
    fn a_window_too_narrow_for_two_shows_the_one_with_the_keys() {
        assert_eq!(pane(80, false, false), Columns::Both(36));
        assert_eq!(pane(79, false, false), Columns::Left);
        assert_eq!(pane(79, false, true), Columns::Right);
        assert_eq!(pane(140, true, true), Columns::Right);
        let side = |on_left| Columns::of(&Split::Sidebar, 80, 30, 0, on_left, !on_left, 0);
        assert_eq!(side(true), Columns::Left);
        assert_eq!(side(false), Columns::Right);
        // On the strip, the list: it is what the tab is about.
        for (split, list) in [
            (Split::ListPane, Columns::Left),
            (Split::Sidebar, Columns::Right),
        ] {
            assert_eq!(Columns::of(&split, 60, 30, 0, false, false, 0), list);
        }
    }

    #[test]
    fn three_pane_collapses_in_two_stages() {
        let s = Split::SidebarListPane;
        assert!(matches!(
            Columns::of(&s, 140, 30, 0, false, false, 0),
            Columns::Three(30, _)
        ));
        assert!(matches!(
            Columns::of(&s, 140, 30, 1, false, false, 0),
            Columns::Both(_)
        ));
        assert_eq!(Columns::of(&s, 140, 30, 2, false, true, 0), Columns::Right);
    }

    /// A least width is of what is read, so a card has it inside its borders,
    /// and the window has to be that much wider before cards stand side by side.
    #[test]
    fn cards_need_room_for_their_borders() {
        let s = Split::SidebarListPane;
        let of = |cols, card| Columns::of(&s, cols, 24, 0, false, false, card);
        // Three flat columns from 98 cells, three cards from six more.
        assert!(matches!(of(98, 0), Columns::Three(24, _)));
        assert!(matches!(of(97, 0), Columns::Both(_)));
        assert!(matches!(of(104, CARD), Columns::Three(26, _)));
        assert!(matches!(of(103, CARD), Columns::Both(_)));
        // Two from 80, two cards from four more, and under that one.
        assert!(matches!(of(84, CARD), Columns::Both(_)));
        assert_eq!(of(83, CARD), Columns::Middle);
        assert_eq!(of(79, 0), Columns::Middle);
        // In a window of any width, a card has inside it what a flat column
        // has at its least.
        for cols in 84..=300 {
            let columns = of(cols, CARD);
            let inside = |span: Option<(u16, u16)>| span.map_or(0, |(x0, x1)| x1 - x0 - CARD);
            let (list, pane) = (
                inside(columns.list_span(&s, cols)),
                inside(columns.pane_span(&s, cols)),
            );
            match columns {
                Columns::Three(..) => {
                    assert_eq!(inside(columns.sidebar_span(&s, cols)), 24);
                    assert!(list >= THREE_MIN_LIST && pane >= THREE_MIN_PANE, "{cols}");
                }
                _ => assert!(list >= 32 && pane >= THREE_MIN_PANE, "{cols}"),
            }
        }
        // The two-column screens, the same.
        assert!(!crowded(&Split::ListPane, LIST_AND_PANE, 36, 0));
        assert!(crowded(&Split::ListPane, LIST_AND_PANE + 3, 36, CARD));
        assert!(!crowded(&Split::ListPane, LIST_AND_PANE + 4, 36, CARD));
        assert!(!crowded(&Split::Sidebar, 30 + 1 + BESIDE_FILTERS, 30, 0));
        assert!(crowded(
            &Split::Sidebar,
            30 + 1 + BESIDE_FILTERS + 3,
            30,
            CARD
        ));
        let both = Columns::of(&Split::Sidebar, 95, 30, 0, true, false, CARD);
        // The left card is as wide as its rows and its borders.
        assert_eq!(both, Columns::Both(32));
        assert_eq!(both.list_span(&Split::Sidebar, 95), Some((33, 95)));
    }

    /// As wide as its rows, and never more than two fifths of the window.
    #[test]
    fn a_left_column_is_as_wide_as_its_rows() {
        let mut head = Row::leaf("created by").detail("any");
        head.group = true;
        // Room for the brackets, the marker, both texts and the edge.
        assert_eq!(fitted(&[head.clone()], 200), 3 + 2 + 10 + 5 + 3 + 1 + 1);
        let long = [head, Row::leaf("x".repeat(90))];
        for (cols, most) in [(80, 36), (100, 40), (120, 48), (140, 52), (240, 52)] {
            assert_eq!(fitted(&long, cols), most);
            // A label wrapped to what a screen is told fits exactly.
            let label = "x".repeat(list_label_cells(cols).into());
            assert_eq!(row_width(&Row::leaf(label)), most);
        }
        assert_eq!(fitted(&[], 200), 24);
        assert_eq!(list_label_cells(60), crate::app::full_label_cells(60));
    }

    /// The divider does not follow every group that closes.
    #[test]
    fn a_column_grows_and_does_not_shrink_by_itself() {
        let (short, long) = ([Row::leaf("ab")], [Row::leaf("x".repeat(30))]);
        let mut room = Room::default();
        assert_eq!(room.fit(&short, 140), 24);
        assert_eq!(room.fit(&long, 140), 35);
        assert_eq!(room.fit(&short, 140), 35);
        assert_eq!(room.fit(&short, 100), 24, "another window");
        room.fit(&long, 100);
        room.hide();
        assert_eq!(room.fit(&short, 100), 24, "put away and back");
    }

    /// The whole table gives up the same columns, in the order asked, and only
    /// as many as the longest name needs.
    #[test]
    fn a_table_gives_up_columns_before_names() {
        let row = |name: &str| {
            Row::leaf(name)
                .badged("author-author", 1)
                .badged("age", 1)
                .badged("checks", 1)
                .spare(&[&[0], &[1, 2]])
        };
        let rows = [row("short"), row("a-name-of-twenty-cel")];
        // 3 to the label, 20 of it, 14 + 4 + 7 of badges and 1, and the edge.
        assert_eq!(dropped(&rows, 50), 0);
        assert_eq!(dropped(&rows, 49), 1);
        assert_eq!(dropped(&rows, 36), 1);
        assert_eq!(dropped(&rows, 35), 2);
        assert_eq!(dropped(&rows[..1], 35), 0);
        // With nothing left to give, the name is cut like any other.
        assert_eq!(dropped(&rows, 16), 2);
        // A name past the most that is worth it does not cost a wide window
        // its columns.
        assert_eq!(dropped(&[row(&"n".repeat(90))], 100), 0);
        // And a row that names no spare column keeps them all.
        assert_eq!(dropped(&[Row::leaf("x".repeat(50)).badged("b", 1)], 20), 0);
    }
}
