//! A centered, bordered in-TUI text editor modal with full cursor motion and
//! soft wrapping.
//!
//! Replaces cramped single-line footer prompts for longer text such as
//! repository descriptions, PR titles/bodies, and comments — without ever
//! detaching out of the TUI to an external shell prompt.
//!
//! The text, the caret and the wrapping are also what a box docked under a
//! column is made of (`crate::dock`), which draws its own border around them.

use std::io::{self, Write};

use crossterm::{cursor, queue, style};

use crate::width::{clean, truncate, width};

/// One visual line after soft-wrapping a buffer to `inner_w` cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisualLine {
    /// Byte range `[start..end]` inside `TextBox::text` (excluding any
    /// trailing `\n` or collapsed wrap space).
    pub start: usize,
    pub end: usize,
    /// Byte offset where the next visual line starts (`>= end`).
    pub next: usize,
}

/// Interactive bordered text box state.
///
/// No `Debug`: the text can be a secret, and a derived one would print it.
#[derive(Clone)]
pub(crate) struct TextBox {
    pub title: String,
    pub text: String,
    /// UTF-8 byte offset of the cursor (always on a `char` boundary).
    pub cursor: usize,
    pub multiline: bool,
    pub masked: bool,
    pub max_len: Option<usize>,
    /// Top visible visual line index.
    pub scroll: usize,
    /// Remembered visual column for consecutive Up/Down moves.
    preferred_col: Option<usize>,
    /// Pieces of the text and what is drawn for each (`Dock::stands`). One is a
    /// cluster, like a joined emoji: no place in it is one a cursor can be.
    stands: Vec<(String, String)>,
}

impl TextBox {
    pub fn new(
        title: String,
        initial: String,
        multiline: bool,
        masked: bool,
        max_len: Option<usize>,
    ) -> Self {
        let mut text = initial.replace("\r\n", "\n").replace('\r', "\n");
        if !multiline && !masked {
            text = text.replace('\n', " ");
        }
        if let Some(limit) = max_len {
            if text.chars().count() > limit {
                text = text.chars().take(limit).collect();
            }
        }
        let cursor = text.len();
        Self {
            title,
            text,
            cursor,
            multiline,
            masked,
            max_len,
            scroll: 0,
            preferred_col: None,
            stands: Vec::new(),
        }
    }

    /// Draw each of `stands` as what it stands for, in at most `most` cells:
    /// one wider than a line would run over the border.
    pub fn stand(&mut self, stands: &[(String, String)], most: usize) {
        self.stands = stands
            .iter()
            .filter(|(piece, _)| !piece.is_empty() && !piece.contains('\n'))
            .map(|(piece, seen)| (piece.clone(), truncate(&clean(seen), most)))
            // With nothing to see, the cursor would be on no cell.
            .filter(|(_, seen)| width(seen) > 0)
            .collect();
    }

    /// Put `text` in place of what is from byte `from` to the cursor, and the
    /// cursor after it. Nothing is done if `from` is not a place before it.
    pub fn replace_back(&mut self, from: usize, text: &str) {
        if from <= self.cursor && self.text.is_char_boundary(from) {
            self.text.drain(from..self.cursor);
            self.cursor = from;
            self.insert_str(text);
        }
    }

    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    pub fn insert_char(&mut self, c: char) {
        if c == '\r' {
            return;
        }
        // What is masked is not looked at, so nothing about it is changed: a
        // key that lost its line breaks would be saved, and nobody would see.
        let c = match c {
            '\n' | '\t' if !self.multiline && !self.masked => ' ',
            c => c,
        };
        if c.is_control() && !matches!(c, '\n' | '\t') && !self.masked {
            return;
        }
        if let Some(limit) = self.max_len {
            if self.char_count() >= limit {
                return;
            }
        }
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
        self.preferred_col = None;
    }

