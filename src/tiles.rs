//! Where is each row of a list whose groups are boxes with cards in them, and
//! which one is beside another?
//!
//! `Screen::boxes` asks for it. The rows are the ones a list has, in the same
//! order: the filter, the cursor and every key stay about ROWS, and only their
//! places are worked out here. So a screen can go from a list to boxes without
//! its keys changing.
//!
//! A group is a box, its label on the first line. The rows under it are inside:
//! those with a `Card` side by side, as many across as there is room for, and
//! any other on a line of its own.

use crate::app::truncate;
use crate::columns::badges_width;
use crate::edge::{background, on, CardEdge};
use crate::screen::{Card, Row};
use crate::width::{clean, width};

/// The narrowest a card is drawn while another is beside it: a name of twenty
/// cells with the brackets round it. Under this there is one fewer across.
const LEAST: u16 = 28;
/// The cells between two cards on a line.
const GAP: u16 = 1;
/// From a card's edge to its text: the border, the opening bracket, a space.
const MARGIN: u16 = 3;
/// From the last cell of a card's text to the end of the card: a space, or
/// the closing bracket, and the border.
const AFTER: u16 = 2;

/// The brackets and the edge of what has the keys, as everywhere else.
const KEYS: u8 = 211;
/// The edge of what the cursor is on while another column has the keys.
const HELD: u8 = 250;
const EDGE: u8 = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The first line of a box.
    Head,
    Card,
    Line,
}

/// The place of one row. `y` is a line of all there is, scrolled off or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    kind: Kind,
    x: u16,
    y: usize,
    w: u16,
    h: usize,
    /// The box it is in, by its place in `Tiles::boxes`.
    inside: Option<usize>,
}

impl Slot {
    fn end(&self) -> usize {
        self.y + self.h
    }
}

/// The first line of a box and the one after its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    y: usize,
    end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Left,
    Right,
    Up,
    Down,
}

/// What the brackets are doing, for `Tiles::line`.
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    /// The position the cursor is on.
    pub sel: usize,
    /// The position the brackets are on, and how far out. `None` while another
    /// column has the keys.
    pub brackets: Option<(usize, u16)>,
}

pub(crate) struct Tiles {
    /// One for each position of the visible list.
    slots: Vec<Slot>,
    boxes: Vec<Span>,
    /// Whether the cursor can be on each position.
    stops: Vec<bool>,
    width: u16,
    height: usize,
}

impl Tiles {
    pub fn of(rows: &[Row], vis: &[usize], width: u16) -> Self {
        let mut tiles = Self {
            slots: Vec::with_capacity(vis.len()),
            boxes: Vec::new(),
            stops: vis.iter().map(|&r| rows[r].selectable).collect(),
            width,
            height: 0,
        };
        let row = |at: usize| &rows[vis[at]];
        let mut at = 0;
        while at < vis.len() {
            let head = row(at);
            if !head.group {
                let run = (at..vis.len()).take_while(|&i| !row(i).group).count();
                tiles.fill(at..at + run, &row, (0, width), None);
                at += run;
                continue;
            }
            let y = tiles.height;
            let inside = tiles.boxes.len();
            tiles.slots.push(Slot {
                kind: Kind::Head,
                x: 1,
                y: y + 1,
                w: width.saturating_sub(2),
                h: 1,
                inside: Some(inside),
            });
            tiles.height = y + 2;
            tiles.boxes.push(Span { y, end: y });
            let run = (at + 1..vis.len())
                .take_while(|&i| row(i).depth > head.depth)
                .count();
            let room = (2, width.saturating_sub(4));
            tiles.fill(at + 1..at + 1 + run, &row, room, Some(inside));
            tiles.height += 1;
            tiles.boxes[inside].end = tiles.height;
            at += 1 + run;
        }
        tiles
    }

