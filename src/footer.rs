//! Which words in the footer are keys? The footer of a screen that names its
//! keys one by one (`Screen::footer_items`): what goes on which line, and how
//! a line is drawn.
//!
//! A footer that is one string is drawn in one grey, because nothing in it says
//! where a key ends and what it does begins. Taking the first word of each
//! piece for the key would make the first word of an error bright. So a screen
//! says which are keys, the framework says the same of its own, and only then
//! is a key drawn apart from its label.
//!
//! It is drawn on a surface of its own, darker than the screen, so the keys
//! read as under the content and not as its last row.

use std::io::{self, Write};

use crossterm::{cursor, queue, style};

use crate::app::FooterKeys;
use crate::command::{mix, wrap, DOT};
use crate::screen::FooterItem;
use crate::width::{clean, truncate, width};

/// `items` as a footer of one string says them: `key label`, with a dot
/// between. For the framework's own keys on a screen that names no items.
pub(crate) fn said(items: &[FooterItem]) -> String {
    let said: Vec<String> = items.iter().map(text).collect();
    said.join(DOT)
}

fn text(item: &FooterItem) -> String {
    match (item.key.is_empty(), item.label.is_empty()) {
        (false, false) => format!("{} {}", item.key, item.label),
        _ => format!("{}{}", item.key, item.label),
    }
}

/// Cells `items` take on one line.
fn taken(items: &[FooterItem]) -> usize {
    let dots = width(DOT) * items.len().saturating_sub(1);
    dots + items.iter().map(|i| width(&text(i))).sum::<usize>()
}

/// `item` with nothing in it that could drive the terminal, as every text a
/// screen supplies is drawn.
fn cleaned(item: &FooterItem) -> FooterItem {
    FooterItem::new(clean(&item.key), clean(&item.label))
}

/// `items` on lines of `cells`, as many on a line as fit, and always one line.
///
/// A key goes on a line of its own before it is cut, and is cut only when that
/// line is too short for it. A note too long for a line, a sentence or what is
/// being typed into a field, goes on in the next between words.
pub(crate) fn flow(items: &[FooterItem], cells: usize) -> Vec<Vec<FooterItem>> {
    fn put(item: FooterItem, lines: &mut [Vec<FooterItem>]) {
        lines.last_mut().expect("never empty").push(item);
    }
    let mut lines: Vec<Vec<FooterItem>> = vec![Vec::new()];
    let mut used = 0;
    for item in items.iter().map(cleaned) {
        let wide = width(&text(&item));
        if wide == 0 {
            continue;
        }
        if used > 0 && used + width(DOT) + wide <= cells {
            used += width(DOT) + wide;
            put(item, &mut lines);
            continue;
        }
        if used > 0 {
            lines.push(Vec::new());
        }
        if wide <= cells {
            used = wide;
            put(item, &mut lines);
            continue;
        }
        if !item.key.is_empty() {
            let key = truncate(&item.key, cells);
            let left = cells.saturating_sub(width(&key) + 1);
            let label = match left {
                0 => String::new(),
                _ => truncate(&item.label, left),
            };
            used = cells;
            put(FooterItem::new(key, label), &mut lines);
            continue;
        }
        let words: Vec<String> = item.label.split(' ').map(String::from).collect();
        for (n, line) in wrap(&words, cells).into_iter().enumerate() {
            if n > 0 {
                lines.push(Vec::new());
            }
            let line: Vec<String> = line.into_iter().map(|piece| piece.1).collect();
            let line = line.join(" ");
            used = width(&line);
            put(FooterItem::note(line), &mut lines);
        }
    }
    lines
}