    /// A paste. Where `enter` accepts, the line break a copied line ends in is
    /// not part of what was copied: it became a space on the end of a token.
    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let pasted = if self.multiline {
            normalized.as_str()
        } else {
            normalized.trim_end_matches('\n')
        };
        for c in pasted.chars() {
            self.insert_char(c);
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.prev_char_boundary(self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.preferred_col = None;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.text.drain(self.cursor..next);
        self.preferred_col = None;
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let target = self.word_left_pos(self.cursor);
        self.text.drain(target..self.cursor);
        self.cursor = target;
        self.preferred_col = None;
    }

    pub fn clear(&mut self) {
        if self.multiline {
            let line_start = self.line_start(self.cursor);
            self.text.drain(line_start..self.cursor);
            self.cursor = line_start;
        } else {
            self.text.clear();
            self.cursor = 0;
        }
        self.preferred_col = None;
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor = self.prev_char_boundary(self.cursor);
        }
        self.preferred_col = None;
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor = self.next_char_boundary(self.cursor);
        }
        self.preferred_col = None;
    }

    pub fn move_word_left(&mut self) {
        self.cursor = self.word_left_pos(self.cursor);
        self.preferred_col = None;
    }

    pub fn move_word_right(&mut self) {
        self.cursor = self.word_right_pos(self.cursor);
        self.preferred_col = None;
    }

    pub fn move_home(&mut self) {
        self.cursor = self.line_start(self.cursor);
        self.preferred_col = None;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.line_end(self.cursor);
        self.preferred_col = None;
    }

    pub fn move_up(&mut self, inner_w: usize) {
        let lines = self.wrap_lines(inner_w.max(4));
        let (row, col) = self.cursor_visual(&lines);
        let want_col = *self.preferred_col.get_or_insert(col);
        if row > 0 {
            self.cursor = self.byte_at_visual_col(&lines[row - 1], want_col);
        }
    }

    pub fn move_down(&mut self, inner_w: usize) {
        let lines = self.wrap_lines(inner_w.max(4));
        let (row, col) = self.cursor_visual(&lines);
        let want_col = *self.preferred_col.get_or_insert(col);
        if row + 1 < lines.len() {
            self.cursor = self.byte_at_visual_col(&lines[row + 1], want_col);
        }
    }

    /// The line the cursor is on as the text wraps at `inner_w` cells, and how
    /// many lines there are.
    pub fn row_of(&self, inner_w: usize) -> (usize, usize) {
        let lines = self.wrap_lines(inner_w);
        (self.cursor_visual(&lines).0, lines.len())
    }

    /// One character along the line as it is drawn, `right` or left. False,
    /// and nothing moved, at the end of the line that way: where a box that is
    /// walked through with `h` and `l` is left by them.
    pub fn step(&mut self, inner_w: usize, right: bool) -> bool {
        let lines = self.wrap_lines(inner_w);
        let (row, _) = self.cursor_visual(&lines);
        let was = self.cursor;
        if right {
            self.move_right();
        } else {
            self.move_left();
        }
        if self.cursor != was && self.cursor_visual(&lines).0 == row {
            return true;
        }
        self.cursor = was;
        false
    }

    /// To the start of the line as it is drawn, or to its `end`.
    pub fn move_edge(&mut self, inner_w: usize, end: bool) {
        let lines = self.wrap_lines(inner_w);
        let line = &lines[self.cursor_visual(&lines).0];
        self.cursor = if end {
            self.byte_at_visual_col(line, usize::MAX)
        } else {
            line.start
        };
        self.preferred_col = None;
    }

    /// To the first line as the text is drawn, or the `last`, in the column
    /// the cursor is in.
    pub fn move_to_end(&mut self, inner_w: usize, last: bool) {
        let lines = self.wrap_lines(inner_w);
        let (row, col) = self.cursor_visual(&lines);
        let want_col = *self.preferred_col.get_or_insert(col);
        let to = if last { lines.len() - 1 } else { 0 };
        if to != row {
            self.cursor = self.byte_at_visual_col(&lines[to], want_col);
        }
    }

    /// Scroll so that the cursor's line, `row`, is one of the `shown` drawn.
    pub(crate) fn follow(&mut self, row: usize, shown: usize) {
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + shown {
            self.scroll = row + 1 - shown;
        }
    }

    /// One line of the text as it is drawn, and the cells it takes.
    ///
    /// `caret` is given for the line the cursor is on: what to send before the
    /// character it is on and after it. At the end of a line the cursor is on
    /// a space of its own, where there is `room` for one.
    pub(crate) fn drawn(
        &self,
        line: &VisualLine,
        caret: Option<(&str, &str)>,
        room: usize,
    ) -> (String, usize) {
        let mut rendered = String::new();
        let mut used_cells = 0usize;
        let mut drew_cursor = false;
        for (rel, cluster) in self.clusters(&self.text[line.start..line.end]) {
            let text = if self.masked {
                "\u{2022}".into()
            } else {
                self.seen(cluster)
            };
            let abs = line.start + rel;
            match caret {
                Some((on, off)) if (abs..abs + cluster.len()).contains(&self.cursor) => {
                    rendered.push_str(&format!("{on}{text}{off}"));
                    drew_cursor = true;
                }
                _ => rendered.push_str(&text),
            }
            used_cells += self.cells(cluster);
        }
        if let Some((on, off)) = caret.filter(|_| !drew_cursor && used_cells < room) {
            rendered.push_str(&format!("{on} {off}"));
            used_cells += 1;
        }
        (rendered, used_cells)
    }

    /// Where the character before `idx` starts, with whatever is drawn on top
    /// of it: an accent is not a place a cursor can be.
    fn prev_char_boundary(&self, idx: usize) -> usize {
        // From the start of the line, since what an emoji is joined to is only
        // known by what is before it.
        let line = self.line_start(idx);
        match self.clusters(&self.text[line..idx]).last() {
            Some((at, _)) => line + at,
            // The line break before it, or the start of the text.
            None => idx.saturating_sub(1),
        }
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        self.text[idx..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| {
                idx + self.cluster_len(&self.text[idx..], c)
            })
    }

    fn line_start(&self, idx: usize) -> usize {
        self.text[..idx].rfind('\n').map(|p| p + 1).unwrap_or(0)
    }

    fn line_end(&self, idx: usize) -> usize {
        self.text[idx..]
            .find('\n')
            .map(|p| idx + p)
            .unwrap_or(self.text.len())
    }

    fn word_left_pos(&self, idx: usize) -> usize {
        let before = &self.text[..idx];
        let mut chars = before.char_indices().rev().peekable();
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        let mut pos = 0;
        for (i, c) in chars {
            if c.is_whitespace() {
                pos = i + c.len_utf8();
                break;
            }
        }
        pos
    }

    fn word_right_pos(&self, idx: usize) -> usize {
        let after = &self.text[idx..];
        let mut chars = after.char_indices().peekable();
        while let Some(&(_, c)) = chars.peek() {
            if !c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        chars
            .peek()
            .map(|&(i, _)| idx + i)
            .unwrap_or(self.text.len())
    }

    /// Soft-wrap `self.text` into visual lines fitting within `max_w` cells.
    pub(crate) fn wrap_lines(&self, max_w: usize) -> Vec<VisualLine> {
        let max_w = max_w.max(4);
        let mut out = Vec::new();
        let bytes = self.text.as_bytes();
        let len = bytes.len();
        let mut pos = 0usize;

        loop {
            // Find the hard newline ending this paragraph, if any.
            let nl = self.text[pos..].find('\n').map(|o| pos + o);
            let para_end = nl.unwrap_or(len);

            if pos == para_end {
                let next = if nl.is_some() { para_end + 1 } else { para_end };
                out.push(VisualLine {
                    start: pos,
                    end: para_end,
                    next,
                });
            } else {
                let mut line_start = pos;
                while line_start < para_end {
                    let mut cur_w = 0usize;
                    let mut last_space: Option<usize> = None;
                    let mut break_at = para_end;
                    let mut next_start = para_end;

                    for (rel, cluster) in self.clusters(&self.text[line_start..para_end]) {
                        let abs = line_start + rel;
                        let cw = self.cells(cluster);
                        let space = cluster == " " && !self.masked;
                        if cur_w + cw > max_w && abs > line_start {
                            (break_at, next_start) = match last_space {
                                // The space that does not fit is the break.
                                _ if space => (abs, abs + 1),
                                Some(sp) => (sp, sp + 1),
                                None => (abs, abs),
                            };
                            break;
                        }
                        if space {
                            last_space = Some(abs);
                        }
                        cur_w += cw;
                    }

                    // If we consumed to the end of the paragraph and there is a
                    // newline right after, advance `next` past the `\n`.
                    let next = if next_start == para_end && nl.is_some() {
                        para_end + 1
                    } else {
                        next_start
                    };
                    out.push(VisualLine {
                        start: line_start,
                        end: break_at,
                        next,
                    });
                    if next_start >= para_end {
                        break;
                    }
                    line_start = next_start;
                }
            }

            match nl {
                Some(nl_pos) => {
                    pos = nl_pos + 1;
                    // If the text ends with a trailing newline, emit the empty
                    // final line so the cursor can rest on it.
                    if pos == len {
                        out.push(VisualLine {
                            start: pos,
                            end: pos,
                            next: pos,
                        });
                        break;
                    }
                }
                None => break,
            }
        }

        if out.is_empty() {
            out.push(VisualLine {
                start: 0,
                end: 0,
                next: 0,
            });
        }
        out
    }

    /// Return `(visual_row, visual_col_cells)` for `self.cursor`.
    ///
    /// On a line cut in the middle of a word, the end of one line and the start
    /// of the next are the same byte, and it is the START of the next. Read as
    /// the end of the first, `j` from column 0 never got past such a line.
    pub(crate) fn cursor_visual(&self, lines: &[VisualLine]) -> (usize, usize) {
        self.visual_of(self.cursor, lines)
    }

    /// `cursor_visual` for any place in the text, `at`.
    pub(crate) fn visual_of(&self, at: usize, lines: &[VisualLine]) -> (usize, usize) {
        let last = lines.len() - 1;
        let row = lines.iter().position(|line| at < line.next).unwrap_or(last);
        let line = &lines[row];
        // On the space a line was broken at, the cursor is at the line's end.
        let end = at.clamp(line.start, line.end);
        (row, self.cells_of(&self.text[line.start..end]))
    }

    fn byte_at_visual_col(&self, line: &VisualLine, target_col: usize) -> usize {
        let mut col = 0usize;
        for (rel, cluster) in self.clusters(&self.text[line.start..line.end]) {
            let cw = self.cells(cluster);
            if col + cw > target_col {
                return line.start + rel;
            }
            col += cw;
        }
        // The end of a line cut in a word is the next line's start.
        if line.next == line.end && line.end < self.text.len() {
            return self.prev_char_boundary(line.end).max(line.start);
        }
        line.end
    }

    /// Cells one cluster takes as this box draws it.
    fn cells(&self, cluster: &str) -> usize {
        if self.masked {
            1
        } else {
            width(&self.seen(cluster))
        }
    }

    fn cells_of(&self, s: &str) -> usize {
        self.clusters(s).map(|(_, c)| self.cells(c)).sum()
    }

    /// `s` a character at a time, each with what is drawn on top of it, and
    /// each piece that is drawn as something else (`stand`) as one. Every
    /// measurement in here goes by these, so the cursor, the wrapping and the
    /// border cannot disagree about where a character is.
    fn clusters<'a>(&'a self, s: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
        let mut at = 0;
        std::iter::from_fn(move || {
            let rest = &s[at..];
            let len = self.cluster_len(rest, rest.chars().next()?);
            let found = (at, &rest[..len]);
            at += len;
            Some(found)
        })
    }

    /// Bytes of the cluster `s` starts with, whose first character is `c`.
    fn cluster_len(&self, s: &str, c: char) -> usize {
        let mut pieces = self.stands.iter().map(|(piece, _)| piece);
        match pieces.find(|piece| s.starts_with(piece.as_str())) {
            Some(piece) if !self.masked => piece.len(),
            _ => cluster_len(s, c),
        }
    }

    /// One cluster as it is drawn: what it stands for, or itself made safe.
    fn seen(&self, cluster: &str) -> String {
        let mut stands = self.stands.iter();
        match stands.find(|(piece, _)| piece == cluster) {
            Some((_, seen)) => seen.clone(),
            None => shown(cluster),
        }
    }

    /// Inner text width in cells given total terminal `cols`.
    pub(crate) fn inner_width(cols: u16) -> usize {
        let box_w = cols.saturating_sub(4).clamp(24, 78);
        // 1 border + 1 padding on each side, plus 1 cell room for end-of-line cursor.
        box_w.saturating_sub(5).max(16) as usize
    }

    /// Draw the centered bordered modal over the current screen buffer.
    pub(crate) fn draw(&mut self, out: &mut impl Write, cols: u16, rows: u16) -> io::Result<()> {
        if cols < 24 || rows < 8 {
            return Ok(());
        }
        let box_w = cols.saturating_sub(4).clamp(24, 78) as usize;
        let inner_w = Self::inner_width(cols);
        let vis_lines = if self.multiline {
            rows.saturating_sub(8).clamp(5, 14) as usize
        } else {
            rows.saturating_sub(8).clamp(3, 6) as usize
        }
        .min(rows as usize - 4);
        let box_h = vis_lines + 4; // top border + pad + content + pad + bottom border

        let x0 = (cols as usize).saturating_sub(box_w) / 2;
        let y0 = (rows as usize).saturating_sub(box_h) / 2;

        let lines = self.wrap_lines(inner_w);
        let (cur_row, _) = self.cursor_visual(&lines);
        self.follow(cur_row, vis_lines);

        const BG: &str = "\x1b[48;5;235m";
        const BORDER: &str = "\x1b[38;5;110m";
        const TITLE: &str = "\x1b[1;38;5;255m";
        const TEXT: &str = "\x1b[38;5;252m";
        const HINT: &str = "\x1b[38;5;245m";
        const OFF: &str = "\x1b[0m";

        // ── Top border with title & optional char counter ──
        let count_str = match self.max_len {
            Some(max) => {
                let n = self.char_count();
                let col = if n >= max {
                    "\x1b[38;5;203m"
                } else if n * 10 >= max * 9 {
                    "\x1b[38;5;214m"
                } else {
                    HINT
                };
                Some((format!(" {n}/{max} "), col))
            }
            None if self.masked => {
                // The one thing said about what is hidden: how much of it there
                // is, which is how a paste cut short is noticed.
                let n = self.char_count();
                let lines = self.text.lines().count();
                let label = match (n, lines) {
                    (0, _) => " hidden ".into(),
                    (_, 2..) => format!(" {n} chars, {lines} lines "),
                    _ => format!(" {n} chars "),
                };
                Some((label, HINT))
            }
            None => None,
        };
        // In a box too narrow for both, the title is the one that has to be read.
        let count_str = count_str.filter(|(s, _)| width(s) + 12 <= box_w);
        let count_w = count_str.as_ref().map(|(s, _)| width(s)).unwrap_or(0);
        // Corners, the dash after the first, and one before the count.
        let room = box_w.saturating_sub(count_w + 6);
        let title_str = format!(" {} ", truncate(&clean(&self.title), room));
        let title_w = width(&title_str);
        let dashes = box_w.saturating_sub(3 + title_w + count_w).max(1);
        queue!(out, cursor::MoveTo(x0 as u16, y0 as u16))?;
        if let Some((cs, ccol)) = count_str {
            queue!(
                out,
                style::Print(format!(
                    "{BG}{BORDER}\u{256d}\u{2500}{TITLE}{title_str}{BORDER}{}{ccol}{cs}{BORDER}\u{2500}\u{256e}{OFF}",
                    "\u{2500}".repeat(dashes.saturating_sub(1))
                ))
            )?;
        } else {
            queue!(
                out,
                style::Print(format!(
                    "{BG}{BORDER}\u{256d}\u{2500}{TITLE}{title_str}{BORDER}{}\u{256e}{OFF}",
                    "\u{2500}".repeat(dashes)
                ))
            )?;
        }

        // ── Top inner padding row ──
        let blank_inner = " ".repeat(box_w.saturating_sub(2));
        queue!(
            out,
            cursor::MoveTo(x0 as u16, (y0 + 1) as u16),
            style::Print(format!("{BG}{BORDER}\u{2502}{blank_inner}\u{2502}{OFF}"))
        )?;

        // ── Content rows ──
        let content_cells = box_w.saturating_sub(4);
        for row_idx in 0..vis_lines {
            let y = (y0 + 2 + row_idx) as u16;
            let line_idx = self.scroll + row_idx;
            let (rendered, used_cells) = match lines.get(line_idx) {
                Some(vl) => {
                    let caret = (line_idx == cur_row).then_some(BLOCK);
                    self.drawn(vl, caret, content_cells)
                }
                None => Default::default(),
            };
            let pad = content_cells.saturating_sub(used_cells);
            queue!(
                out,
                cursor::MoveTo(x0 as u16, y),
                style::Print(format!(
                    "{BG}{BORDER}\u{2502} {TEXT}{rendered}{} {BORDER}\u{2502}{OFF}",
                    " ".repeat(pad)
                ))
            )?;
        }

        // ── Bottom inner padding row ──
        queue!(
            out,
            cursor::MoveTo(x0 as u16, (y0 + 2 + vis_lines) as u16),
            style::Print(format!("{BG}{BORDER}\u{2502}{blank_inner}\u{2502}{OFF}"))
        )?;

        // ── Bottom border with keybinding hint ──
        let hint = if self.multiline {
            " ctrl-s save \u{b7} enter newline \u{b7} esc cancel "
        } else {
            " enter save \u{b7} ctrl-u clear \u{b7} esc cancel "
        };
        let hint = truncate(hint, box_w.saturating_sub(4));
        let hint_w = width(&hint);
        let b_dashes = box_w.saturating_sub(3 + hint_w).max(1);
        queue!(
            out,
            cursor::MoveTo(x0 as u16, (y0 + 3 + vis_lines) as u16),
            style::Print(format!(
                "{BG}{BORDER}\u{2570}\u{2500}{HINT}{hint}{BORDER}{}\u{256f}{OFF}",
                "\u{2500}".repeat(b_dashes)
            ))
        )?;
        Ok(())
    }
}

