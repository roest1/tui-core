//! What would I have typed to get this? The command behind the screen, in a
//! box in the bottom right corner.
//!
//! For a program whose screens stand for commands worth knowing by heart. The
//! screen says which command (`Screen::command`) and the rest is here: the box,
//! which words the last key changed, and `y`, which copies it.
//!
//! The box has rows of its own, beside the footer, and covers nothing. Over the
//! list it hid the ends of the lines in that corner, which in a log are the
//! newest.
//!
//! Its width does not follow the command. A box as wide as its text moved every
//! word of it each time one was added, and what is to be seen is one word
//! arriving among words that stay. It has two widths, and takes the second only
//! for a command that does not fit on one line of the first.

use crate::footer::{toned, QUIET};
use crate::screen::FooterItem;
use crate::width::{char_width, clean, truncate, width};
use crossterm::{cursor, queue, style};
use std::io::{self, Write};

/// A command line, as a person would type it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    /// Quoted for a shell already, because they are copied as they stand. One
    /// word each: a word is what is lit up when it changes.
    pub words: Vec<String>,
    /// Whether `enter` runs it and it changes something, which is drawn in
    /// another color. False for the command that shows what is on the screen.
    pub acts: bool,
    /// Whether the screen is waiting on `y` to run it. `y` is then the
    /// screen's and is not offered as the key that copies, and the box shows
    /// every word: the command is what is being agreed to.
    pub asks: bool,
}

impl CommandLine {
    pub fn new<S: Into<String>>(words: impl IntoIterator<Item = S>) -> Self {
        Self {
            words: words.into_iter().map(Into::into).collect(),
            acts: false,
            asks: false,
        }
    }

    pub fn acts(mut self, acts: bool) -> Self {
        self.acts = acts;
        self
    }

    pub fn asks(mut self, asks: bool) -> Self {
        self.asks = asks;
        self
    }

    /// Text lines it may take. A command read before it is agreed to is not
    /// cut: one that ended in `…` was run with words nobody had seen.
    fn lines(&self) -> usize {
        match self.asks {
            true => usize::MAX,
            false => LINES,
        }
    }
}

/// Cells of the box where nothing asks for more: half the window, up to this.
const CELLS: u16 = 100;
/// The same in a window with no room for the footer beside it.
const ALONE: u16 = 60;
/// Under this many columns the footer goes above the box. Beside it, in what
/// the box leaves, it would take more rows than the two on top of each other.
const BESIDE: u16 = 100;
/// The least the footer keeps beside the box. Keys read well on several lines
/// and a command does not, so the footer gives way first, down to this.
const HINTS: u16 = 48;
/// Text lines, however long the command: the list is what the screen is for.
/// Not for one that `asks`, see `CommandLine::lines`.
const LINES: usize = 5;
/// Between the box's side and its text.
const PAD: u16 = 2;

/// The box from one frame to the next.
#[derive(Default)]
pub(crate) struct Bar {
    line: Option<CommandLine>,
    /// Which words the last change brought.
    fresh: Vec<bool>,
    copied: bool,
    /// A key has been pressed since `fresh` was worked out.
    pressed: bool,
}

impl Bar {
    /// Told the command of every frame. What is lit stays lit until a key that
    /// changes nothing, not for a time: an idle screen writes nothing.
    pub fn show(&mut self, line: Option<CommandLine>) {
        let line = line.filter(|l| !l.words.is_empty()).map(|mut l| {
            for w in &mut l.words {
                *w = clean(w).into_owned();
            }
            l
        });
        let was = self.line.as_ref().map_or(&[][..], |l| &l.words);
        let is = line.as_ref().map_or(&[][..], |l| &l.words);
        if was != is {
            self.fresh = fresh(was, is);
            self.copied = false;
        } else if self.pressed {
            self.fresh = vec![false; is.len()];
            self.copied = false;
        }
        self.pressed = false;
        self.line = line;
    }

    pub fn pressed(&mut self) {
        self.pressed = true;
    }