/// The footer with the window to itself: every one of `lines` flowed, and the
/// framework's `keys` after the last.
///
/// Each of `keys` is a group that stays together, and `rest` is what becomes of
/// those that do not fit on that line. With `Cut` the first of them ends the
/// keys, the last being the one tried unasked: they take no line of their own,
/// so they are in the same place whatever the screen says above them. With
/// `Wrap` they go on in the next, and are all there.
pub(crate) fn alone(
    lines: &[Vec<FooterItem>],
    keys: &[Vec<FooterItem>],
    cells: usize,
    rest: FooterKeys,
) -> Vec<Vec<FooterItem>> {
    let mut out: Vec<Vec<FooterItem>> = lines.iter().flat_map(|l| flow(l, cells)).collect();
    if out.is_empty() {
        out.push(Vec::new());
    }
    for group in keys {
        let group: Vec<FooterItem> = group.iter().map(cleaned).collect();
        let last = out.last_mut().expect("never empty");
        let both: Vec<FooterItem> = last.iter().chain(&group).cloned().collect();
        if taken(&both) <= cells {
            *last = both;
            continue;
        }
        match rest {
            FooterKeys::Cut => break,
            // `flow`, for a group no line is long enough for.
            FooterKeys::Wrap => out.extend(flow(&group, cells)),
        }
    }
    out
}

/// `alone` with `FooterKeys::Wrap`, for a footer of one string: its lines as
/// they are, and `keys` after the last and on lines under it.
pub(crate) fn under(footer: &str, keys: &[String], cells: usize) -> String {
    let mut lines: Vec<String> = footer.lines().map(String::from).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    for key in keys {
        let last = lines.last_mut().expect("never empty");
        if last.is_empty() {
            last.push_str(key);
        } else if width(last) + width(DOT) + width(key) <= cells {
            last.push_str(DOT);
            last.push_str(key);
        } else {
            lines.push(key.clone());
        }
    }
    lines.join("\n")
}

/// The footer beside the command's box, where it has few cells and may have
/// several rows: `lines` and the framework's `keys` flowed as one, and none of
/// them left out. Where the screen ended its lines does not count there.
pub(crate) fn beside(
    lines: &[Vec<FooterItem>],
    keys: &[Vec<FooterItem>],
    cells: usize,
) -> Vec<Vec<FooterItem>> {
    let all: Vec<FooterItem> = lines.iter().chain(keys).flatten().cloned().collect();
    flow(&all, cells)
}

/// Cells between the last line of the footer, or of the command, and what is at
/// the right end of it: more than the three of `DOT`, so it is not one more key.
const GAP: usize = 4;

/// Which of `ends` (`Screen::footer_end`) goes at the end of a line of `cells`
/// with `used` of them taken, and whether it needs a line of its own.
pub(crate) fn end(ends: &[String], used: usize, cells: usize) -> Option<(String, bool)> {
    let ends: Vec<_> = ends.iter().map(|e| clean(e)).collect();
    let ends: Vec<_> = ends.iter().filter(|e| width(e) > 0).collect();
    let fits = |room: usize| ends.iter().find(|e| width(e) <= room);
    let gap = if used > 0 { GAP } else { 0 };
    if let Some(end) = cells.checked_sub(used + gap).and_then(fits) {
        return Some((end.to_string(), false));
    }
    // The line is paid for, so it says all it has room for.
    let end = fits(cells).or(ends.last())?;
    Some((truncate(end, cells), used > 0))
}

/// Cells taken on the last of `lines`.
pub(crate) fn last(lines: &[Vec<FooterItem>]) -> usize {
    lines.last().map_or(0, |line| taken(line))
}

/// How far a label is from the foreground toward the surface, in percent:
/// quiet beside its key, and still read at a glance.
pub(crate) const QUIET: u32 = 45;
/// The same for the dot between two items, which is only looked past.
const FAINT: u32 = 70;

/// The colors of the strip, as escape sequences.
struct Tones {
    surface: String,
    key: String,
    label: String,
    dot: String,
}