/// The cursor of a box that is being typed in: the cell it is on, reversed.
pub(crate) const BLOCK: (&str, &str) = ("\x1b[7m", "\x1b[27m");

/// Is `c` drawn on the character before it, with no cell of its own?
fn joins(c: char) -> bool {
    crate::width::char_width(c) == 0
}

/// Bytes of `c`, which `s` starts with, and of everything drawn on top of it.
fn cluster_len(s: &str, c: char) -> usize {
    let first = c.len_utf8();
    if c == '\n' {
        return first;
    }
    let mut before = c;
    for (i, c) in s[first..].char_indices() {
        if !crate::width::joined(c, Some(before)) {
            return first + i;
        }
        before = c;
    }
    s.len()
}

/// One cluster as it is drawn, which is never what it is sent to the terminal
/// to DO. What is being edited can be a stranger's, a pull request's body, and
/// has to be saved as it was: so it is the drawing that is made safe, one
/// visible cell for each control character, and the text is left alone.
fn shown(cluster: &str) -> String {
    let mut out = String::with_capacity(cluster.len());
    for c in cluster.chars() {
        match c {
            '\t' => out.push(' '),
            '\0'..='\x1f' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('?')),
            c if c.is_control() => out.push('\u{fffd}'),
            // Nothing before it to be drawn on.
            c if out.is_empty() && joins(c) => out.extend(['\u{25cc}', c]),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_movement_and_editing_handle_middle_of_string_and_utf8() {
        let mut tb = TextBox::new("Edit".into(), "hello world".into(), false, false, None);
        assert_eq!(tb.cursor, 11);
        tb.move_word_left();
        assert_eq!(tb.cursor, 6);
        tb.insert_str("crisp ");
        assert_eq!(tb.text, "hello crisp world");
        tb.move_home();
        assert_eq!(tb.cursor, 0);
        tb.insert_char('🚀');
        tb.insert_char(' ');
        assert_eq!(tb.text, "🚀 hello crisp world");
        tb.move_left();
        tb.backspace();
        assert_eq!(tb.text, " hello crisp world");
        tb.delete();
        assert_eq!(tb.text, "hello crisp world");
        tb.move_end();
        tb.delete_word_back();
        assert_eq!(tb.text, "hello crisp ");
    }

    #[test]
    fn soft_wrap_and_vertical_motion_navigate_wrapped_description() {
        let mut tb = TextBox::new(
            "Edit description".into(),
            "Keeps the light on: beam, horn and tide control for small harbors".into(),
            false,
            false,
            Some(350),
        );
        let lines = tb.wrap_lines(24);
        assert!(lines.len() >= 3, "{lines:?}");
        let (bottom_row, _) = tb.cursor_visual(&lines);
        assert_eq!(bottom_row, lines.len() - 1);
        tb.move_up(24);
        let (mid_row, _) = tb.cursor_visual(&lines);
        assert_eq!(mid_row, bottom_row - 1);
        tb.move_down(24);
        let (back_row, _) = tb.cursor_visual(&lines);
        assert_eq!(back_row, bottom_row);
    }

    #[test]
    fn max_len_caps_typed_and_pasted_characters() {
        let mut tb = TextBox::new("Desc".into(), "abc".into(), false, false, Some(5));
        tb.insert_str("defgh");
        assert_eq!(tb.text, "abcde");
        tb.insert_char('z');
        assert_eq!(tb.text, "abcde");
    }

    #[test]
    fn multiline_preserves_newlines_while_single_line_flattens_them() {
        let mut single = TextBox::new("Desc".into(), "a\nb".into(), false, false, None);
        assert_eq!(single.text, "a b");
        single.insert_str("\nc");
        assert_eq!(single.text, "a b c");

        let mut multi = TextBox::new("Body".into(), "line1\nline2".into(), true, false, None);
        assert_eq!(multi.text, "line1\nline2");
        multi.insert_char('\n');
        multi.insert_str("line3");
        let lines = multi.wrap_lines(40);
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn draw_renders_border_title_counter_and_cursor() {
        let mut tb = TextBox::new(
            "Edit description".into(),
            "hello".into(),
            false,
            false,
            Some(350),
        );
        let mut out = Vec::new();
        tb.draw(&mut out, 80, 24).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("Edit description"));
        assert!(s.contains("5/350"));
        assert!(s.contains("hello"));
        assert!(s.contains("\x1b[7m"));
        assert!(s.contains("enter save"));
    }

    #[test]
    fn masked_mode_hides_characters_with_bullets() {
        let mut tb = TextBox::new("Secret value".into(), String::new(), false, true, None);
        tb.insert_str("super-secret-token");
        let mut out = Vec::new();
        tb.draw(&mut out, 80, 24).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains("super-secret-token"));
        assert!(s.contains("18 chars"));
        assert!(s.contains("\u{2022}\u{2022}\u{2022}"));
    }

    fn drawn_of(tb: &mut TextBox) -> String {
        let mut out = Vec::new();
        tb.draw(&mut out, 80, 24).unwrap();
        String::from_utf8(out).unwrap()
    }
    #[test]
    fn untrusted_initial_text_cannot_drive_the_terminal() {
        let mut tb = TextBox::new(
            "Body".into(),
            "hi\x1b]52;c;aGk=\x07\x1b[2J".into(),
            true,
            false,
            None,
        );
        let s = drawn_of(&mut tb);
        assert!(!s.contains("\x1b]52;"), "OSC 52 reached the terminal");
        assert!(!s.contains("\x1b[2J"), "clear reached the terminal");
    }
    #[test]
    fn tab_in_initial_is_not_sent_raw() {
        let mut tb = TextBox::new("Body".into(), "\tcode".into(), true, false, None);
        assert!(!drawn_of(&mut tb).contains('\t'), "raw tab drawn");
    }
    #[test]
    fn pasted_secret_with_trailing_newline_is_the_secret() {
        let mut tb = TextBox::new("Value".into(), String::new(), false, true, None);
        tb.insert_str("ghp_token\n");
        assert_eq!(tb.text, "ghp_token");
    }
    #[test]
    fn pasted_pem_keeps_its_lines() {
        let mut tb = TextBox::new("Value".into(), String::new(), false, true, None);
        let pem = "-----BEGIN KEY-----\nabc\ndef\n-----END KEY-----";
        tb.insert_str(pem);
        assert_eq!(tb.text, pem);
    }
    #[test]
    fn down_from_column_zero_gets_past_a_hard_wrapped_line() {
        let mut tb = TextBox::new("Body".into(), "x".repeat(100), true, false, None);
        tb.move_home();
        for _ in 0..9 {
            tb.move_down(20);
        }
        let lines = tb.wrap_lines(20);
        assert_eq!(
            tb.cursor_visual(&lines).0,
            lines.len() - 1,
            "cursor byte {}",
            tb.cursor
        );
    }
    #[test]
    fn a_word_that_fills_the_line_leaves_no_blank_line() {
        let tb = TextBox::new("B".into(), "abcdefgh ijklmnop".into(), true, false, None);
        let l = tb.wrap_lines(8);
        let t: Vec<&str> = l.iter().map(|v| &tb.text[v.start..v.end]).collect();
        assert_eq!(t, ["abcdefgh", "ijklmnop"]);
    }
    /// The cells of each row the box drew, by what the terminal is sent.
    fn row_cells(drawn: &str) -> Vec<usize> {
        drawn
            .split("\x1b[0m")
            .filter_map(|row| row.split_once('H'))
            .map(|(_, row)| width(row))
            .collect()
    }

    #[test]
    fn combining_and_zwj_keep_the_border_straight() {
        for text in [
            "e\u{301}x",
            "\u{301}x",
            "\u{1f468}\u{200d}\u{1f469}",
            "\u{4e2d}",
        ] {
            let mut tb = TextBox::new("B".into(), text.into(), false, false, None);
            let cells = row_cells(&drawn_of(&mut tb));
            assert!(cells.len() > 4, "{cells:?}");
            assert!(cells.iter().all(|w| *w == cells[0]), "{text:?} {cells:?}");
        }
    }

    #[test]
    fn an_accent_is_moved_over_and_deleted_with_its_letter() {
        let mut tb = TextBox::new("B".into(), "ae\u{301}b".into(), false, false, None);
        tb.move_left();
        tb.move_left();
        assert_eq!(tb.cursor, 1);
        tb.move_right();
        tb.backspace();
        assert_eq!(tb.text, "ab");
    }

    #[test]
    fn a_joined_emoji_is_moved_over_and_deleted_whole() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        for emoji in [
            family,
            "\u{1f44b}\u{1f3fd}",
            "\u{1f937}\u{200d}\u{2640}\u{fe0f}",
        ] {
            let text = format!("a{emoji}b");
            let mut tb = TextBox::new("B".into(), text, false, false, None);
            tb.move_left();
            tb.move_left();
            assert_eq!(tb.cursor, 1, "{emoji}");
            tb.move_right();
            tb.backspace();
            assert_eq!(tb.text, "ab", "{emoji}");
        }
    }

    #[test]
    fn up_and_down_visit_every_line_of_one_long_word() {
        let mut tb = TextBox::new("B".into(), "x".repeat(100), true, false, None);
        for want in (0..4).rev() {
            tb.move_up(20);
            assert_eq!(tb.cursor_visual(&tb.wrap_lines(20)).0, want);
        }
        for want in 1..5 {
            tb.move_down(20);
            assert_eq!(tb.cursor_visual(&tb.wrap_lines(20)).0, want);
        }
    }

    #[test]
    fn a_long_title_is_cut_to_the_box() {
        let mut tb = TextBox::new("n".repeat(200), "x".into(), false, false, Some(350));
        let cells = row_cells(&drawn_of(&mut tb));
        assert!(cells.iter().all(|w| *w == cells[0]), "{cells:?}");
    }

    /// Any editing, at any size: no panic, a straight border, one cursor, and
    /// nothing sent but this box's own escapes.
    #[test]
    fn random_editing_never_panics() {
        let alphabet = [
            'a',
            ' ',
            '\n',
            '\t',
            '\u{1f680}',
            '\u{e9}',
            '\u{301}',
            '\u{200d}',
            '\u{fe0f}',
            '\u{1f3fd}',
            '\u{270c}',
            '\u{2640}',
            '-',
        ];
        let mut seed: u64 = 7;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for round in 0..200 {
            let cap = (round % 5 == 0).then_some(30);
            let mut tb = TextBox::new(
                "F".into(),
                String::new(),
                round % 2 == 0,
                round % 3 == 0,
                cap,
            );
            for _ in 0..200 {
                let w = 4 + next() % 30;
                match next() % 16 {
                    0..=5 => tb.insert_char(alphabet[next() % alphabet.len()]),
                    6 => tb.backspace(),
                    7 => tb.delete(),
                    8 => tb.delete_word_back(),
                    9 => tb.move_left(),
                    10 => tb.move_right(),
                    11 => tb.move_word_left(),
                    12 => tb.move_word_right(),
                    13 => tb.move_up(w),
                    14 => tb.move_down(w),
                    _ => tb.move_home(),
                }
                assert!(tb.text.is_char_boundary(tb.cursor));
                let mut out = Vec::new();
                tb.draw(&mut out, (next() % 120) as u16, (next() % 40) as u16)
                    .unwrap();
                let drawn = String::from_utf8(out).unwrap();
                let cells = row_cells(&drawn);
                assert!(
                    cells.iter().all(|w| *w == cells[0]),
                    "{:?} {cells:?}",
                    tb.text
                );
                if !drawn.is_empty() {
                    assert_eq!(drawn.matches("\x1b[7m").count(), 1, "{:?}", tb.text);
                }
            }
        }
    }
}