    /// Places the rows at `run`, from the line all before them end on, in the
    /// `room` of a first cell and a width.
    fn fill<'a>(
        &mut self,
        run: std::ops::Range<usize>,
        row: &impl Fn(usize) -> &'a Row,
        (x, w): (u16, u16),
        inside: Option<usize>,
    ) {
        let across = usize::from(((w + GAP) / (LEAST + GAP)).max(1));
        let taken = GAP * (across as u16 - 1);
        let each = w.saturating_sub(taken) / across as u16;
        let mut at = run.start;
        while at < run.end {
            let line = (at..run.end.min(at + across))
                .take_while(|&i| row(i).card.is_some())
                .count();
            if line == 0 {
                self.slots.push(Slot {
                    kind: Kind::Line,
                    x,
                    y: self.height,
                    w,
                    h: 1,
                    inside,
                });
                self.height += 1;
                at += 1;
                continue;
            }
            let said = |i: usize| row(i).card.as_ref().map_or(0, |c| c.lines.len());
            let most = (at..at + line).map(said).max().unwrap_or(0);
            for i in 0..line {
                // Level with its neighbors, but for one that is a name alone:
                // stretched, that reads as a card with something missing.
                let lines = if said(at + i) == 0 { 0 } else { most };
                self.slots.push(Slot {
                    kind: Kind::Card,
                    x: x + i as u16 * (each + GAP),
                    y: self.height,
                    w: each,
                    h: lines + 3,
                    inside,
                });
            }
            self.height += most + 3;
            at += line;
        }
    }

    /// The position beside `at`, or `None` where nothing is: the edge there is
    /// the door to the next column.
    pub fn step(&self, at: usize, way: Way) -> Option<usize> {
        let from = *self.slots.get(at)?;
        let level = |s: &Slot| s.y < from.end() && from.y < s.end();
        let to = self.stops_with(|s| match way {
            Way::Left => level(s) && s.x + s.w <= from.x,
            Way::Right => level(s) && s.x >= from.x + from.w,
            Way::Up => s.y < from.y,
            Way::Down => s.y > from.y,
        });
        match way {
            Way::Left => to.max_by_key(|&(_, s)| s.x),
            Way::Right => to.min_by_key(|&(_, s)| s.x),
            Way::Up => to.min_by_key(|&(_, s)| (from.y - s.y, s.x.abs_diff(from.x))),
            Way::Down => to.min_by_key(|&(_, s)| (s.y - from.y, s.x.abs_diff(from.x))),
        }
        .map(|(i, _)| i)
    }

    /// The position `lines` further down, or up, or as near to it as there is.
    /// Always another one, where there is another that way.
    pub fn page(&self, at: usize, lines: usize, way: Way) -> usize {
        let mut now = at;
        let Some(from) = self.slots.get(at).map(|s| s.y) else {
            return at;
        };
        while let Some(next) = self.step(now, way) {
            if now != at && self.slots[next].y.abs_diff(from) > lines {
                break;
            }
            now = next;
        }
        now
    }

    /// The scroll offset, in lines, that shows the whole of what `at` is, in a
    /// window `height` lines tall.
    ///
    /// With it comes what no cursor can go to and so could not be brought into
    /// view: the edge of a box from its first line or its last, and a note
    /// under a row.
    pub fn scroll(&self, top: usize, at: usize, height: usize) -> usize {
        let end = self.height.saturating_sub(height);
        let Some(slot) = self.slots.get(at) else {
            return top.min(end);
        };
        let (mut from, mut to) = (slot.y, slot.end());
        for (next, _) in self.slots[at + 1..]
            .iter()
            .zip(&self.stops[at + 1..])
            .take_while(|(next, &stop)| !stop && next.inside == slot.inside)
        {
            to = next.end();
        }
        if let Some(around) = slot.inside.map(|b| self.boxes[b]) {
            // The line under the edge is the head, and the next is the first
            // that is inside.
            if from <= around.y + 2 {
                from = around.y;
            }
            if to + 1 == around.end {
                to = around.end;
            }
        }
        if self.stops_with(|s| s.y < slot.y).next().is_none() {
            from = 0;
        }
        if self.stops_with(|s| s.y > slot.y).next().is_none() {
            to = self.height;
        }
        // Of the two, what is under it: the head is a line the cursor can go
        // to, and it brings its edge.
        if to - from > height {
            from = slot.y;
            to = to.min(from + height);
        }
        if from < top {
            from
        } else if to > top + height {
            to - height
        } else {
            top
        }
        .min(end)
    }

    /// Where a menu about `at` opens beside: the first cell and the line of its
    /// label.
    pub fn label_of(&self, at: usize) -> Option<(u16, usize)> {
        let slot = self.slots.get(at)?;
        let down = usize::from(slot.kind == Kind::Card);
        Some((slot.x + 2, slot.y + down))
    }

    fn stops_with<'a>(
        &'a self,
        wanted: impl Fn(&Slot) -> bool + 'a,
    ) -> impl Iterator<Item = (usize, &'a Slot)> {
        self.slots
            .iter()
            .enumerate()
            .filter(move |(i, s)| self.stops[*i] && wanted(s))
    }

    /// Line `y` of all there is, as what to print and the cell to print it at.
    /// What is not said is blank.
    ///
    /// `fills` is what a box is filled with and what a card in it is, or `None`
    /// for outlines. A card in no box is filled as one: how light a card is
    /// says that it is a card.
    pub fn line(
        &self,
        rows: &[Row],
        vis: &[usize],
        y: usize,
        mark: Mark,
        fills: Option<[[u8; 3]; 2]>,
    ) -> Vec<(u16, String)> {
        let mut out = Vec::new();
        let [in_box, in_card] = match fills {
            Some(fills) => fills.map(background),
            None => Default::default(),
        };
        let [box_fill, card_fill] = [0, 1].map(|i| fills.map(|fills| fills[i]));
        for (b, span) in self.boxes.iter().enumerate() {
            if (span.y..span.end).contains(&y) {
                let head = |s: &Slot| s.kind == Kind::Head && s.inside == Some(b);
                let held = self.slots.get(mark.sel).is_some_and(head);
                let edge = edge(held, mark, None);
                let span = (span.y, span.end);
                border(&mut out, (0, self.width), span, y, edge, box_fill);
            }
        }
        for (at, slot) in self.slots.iter().enumerate() {
            if !(slot.y..slot.end()).contains(&y) {
                continue;
            }
            let row = &rows[vis[at]];
            let behind = match slot.inside {
                Some(_) => in_box.as_str(),
                None => "",
            };
            let from = out.len();
            match slot.kind {
                Kind::Head | Kind::Line => named(&mut out, row, slot, at, mark),
                Kind::Card => {
                    let plain = Card::default();
                    let card = row.card.as_ref().unwrap_or(&plain);
                    let edge = edge(at == mark.sel, mark, card.edge);
                    let span = (slot.y, slot.end());
                    border(&mut out, (slot.x, slot.w), span, y, edge, card_fill);
                    let texts = out.len();
                    match (y - slot.y).checked_sub(2) {
                        None if y == slot.y + 1 => named(&mut out, row, slot, at, mark),
                        None => {}
                        Some(i) => {
                            if let Some((left, right)) = card.lines.get(i) {
                                sides(&mut out, slot, left, right);
                            }
                        }
                    }
                    lay(&mut out[texts..], &in_card);
                }
            }
            // The edge of a card too: what is outside its line is the box.
            lay(&mut out[from..], behind);
        }
        out
    }

    pub fn width(&self) -> u16 {
        self.width
    }
}