impl Tones {
    /// From the terminal's own two colors, and not from the 256: a grey
    /// picked there for a dark theme, 252 for a key, is white on white in a
    /// light one. The key is the foreground itself, and the rest are that
    /// color part of the way to the surface.
    ///
    /// Without `strip` the surface is the screen's own background, asked for
    /// as the terminal's default and not written as a color: a terminal with
    /// a picture or a see-through background has no one color there.
    fn of(fg: [u8; 3], bg: [u8; 3], strip: bool) -> Self {
        let surface = if strip { crate::app::shade(fg, bg) } else { bg };
        let color = |[r, g, b]: [u8; 3]| format!("38;2;{r};{g};{b}");
        let [r, g, b] = surface;
        Self {
            surface: match strip {
                true => format!("\x1b[48;2;{r};{g};{b}m"),
                false => "\x1b[49m".to_string(),
            },
            key: format!("\x1b[1;{}m", color(fg)),
            label: format!("\x1b[22;{}m", color(mix(fg, surface, QUIET))),
            dot: format!("\x1b[22;{}m", color(mix(fg, surface, FAINT))),
        }
    }
}

/// `text` in `tone` on the surface, whatever was drawn before it, and still so
/// after every reset in it.
///
/// A screen's own text can hold a reset, and the surface would end there: a
/// hole in the strip from that cell to the end of the item. After resets
/// alone, because a color leaves the background as it was.
pub(crate) fn toned(text: &str, tone: &str, surface: &str) -> String {
    let base = format!("\x1b[0m{surface}{tone}");
    let mut out = base.clone();
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        let params = &rest[at + 2..];
        let Some(len) = params.find(|c: char| ('\x40'..='\x7e').contains(&c)) else {
            break;
        };
        let (seen, after) = rest.split_at(at + 2 + len + 1);
        out.push_str(seen);
        // `ESC [ m`, `ESC [ 0 m`, `ESC [ 0 ; 1 m`.
        let first = params[..len].split(';').next().unwrap_or("");
        if params[len..].starts_with('m') && first.bytes().all(|b| b == b'0') {
            out.push_str(&base);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// One line of items as it is written, without the reset that ends it.
fn line(items: &[FooterItem], tones: &Tones) -> String {
    let mut out = String::new();
    for (n, item) in items.iter().enumerate() {
        if n > 0 {
            out.push_str(&toned(DOT, &tones.dot, &tones.surface));
        }
        if !item.key.is_empty() {
            out.push_str(&toned(&item.key, &tones.key, &tones.surface));
        }
        if !item.label.is_empty() {
            let gap = if item.key.is_empty() { "" } else { " " };
            let label = format!("{gap}{}", item.label);
            out.push_str(&toned(&label, &tones.label, &tones.surface));
        }
    }
    out
}

/// The cells kept clear at each end of a row of items. One more than a footer
/// of one string keeps: the strip is drawn to the edge of the window, and in
/// a terminal with no padding of its own the window's rounded corner cuts
/// into the first cell (Riley, 2026-12-23).
pub(crate) const MARGIN: u16 = 2;

/// The cells of items on a row `cols` wide, with `MARGIN` clear at each end.
pub(crate) fn cells(cols: u16) -> usize {
    cols.saturating_sub(2 * MARGIN).max(1).into()
}

/// Draw `lines` from row `top` down, one a row, on `rows` rows of the surface
/// that are `cols` wide from the left edge of the window.
///
/// Every one of those cells gets the surface, with a line on it or not, and a
/// line keeps `MARGIN` cells clear at each end.
/// `lines` are fitted already (`alone`, `beside`); one that is not is cut.
/// `strip` is `Screen::footer_strip`, and `end` goes at the right of the last row.
pub(crate) fn draw(
    out: &mut impl Write,
    lines: &[Vec<FooterItem>],
    top: u16,
    cols: u16,
    rows: u16,
    strip: bool,
    end: Option<&str>,
) -> io::Result<()> {
    let info = crate::term_info();
    let tones = Tones::of(info.fg, info.bg, strip);
    for i in 0..rows {
        let y = top + i;
        let text = lines
            .get(usize::from(i))
            .map_or(String::new(), |l| truncate(&line(l, &tones), cells(cols)));
        queue!(
            out,
            cursor::MoveTo(0, y),
            style::Print(format!("{}{}", tones.surface, " ".repeat(cols.into()))),
            cursor::MoveTo(MARGIN, y),
            style::Print(format!("{text}\x1b[0m"))
        )?;
    }
    if let (Some(end), Some(y)) = (end, (top + rows).checked_sub(1)) {
        let x = cols.saturating_sub(MARGIN + width(end) as u16);
        let end = toned(end, &tones.label, &tones.surface);
        queue!(
            out,
            cursor::MoveTo(x, y),
            style::Print(format!("{end}\x1b[0m"))
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str, label: &str) -> FooterItem {
        FooterItem::new(key, label)
    }

    /// What is on each line, as text.
    fn read(lines: &[Vec<FooterItem>]) -> Vec<String> {
        lines.iter().map(|l| said(l)).collect()
    }

    /// The text of what was drawn, without the escapes.
    fn plain(drawn: &[u8]) -> String {
        let drawn = String::from_utf8(drawn.to_vec()).unwrap();
        let mut out = String::new();
        let mut rest = drawn.as_str();
        while let Some(at) = rest.find("\x1b[") {
            out.push_str(&rest[..at]);
            let after = &rest[at + 2..];
            let end = after.find(|c: char| ('\x40'..='\x7e').contains(&c));
            rest = &after[end.map_or(after.len(), |e| e + 1)..];
        }
        out + rest
    }

    #[test]
    fn items_are_said_as_a_footer_of_one_string_says_them() {
        let items = [
            key("enter", "open"),
            FooterItem::note("3 of 9"),
            key("?", ""),
        ];
        assert_eq!(said(&items), "enter open \u{b7} 3 of 9 \u{b7} ?");
        assert_eq!(said(&[]), "");
    }

    #[test]
    fn an_item_is_moved_whole() {
        let items = [key("enter", "open"), key("a", "act"), key("t", "service")];
        assert_eq!(
            read(&flow(&items, 20)),
            ["enter open \u{b7} a act", "t service"]
        );
        assert_eq!(read(&flow(&[], 20)), [""], "a footer has a row");
        // A sentence goes on between words, and what follows goes on after it.
        let long = [FooterItem::note("could not send it"), key("r", "again")];
        assert_eq!(read(&flow(&long, 9)), ["could not", "send it", "r again"]);
        // Only a key with no line long enough for it is cut.
        let cut = flow(&[key("ctrl-shift-x", "explodes")], 8);
        assert_eq!(cut.len(), 1);
        assert!(width(&said(&cut[0])) <= 8, "{cut:?}");
    }

    /// Framework keys are after the last line, and one that does not fit ends
    /// them: no key is cut in two, and none goes to a line of its own.
    #[test]
    fn the_frameworks_keys_are_whole_or_not_there() {
        let lines = [vec![key("enter", "open")]];
        let keys = [
            vec![key("/", "filter")],
            vec![key("<", "collapse"), key(">", "expand")],
            vec![key("-", "back")],
            vec![key("ctrl-c", "quit")],
        ];
        let all = "enter open \u{b7} / filter \u{b7} < collapse \u{b7} > expand \u{b7} - back \u{b7} ctrl-c quit";
        let cut = |lines: &[Vec<FooterItem>], keys: &[Vec<FooterItem>], cells| {
            read(&alone(lines, keys, cells, FooterKeys::Cut))
        };
        assert_eq!(cut(&lines, &keys, 80), [all]);
        // The two that go together stay together.
        assert_eq!(cut(&lines, &keys, 40), ["enter open \u{b7} / filter"]);
        assert_eq!(cut(&[], &keys[3..], 80), ["ctrl-c quit"]);
        // Beside the command's box none is lost: there are rows for them.
        let flowed = read(&beside(&lines, &keys, 24));
        assert_eq!(flowed.join(" \u{b7} "), all);
        assert!(flowed.iter().all(|l| width(l) <= 24), "{flowed:?}");
    }

    /// An app that asks for it has all of them, on as many lines as that takes.
    #[test]
    fn wrapped_the_frameworks_keys_are_all_there() {
        let lines = [vec![key("enter", "open")]];
        let keys = [
            vec![key("/", "filter")],
            vec![key("<", "collapse"), key(">", "expand")],
            vec![key("-", "back")],
            vec![key("ctrl-c", "quit")],
        ];
        let items = |cells| read(&alone(&lines, &keys, cells, FooterKeys::Wrap));
        let said: Vec<String> = keys.iter().map(|k| said(k)).collect();
        let text = |cells| -> Vec<String> {
            let under = under("enter open", &said, cells);
            under.lines().map(String::from).collect()
        };
        let on_three = [
            "enter open \u{b7} / filter",
            // The two that go together stay together.
            "< collapse \u{b7} > expand \u{b7} - back",
            "ctrl-c quit",
        ];
        assert_eq!(items(40), on_three);
        assert_eq!(text(40), on_three);
        // Nothing to wrap, and it is the footer `Cut` draws.
        assert_eq!(items(80).len(), 1);
        assert_eq!(items(80), read(&alone(&lines, &keys, 80, FooterKeys::Cut)));
        assert_eq!(text(80), items(80));
        // A line too short for the pair has one of them each.
        assert!(items(11).iter().all(|l| width(l) <= 11), "{:?}", items(11));
        assert_eq!(items(11).last().unwrap(), "ctrl-c quit");
        // A screen that says nothing has them from the first line.
        let none = alone(&[], &keys[2..], 80, FooterKeys::Wrap);
        assert_eq!(read(&none), ["- back \u{b7} ctrl-c quit"]);
        assert_eq!(under("", &said[2..], 80), "- back \u{b7} ctrl-c quit");
    }

    #[test]
    fn every_cell_of_its_rows_has_the_surface() {
        let tones = Tones::of([0xe0, 0xde, 0xf4], [0x23, 0x21, 0x36], true);
        let lines = [vec![key("enter", "open")], vec![key("ctrl-c", "quit")]];
        let mut out = Vec::new();
        draw(&mut out, &lines, 21, 40, 3, true, None).unwrap();
        let drawn = String::from_utf8(out.clone()).unwrap();
        // Three rows from the left edge, each blanked on the surface first.
        for y in 22..=24 {
            let row = format!("\x1b[{y};1H{}{}", tones.surface, " ".repeat(40));
            assert!(drawn.contains(&row), "row {y} in {drawn:?}");
        }
        assert!(plain(&out).contains(" enter open"), "{drawn:?}");
        assert!(plain(&out).contains(" ctrl-c quit"), "{drawn:?}");
    }

    /// A screen that wants no strip gets none: no color is written behind the
    /// keys, and they are told from their labels as on a strip.
    #[test]
    fn without_the_strip_the_keys_are_on_the_screens_own_background() {
        let lines = [vec![key("enter", "open")]];
        let mut out = Vec::new();
        draw(&mut out, &lines, 23, 40, 1, false, None).unwrap();
        let drawn = String::from_utf8(out.clone()).unwrap();
        assert!(!drawn.contains("\x1b[48;"), "{drawn:?}");
        assert!(drawn.contains(&format!("\x1b[24;1H\x1b[49m{}", " ".repeat(40))));
        assert!(plain(&out).contains(" enter open"), "{drawn:?}");
        let tones = Tones::of([0xe0, 0xde, 0xf4], [0x23, 0x21, 0x36], false);
        assert_ne!(tones.key, tones.label);
        assert_ne!(tones.label, tones.dot);
    }

    #[test]
    fn a_key_is_bright_and_its_label_quiet() {
        let tones = Tones::of([0xe0, 0xde, 0xf4], [0x23, 0x21, 0x36], true);
        assert_ne!(tones.key, tones.label);
        let drawn = line(&[key("enter", "open"), FooterItem::note("offline")], &tones);
        let on = |tone: &str, text: &str| format!("\x1b[0m{}{tone}{text}", tones.surface);
        assert!(drawn.contains(&on(&tones.key, "enter")), "{drawn:?}");
        assert!(drawn.contains(&on(&tones.label, " open")), "{drawn:?}");
        assert!(drawn.contains(&on(&tones.dot, DOT)), "{drawn:?}");
        // A note is all label: no word of it is taken for a key.
        assert!(drawn.contains(&on(&tones.label, "offline")), "{drawn:?}");
        assert!(tones.key.starts_with("\x1b[1;"), "bold: {:?}", tones.key);
    }

    /// A hole in the strip from wherever a screen's own color ended is what it
    /// looks like to get this wrong.
    #[test]
    fn the_surface_survives_every_reset_in_an_item() {
        let base = "\x1b[0m<S><T>";
        for reset in ["\x1b[0m", "\x1b[m", "\x1b[0;1;4m"] {
            assert_eq!(
                toned(&format!("a{reset}b"), "<T>", "<S>"),
                format!("{base}a{reset}{base}b")
            );
        }
        for other in ["\x1b[38;5;211m", "\x1b[1m"] {
            assert_eq!(
                toned(&format!("a{other}b"), "<T>", "<S>"),
                format!("{base}a{other}b")
            );
        }
    }

    /// Read on the surface in a dark theme and in a light one: each farther
    /// from it than the one after.
    #[test]
    fn the_text_is_read_in_a_light_theme_and_a_dark_one() {
        let lit = |c: [u8; 3]| c.iter().map(|&v| i32::from(v)).sum::<i32>();
        let (night, day) = ([0x23, 0x21, 0x36], [0xe0, 0xde, 0xf4]);
        for (fg, bg) in [(day, night), (night, day)] {
            let surface = crate::app::shade(fg, bg);
            let from = |c: [u8; 3]| (lit(c) - lit(surface)).abs();
            let label = mix(fg, surface, QUIET);
            let dot = mix(fg, surface, FAINT);
            assert!(from(fg) > from(label) && from(label) > from(dot));
            assert!(
                from(label) > 150,
                "a label {} from its surface",
                from(label)
            );
        }
    }

    #[test]
    fn the_longest_end_that_fits_is_the_one() {
        let ends = ["synced 3s ago", "3s ago", "3s"].map(String::from);
        let at = |used| end(&ends, used, 30).unwrap();
        assert_eq!(at(13), ("synced 3s ago".into(), false));
        assert_eq!(at(14), ("3s ago".into(), false));
        assert_eq!(at(24), ("3s".into(), false));
        // None does: the longest again, on a line to itself with no gap.
        assert_eq!(at(25), ("synced 3s ago".into(), true));
        assert_eq!(end(&ends, 7, 9), Some(("3s ago".into(), true)));
        assert_eq!(end(&ends[..1], 0, 13).unwrap().0, "synced 3s ago");
        assert_eq!(width(&end(&ends[..1], 9, 8).unwrap().0), 8);
        assert_eq!(end(&[], 0, 30), None);
        assert_eq!(end(&["\x1b[2J".into()], 0, 30), None, "nothing to see");
    }

    #[test]
    fn an_item_cannot_drive_the_terminal() {
        let hostile = [key("\x1b]52;c;AAAA\x07y", "\x1b[2Jcopy\r")];
        let flowed = flow(&hostile, 40);
        assert_eq!(read(&flowed), ["y copy"]);
    }
}