    /// The sequence that hands the command to the terminal's clipboard. The
    /// terminal's and not the machine's, so it works over ssh.
    pub fn copy(&mut self) -> Option<String> {
        use base64::Engine;
        let text = self.line.as_ref()?.words.join(" ");
        self.copied = true;
        self.pressed = false;
        let coded = base64::engine::general_purpose::STANDARD.encode(text);
        Some(format!("\x1b]52;c;{coded}\x07"))
    }

    /// What `y` does, for the footer. `None` where it does nothing here: no
    /// command, or one the screen is waiting on `y` to run.
    pub fn key(&self) -> Option<FooterItem> {
        self.line.as_ref().filter(|l| !l.asks)?;
        Some(match self.copied {
            true => FooterItem::note("copied"),
            false => FooterItem::new("y", "copy"),
        })
    }

    /// Columns and rows of the box in a window this wide, or `None` where the
    /// screen names no command.
    pub fn size(&self, cols: u16) -> Option<(u16, u16)> {
        let line = self.line.as_ref()?;
        let (usual, most) = if beside(cols) {
            ((cols / 2).min(CELLS), cols - HINTS - 1)
        } else {
            (ALONE.min(cols), cols)
        };
        let whole = width(&line.words.join(" "));
        let across = match whole <= text_cells(usual) {
            true => usual,
            false => most.max(usual),
        };
        let lines = wrap(&line.words, text_cells(across)).len();
        Some((across, lines.min(line.lines()).min(u16::MAX.into()) as u16))
    }

    /// Cells taken on the last row of the box when it is `down` rows high, and
    /// how many there are. `None` without a box.
    pub fn last(&self, cols: u16, down: u16) -> Option<(usize, usize)> {
        let (line, (across, _)) = (self.line.as_ref()?, self.size(cols)?);
        let cells = text_cells(across);
        let mut lines = wrap(&line.words, cells);
        shorten(&mut lines, line.lines());
        let row = usize::from(down).checked_sub(1 + first(down, lines.len()));
        let on_it = row.and_then(|n| lines.get(n)).map_or(0, |pieces| {
            pieces.iter().map(|p| width(&p.1)).sum::<usize>() + pieces.len().saturating_sub(1)
        });
        Some((on_it, cells))
    }

    /// Draw it in the bottom right corner, `down` rows high, with a line on its
    /// left where the footer is there, and `end` at the right of its last row.
    pub fn draw(
        &self,
        out: &mut impl Write,
        cols: u16,
        rows: u16,
        down: u16,
        end: Option<&str>,
    ) -> io::Result<()> {
        let (Some(line), Some((across, _))) = (&self.line, self.size(cols)) else {
            return Ok(());
        };
        let info = crate::term_info();
        let (surface, text) = colors(info.fg, info.bg, line.acts);
        let x = cols - across;
        let top = rows.saturating_sub(down);
        let mut lines = wrap(&line.words, text_cells(across));
        shorten(&mut lines, line.lines());
        let first = first(down, lines.len());
        let [r, g, b] = surface;
        let [tr, tg, tb] = text;
        let base = format!("\x1b[0;48;2;{r};{g};{b};38;2;{tr};{tg};{tb}m");
        // Quiet, as beside the keys: the command is what is read here.
        let [er, eg, eb] = mix(text, surface, QUIET);
        let end = end.map(|end| {
            let tone = format!("\x1b[22;38;2;{er};{eg};{eb}m");
            (
                width(end),
                toned(end, &tone, &format!("\x1b[48;2;{r};{g};{b}m")),
            )
        });
        let pad = " ".repeat(PAD.into());
        // A command higher than the window is drawn as far as the window goes.
        for i in 0..usize::from(down.min(rows)) {
            let y = top + i as u16;
            if beside(cols) {
                let rule = style::Print("\x1b[38;5;240m\u{2502}\x1b[0m");
                queue!(out, cursor::MoveTo(x - 1, y), rule)?;
            }
            let pieces = i.checked_sub(first).and_then(|n| lines.get(n));
            let pieces = pieces.map_or(&[][..], Vec::as_slice);
            let prompt = match (i == first, self.copied) {
                (true, true) => "\x1b[1;38;5;114m\u{2713} ",
                (true, false) => "\x1b[2m$ ",
                _ => "  ",
            };
            let mut s = format!("{base}{pad}{prompt}{base}");
            let mut used = 0;
            for (j, (word, piece)) in pieces.iter().enumerate() {
                if j > 0 {
                    s.push(' ');
                    used += 1;
                }
                used += width(piece);
                if self.fresh.get(*word).copied().unwrap_or(false) {
                    s.push_str(&format!("\x1b[1;38;5;117m{piece}{base}"));
                } else {
                    s.push_str(piece);
                }
            }
            let end = end.as_ref().filter(|_| i + 1 == usize::from(down));
            let (wide, end) = end.map_or((0, ""), |(wide, end)| (*wide, end));
            let blank = text_cells(across).saturating_sub(used + wide);
            s.push_str(&" ".repeat(blank));
            s.push_str(end);
            s.push_str(&base);
            s.push_str(&pad);
            s.push_str("\x1b[0m");
            queue!(out, cursor::MoveTo(x, y), style::Print(s))?;
        }
        Ok(())
    }
}