/// The colour of an edge, whose own is `tone`.
fn edge(held: bool, mark: Mark, tone: Option<u8>) -> u8 {
    match (held, mark.brackets) {
        (true, Some(_)) => KEYS,
        (true, None) => HELD,
        _ => tone.unwrap_or(EDGE),
    }
}

fn ink(colour: u8, text: impl std::fmt::Display) -> String {
    format!("\x1b[38;5;{colour}m{text}\x1b[0m")
}

/// Each of `pieces` on `surface`.
fn lay(pieces: &mut [(u16, String)], surface: &str) {
    for (_, text) in pieces {
        *text = on(surface, std::mem::take(text));
    }
}

/// What a box `w` wide has on line `y`: a corner to corner line, or two sides
/// with `fill` between them if it has one.
fn border(
    out: &mut Vec<(u16, String)>,
    (x, w): (u16, u16),
    (first, end): (usize, usize),
    y: usize,
    colour: u8,
    fill: Option<[u8; 3]>,
) {
    let Some(across) = w.checked_sub(2) else {
        return;
    };
    let edge = CardEdge::new(across.into(), colour, fill);
    if y == first {
        out.push((x, edge.top));
    } else if y + 1 == end {
        out.push((x, edge.bottom));
    } else if fill.is_some() {
        out.push((x, edge.row));
    } else {
        let [left, right] = edge.sides;
        out.push((x, left));
        out.push((x + w - 1, right));
    }
}

/// A row's label where it goes in `slot`, with the brackets if they are on it,
/// and its badges at the other end.
fn named(out: &mut Vec<(u16, String)>, row: &Row, slot: &Slot, at: usize, mark: Mark) {
    if row.label.is_empty() {
        return;
    }
    let x = slot.x + MARGIN;
    let end = (slot.x + slot.w).saturating_sub(AFTER);
    let badges = badges_width(row, 0);
    let marker = match (slot.kind, row.expanded) {
        (Kind::Head, true) => "\u{25be} ",
        (Kind::Head, false) => "\u{25b8} ",
        _ => "",
    };
    let room = end.saturating_sub(x + badges);
    let label = truncate(&format!("{marker}{}", row.label), room);
    let cells = width(label.trim_end()) as u16;
    out.push((
        x,
        match (row.group, at == mark.sel) {
            (true, _) => format!("\x1b[1m{label}\x1b[0m"),
            (false, true) => format!("\x1b[1;38;5;255m{label}\x1b[0m"),
            (false, false) => ink(250, &label),
        },
    ));
    let mut bx = end + 1;
    for (text, colour) in row.badges.iter().rev() {
        let text = clean(text);
        bx = bx.saturating_sub(width(&text) as u16 + 1);
        if bx > x + cells {
            out.push((bx, ink(*colour, text)));
        }
    }
    if let Some((_, spread)) = mark.brackets.filter(|&(on, _)| on == at && row.selectable) {
        // Neither goes over an edge or a badge, however far out it is.
        let open = x.saturating_sub(spread + 1).max(slot.x + 1);
        let close = (x + cells + spread).min(end.saturating_sub(badges));
        out.push((open, ink(KEYS, '[')));
        out.push((close, ink(KEYS, ']')));
    }
}