/// The row of a box `down` rows high that the first of `lines` is on: in the
/// middle of one that is higher than its text.
fn first(down: u16, lines: usize) -> usize {
    usize::from(down).saturating_sub(lines) / 2
}

/// Whether the footer goes beside the box in a window this wide.
pub(crate) fn beside(cols: u16) -> bool {
    cols >= BESIDE
}

/// The footer in `cells`: its keys and `more`, as many on a line as fit. Where
/// the screen broke its lines does not count, since that was for the whole
/// window. A key goes on a line of its own before it is cut in two.
pub(crate) fn flow(footer: &str, more: &[&str], cells: usize) -> String {
    let keys = footer.lines().flat_map(|l| l.split(DOT));
    let mut out = String::new();
    let mut used = 0;
    for key in keys.chain(more.iter().copied()).filter(|k| !k.is_empty()) {
        let key = clean(key);
        if used > 0 && used + width(DOT) + width(&key) <= cells {
            out.push_str(DOT);
            out.push_str(&key);
            used += width(DOT) + width(&key);
            continue;
        }
        if used > 0 {
            out.push('\n');
        }
        if width(&key) <= cells {
            out.push_str(&key);
            used = width(&key);
            continue;
        }
        // A sentence, or what is being typed into a field.
        let words: Vec<String> = key.split(' ').map(String::from).collect();
        let lines: Vec<String> = wrap(&words, cells)
            .into_iter()
            .map(|l| l.into_iter().map(|p| p.1).collect::<Vec<_>>().join(" "))
            .collect();
        used = lines.last().map_or(0, |l| width(l));
        out.push_str(&lines.join("\n"));
    }
    out
}

/// Between two keys in the footer.
pub(crate) const DOT: &str = " \u{b7} ";

/// Cells for the words on one line: less the sides, and the prompt that the
/// lines after the first are set in by.
fn text_cells(across: u16) -> usize {
    usize::from(across.saturating_sub(2 * PAD + 2)).max(1)
}

/// The surface and the text on it. Dark with light text in every theme, so it
/// reads as laid on the screen and not as part of it.
///
/// Darker than the terminal's background; lighter where that is so near black
/// that nothing darker would be seen. In a light theme the two change places.
/// Amber is mixed in for a command that acts: the words' own colors are taken
/// by the ones that changed.
fn colors(fg: [u8; 3], bg: [u8; 3], acts: bool) -> ([u8; 3], [u8; 3]) {
    let bright = |c: [u8; 3]| c.iter().map(|&v| u32::from(v)).sum::<u32>() / 3;
    let (dark, light) = if bright(bg) > bright(fg) {
        (mix(fg, [0; 3], 25), bg)
    } else if bright(bg) < 20 {
        (mix(bg, fg, 12), mix(fg, [255; 3], 40))
    } else {
        (mix(bg, [0; 3], 50), mix(fg, [255; 3], 40))
    };
    match acts {
        true => (mix(dark, [255, 140, 0], 26), light),
        false => (dark, light),
    }
}