/// A line of a card: `left`, cut to leave room for `right` at the other end.
fn sides(out: &mut Vec<(u16, String)>, slot: &Slot, left: &str, right: &str) {
    let x = slot.x + MARGIN;
    let end = (slot.x + slot.w).saturating_sub(AFTER);
    let room = end.saturating_sub(x);
    let right = truncate(right, room);
    let taken = match width(&right) {
        0 => 0,
        cells => cells as u16 + 1,
    };
    out.push((
        x,
        format!("{}\x1b[0m", truncate(left, room.saturating_sub(taken))),
    ));
    if taken > 0 {
        out.push((end + 1 - taken, format!("{right}\x1b[0m")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, lines: usize) -> Row {
        let lines = (0..lines).map(|i| (format!("line {i}"), String::new()));
        let mut row = Row::leaf(name).carded(Card {
            lines: lines.collect(),
            edge: None,
        });
        row.depth = 1;
        row
    }

    fn head(name: &str) -> Row {
        let mut row = Row::leaf(name);
        row.group = true;
        row.expanded = true;
        row
    }

    fn note(text: &str, selectable: bool) -> Row {
        let mut row = Row::leaf(text);
        row.depth = 1;
        row.selectable = selectable;
        row
    }

    /// A card's text is on the card and a box's on the box, and the sides of a
    /// card have the box behind them.
    #[test]
    fn a_card_is_on_its_box_and_its_text_on_the_card() {
        let (rows, vis) = (harbor(), (0..8).collect::<Vec<_>>());
        let tiles = Tiles::of(&rows, &vis, 60);
        let mark = Mark {
            sel: 1,
            brackets: None,
        };
        let line = |y| tiles.line(&rows, &vis, y, mark, Some([[1; 3], [2; 3]]));
        let (in_box, in_card) = (background([1; 3]), background([2; 3]));
        let find = |y, text: &str| {
            let pieces = line(y);
            let found = pieces.into_iter().find(|(_, piece)| piece.contains(text));
            found.expect(text).1
        };
        // The nearest surface before the text is the one it is on.
        let on_card = |piece: &str, text: &str| {
            let (before, _) = piece.split_once(text).unwrap();
            before.rfind(&in_card) > before.rfind(&in_box)
        };
        assert!(!on_card(&find(1, "north"), "north"));
        let ada = tiles.slots[1].y;
        assert!(on_card(&find(ada + 1, "ada"), "ada"));
        assert!(on_card(&find(ada + 2, "line 0"), "line 0"));
        // The box's own side is at 0 and has the screen behind it.
        let side = line(ada + 1).into_iter().find(|(x, _)| *x > 0).unwrap().1;
        assert!(side.starts_with(&in_box), "{side:?}");
    }

    /// Two boxes, 60 wide: two cards across.
    ///
    ///   0 north   1 ada     2 brook
    ///             3 cove    4 add (a name alone)
    ///             5 a line
    ///   6 south   7 dune
    fn harbor() -> Vec<Row> {
        vec![
            head("north"),
            card("ada", 1),
            card("brook", 3),
            card("cove", 1),
            card("add", 0),
            note("2 more", true),
            head("south"),
            card("dune", 2),
        ]
    }

    fn laid(rows: &[Row], width: u16) -> Tiles {
        let vis: Vec<usize> = (0..rows.len()).collect();
        Tiles::of(rows, &vis, width)
    }

    fn drawn(rows: &[Row], width: u16, sel: usize) -> Vec<String> {
        let vis: Vec<usize> = (0..rows.len()).collect();
        let tiles = Tiles::of(rows, &vis, width);
        let mark = Mark {
            sel,
            brackets: Some((sel, 1)),
        };
        let line = |y| {
            let mut cells = vec![' '; width as usize];
            for (x, text) in tiles.line(rows, &vis, y, mark, None) {
                for (i, c) in crate::width::unstyled(&text).chars().enumerate() {
                    cells[x as usize + i] = c;
                }
            }
            cells.into_iter().collect::<String>().trim_end().to_string()
        };
        (0..tiles.height).map(line).collect()
    }

    #[test]
    fn a_group_is_a_box_with_its_cards_side_by_side() {
        let rows = vec![
            head("north").badged("1 up", 1),
            card("ada", 1),
            card("add", 0),
            note("2 more", true),
        ];
        assert_eq!(
            drawn(&rows, 62, 1).join("\n"),
            "\
╭────────────────────────────────────────────────────────────╮
│   ▾ north                                            1 up  │
│ ╭──────────────────────────╮ ╭──────────────────────────╮  │
│ │[ ada ]                   │ │  add                     │  │
│ │  line 0                  │ ╰──────────────────────────╯  │
│ ╰──────────────────────────╯                               │
│    2 more                                                  │
╰────────────────────────────────────────────────────────────╯"
        );
    }

    #[test]
    fn nothing_is_drawn_past_the_width_however_narrow() {
        let mut rows = harbor();
        rows[1].label = "a name far longer than any card is wide, by a lot".into();
        rows[0] = head("north").badged("a badge as long as this", 1);
        for width in 0..90 {
            let vis: Vec<usize> = (0..rows.len()).collect();
            let tiles = Tiles::of(&rows, &vis, width);
            let mark = Mark {
                sel: 1,
                brackets: Some((1, 4)),
            };
            for y in 0..tiles.height {
                for (x, text) in tiles.line(&rows, &vis, y, mark, None) {
                    let cells = crate::width::width(&crate::width::unstyled(&text)) as u16;
                    // Under this there is no room for a border, let alone text.
                    if width >= 12 {
                        assert!(x + cells <= width, "{text:?} at {x} in {width}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_step_goes_to_what_is_beside() {
        let tiles = laid(&harbor(), 62);
        let steps = [
            (1, Way::Right, Some(2)),
            (2, Way::Left, Some(1)),
            (1, Way::Left, None),
            (2, Way::Right, None),
            (0, Way::Down, Some(1)),
            (0, Way::Right, None),
            (2, Way::Down, Some(4)),
            (4, Way::Down, Some(5)),
            (5, Way::Down, Some(6)),
            (5, Way::Up, Some(3)),
            (7, Way::Up, Some(6)),
            (7, Way::Down, None),
            (0, Way::Up, None),
        ];
        for (at, way, to) in steps {
            assert_eq!(tiles.step(at, way), to, "{at} {way:?}");
        }
    }

    #[test]
    fn a_step_passes_what_cannot_be_picked() {
        let rows = vec![head("north"), note("away", false), head("south")];
        assert_eq!(laid(&rows, 62).step(0, Way::Down), Some(2));
    }

    #[test]
    fn a_narrow_list_has_one_card_across() {
        let tiles = laid(&harbor(), 40);
        assert_eq!(tiles.step(1, Way::Right), None);
        assert_eq!(tiles.step(1, Way::Down), Some(2));
    }

    #[test]
    fn a_page_goes_that_far_and_at_least_one() {
        let tiles = laid(&harbor(), 62);
        assert_eq!(tiles.page(0, 1, Way::Down), 1);
        assert_eq!(tiles.page(0, 12, Way::Down), 5);
        assert_eq!(tiles.page(0, 99, Way::Down), 7);
        assert_eq!(tiles.page(7, 0, Way::Up), 6);
        assert_eq!(tiles.page(0, 5, Way::Up), 0);
    }

    #[test]
    fn every_line_can_be_scrolled_to() {
        let mut rows = harbor();
        rows.push(note("why it is away", false));
        let tiles = laid(&rows, 62);
        for height in 8..=tiles.height {
            let mut seen = vec![false; tiles.height];
            let (mut at, mut top) = (0, 0);
            loop {
                top = tiles.scroll(top, at, height);
                let slot = tiles.slots[at];
                assert!(top <= slot.y && slot.end() <= top + height, "{at} {height}");
                seen[top..top + height].fill(true);
                match tiles.step(at, Way::Down) {
                    Some(next) => at = next,
                    None => break,
                }
            }
            assert!(seen.iter().all(|&s| s), "{height}: {seen:?}");
        }
    }

    #[test]
    fn a_window_too_short_for_a_card_shows_its_top() {
        let tiles = laid(&harbor(), 62);
        let y = tiles.slots[2].y;
        assert_eq!(tiles.scroll(0, 2, 2), y);
        assert_eq!(laid(&[], 62).scroll(3, 0, 5), 0);
    }
}