/// `a`, `pct` of the way to `b`.
pub(crate) fn mix(a: [u8; 3], b: [u8; 3], pct: u32) -> [u8; 3] {
    std::array::from_fn(|i| ((u32::from(a[i]) * (100 - pct) + u32::from(b[i]) * pct) / 100) as u8)
}

/// Which words of `is` were not in `was`: what is left of it without the longest
/// run of words the two have in common, in order.
///
/// None when it is another program's command. Nothing was added to that; it is
/// new, and all of it lit would say nothing.
fn fresh(was: &[String], is: &[String]) -> Vec<bool> {
    let program = |words: &[String]| words.iter().find(|w| *w != "sudo").cloned();
    if program(was) != program(is) {
        return vec![false; is.len()];
    }
    // common[i][j]: the words `was[i..]` and `is[j..]` share.
    let mut common = vec![vec![0usize; is.len() + 1]; was.len() + 1];
    for i in (0..was.len()).rev() {
        for j in (0..is.len()).rev() {
            common[i][j] = if was[i] == is[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut new = vec![true; is.len()];
    let (mut i, mut j) = (0, 0);
    while i < was.len() && j < is.len() {
        if was[i] == is[j] {
            new[j] = false;
            (i, j) = (i + 1, j + 1);
        } else if common[i + 1][j] >= common[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    new
}

/// The words on lines of `cells`, each piece with the number of its word. A
/// word goes on a line of its own before it is cut, and one longer than a line
/// goes on in the next.
pub(crate) fn wrap(words: &[String], cells: usize) -> Vec<Vec<(usize, String)>> {
    let mut lines: Vec<Vec<(usize, String)>> = vec![Vec::new()];
    let mut used = 0;
    for (n, word) in words.iter().enumerate() {
        let wide = width(word);
        let gap = usize::from(used > 0);
        if used + gap + wide > cells && used > 0 {
            lines.push(Vec::new());
            used = 0;
        }
        if wide <= cells {
            used += usize::from(used > 0) + wide;
            lines
                .last_mut()
                .expect("never empty")
                .push((n, word.clone()));
            continue;
        }
        let mut piece = String::new();
        for c in word.chars() {
            if width(&piece) + char_width(c) > cells && !piece.is_empty() {
                let full = std::mem::take(&mut piece);
                lines.last_mut().expect("never empty").push((n, full));
                lines.push(Vec::new());
            }
            piece.push(c);
        }
        used = width(&piece);
        lines.last_mut().expect("never empty").push((n, piece));
    }
    lines
}

/// No more than `LINES`, the last of them ending in an ellipsis if some went.
fn shorten(lines: &mut Vec<Vec<(usize, String)>>, most: usize) {
    if lines.len() <= most {
        return;
    }
    lines.truncate(most);
    if let Some((_, piece)) = lines.last_mut().and_then(|l| l.last_mut()) {
        // Wider than there is room for by one, so that it is always cut.
        let room = width(piece).saturating_sub(1).max(1);
        *piece = truncate(&format!("{piece}  "), room);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    /// The words that are lit going from one command to another.
    fn lit(was: &str, is: &str) -> Vec<String> {
        let is = words(is);
        let new = fresh(&words(was), &is);
        let lit = is.into_iter().zip(new).filter(|(_, n)| *n);
        lit.map(|(w, _)| w).collect()
    }

    #[test]
    fn what_a_key_added_is_lit() {
        assert_eq!(
            lit("journalctl -b -f", "journalctl -b -p err -f"),
            ["-p", "err"]
        );
        // Only the value changed, so the flag is not news.
        assert_eq!(
            lit("journalctl -p err -f", "journalctl -p warning -f"),
            ["warning"]
        );
        assert_eq!(lit("journalctl -f", "sudo journalctl -f"), ["sudo"]);
        assert_eq!(
            lit(
                "journalctl -u a --user-unit a",
                "journalctl -u b --user-unit b"
            ),
            ["b", "b"]
        );
        assert!(lit("journalctl -b -f", "journalctl -b").is_empty());
        assert!(lit("systemctl status a", "journalctl -u a").is_empty());
    }

    #[test]
    fn it_stays_lit_until_a_key_that_changes_nothing() {
        let mut bar = Bar::default();
        let show = |bar: &mut Bar, s: &str| bar.show(Some(CommandLine::new(words(s))));
        show(&mut bar, "journalctl -f");
        bar.pressed();
        show(&mut bar, "journalctl -b -f");
        assert_eq!(bar.fresh, [false, true, false]);
        // Frames of an animation, or a log that grew.
        show(&mut bar, "journalctl -b -f");
        assert_eq!(bar.fresh, [false, true, false]);
        bar.pressed();
        show(&mut bar, "journalctl -b -f");
        assert_eq!(bar.fresh, [false; 3]);
    }

    #[test]
    fn copied_is_said_until_the_next_key() {
        let mut bar = Bar::default();
        assert_eq!((bar.copy(), bar.key()), (None, None));
        let line = Some(CommandLine::new(["ls", "'a b'"]));
        let copy = Some(FooterItem::new("y", "copy"));
        bar.show(line.clone());
        assert_eq!(bar.key(), copy);
        bar.pressed();
        assert_eq!(bar.copy().as_deref(), Some("\x1b]52;c;bHMgJ2EgYic=\x07"));
        bar.show(line.clone());
        assert_eq!(bar.key(), Some(FooterItem::note("copied")));
        bar.pressed();
        bar.show(line);
        assert_eq!(bar.key(), copy);
    }

    #[test]
    fn a_command_waiting_on_y_is_whole_and_y_is_not_the_boxs() {
        let long = "word ".repeat(40);
        let mut bar = Bar::default();
        bar.show(Some(CommandLine::new(words(long.trim()))));
        assert_eq!(bar.size(40).map(|s| s.1), Some(LINES as u16));
        assert_eq!(bar.key(), Some(FooterItem::new("y", "copy")));
        bar.show(Some(CommandLine::new(words(long.trim())).asks(true)));
        // 34 cells of text is seven words a line.
        assert_eq!(bar.size(40).map(|s| s.1), Some(6));
        assert_eq!(bar.key(), None);
        let mut out = Vec::new();
        bar.draw(&mut out, 40, 20, 6, None).unwrap();
        let drawn = String::from_utf8(out).unwrap();
        assert_eq!(drawn.matches("word").count(), 40, "{drawn:?}");
        assert!(!drawn.contains('\u{2026}'), "{drawn:?}");
    }

    /// What is at the end of the box is never over the command: the last row says
    /// how much of it is taken, and one more row is always free.
    #[test]
    fn the_last_row_of_the_box_says_what_is_on_it() {
        let mut bar = Bar::default();
        assert_eq!(bar.last(40, 3), None);
        bar.show(Some(CommandLine::new(words("word word"))));
        assert_eq!(bar.last(40, 1), Some((9, 34)));
        // In the middle of three rows, and on the first of two.
        assert_eq!(bar.last(40, 2), Some((0, 34)));
        assert_eq!(bar.last(40, 3), Some((0, 34)));
        for asks in [false, true] {
            let long = "word ".repeat(40);
            bar.show(Some(CommandLine::new(words(long.trim())).asks(asks)));
            let down = bar.size(40).unwrap().1;
            assert!(bar.last(40, down).unwrap().0 > 0);
            assert_eq!(bar.last(40, down + 1), Some((0, 34)));
        }
        let mut out = Vec::new();
        bar.show(Some(CommandLine::new(["ls"])));
        // A color of the label's own ends in a reset, and the surface does not.
        let label = "\x1b[32m@\x1b[0m 3s ago";
        bar.draw(&mut out, 40, 20, 1, Some(label)).unwrap();
        let drawn = String::from_utf8(out).unwrap();
        let info = crate::term_info();
        let (surface, text) = colors(info.fg, info.bg, false);
        let on = |[r, g, b]: [u8; 3], [tr, tg, tb]: [u8; 3]| {
            format!("\x1b[0m\x1b[48;2;{r};{g};{b}m\x1b[22;38;2;{tr};{tg};{tb}m")
        };
        let quiet = on(surface, mix(text, surface, QUIET));
        let gap = " ".repeat(24);
        assert!(
            drawn.contains(&format!("{gap}{quiet}\x1b[32m@")),
            "{drawn:?}"
        );
        assert!(
            drawn.contains(&format!("\x1b[0m{quiet} 3s ago")),
            "{drawn:?}"
        );
    }

    #[test]
    fn a_long_command_goes_on_in_the_next_line() {
        let text = |s: &str, cells| -> Vec<String> {
            let mut lines = wrap(&words(s), cells);
            shorten(&mut lines, LINES);
            let join =
                |l: Vec<(usize, String)>| -> Vec<String> { l.into_iter().map(|p| p.1).collect() };
            lines.into_iter().map(|l| join(l).join(" ")).collect()
        };
        assert_eq!(text("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(text("a bbbbbbb c", 5), ["a", "bbbbb", "bb c"]);
        let long = text(&"word ".repeat(40), 9);
        assert_eq!(long.len(), LINES);
        assert!(long[LINES - 1].ends_with('\u{2026}'), "{long:?}");
        for l in long {
            assert!(width(&l) <= 9, "{l:?}");
        }
    }

    #[test]
    fn the_keys_give_way_before_the_command_does() {
        let size = |s: &str, cols| {
            let mut bar = Bar::default();
            bar.show(Some(CommandLine::new(words(s))));
            bar.size(cols).unwrap()
        };
        // One width for whatever fits it, so nothing moves as words come.
        assert_eq!(size("ls", 130), (65, 1));
        assert_eq!(size(&"x".repeat(59), 130), (65, 1));
        // Then all there is, on one line still.
        assert_eq!(size(&"x".repeat(60), 130), (81, 1));
        assert_eq!(size(&"word ".repeat(20), 130), (81, 2));
        assert_eq!(size("ls", 80), (60, 1));
        assert_eq!(size(&"x".repeat(60), 80), (80, 1));
        assert_eq!(size("ls", 40), (40, 1));
    }

    #[test]
    fn keys_are_moved_whole() {
        let footer = "enter log \u{b7} a act\nt service";
        assert_eq!(
            flow(footer, &["- back"], 20),
            "enter log \u{b7} a act\nt service \u{b7} - back"
        );
        assert_eq!(flow("", &["- back"], 20), "- back");
        // What is typed is all there, however long.
        assert_eq!(flow("filter: abcdefghij", &[], 8), "filter:\nabcdefgh\nij");
    }

    #[test]
    fn it_is_dark_with_light_text_in_every_theme() {
        let sum = |c: [u8; 3]| c.iter().map(|&v| u32::from(v)).sum::<u32>();
        let (night, day) = ([0x23, 0x21, 0x36], [0xe0, 0xde, 0xf4]);
        let (dark, light) = colors(day, night, false);
        assert!(sum(dark) < sum(night) && sum(light) > sum(day));
        let (dark, light) = colors(night, day, false);
        assert!(sum(dark) < sum(night) && light == day);
        // Nothing is darker than black, and it has to be seen.
        assert!(sum(colors([255; 3], [0; 3], false).0) > 60);
        assert_ne!(colors(day, night, true).0, colors(day, night, false).0);
    }
}
