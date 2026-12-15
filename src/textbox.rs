//! A centered, bordered in-TUI text editor modal with full cursor motion and
//! soft wrapping.
//!
//! Replaces cramped single-line footer prompts for longer text such as
//! repository descriptions, PR titles/bodies, and comments — without ever
//! detaching out of the TUI to an external shell prompt.

use std::io::{self, Write};

use crossterm::{cursor, queue, style};

use crate::width::width;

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
#[derive(Debug, Clone)]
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
}

impl TextBox {
    pub fn new(
        title: String,
        initial: String,
        multiline: bool,
        masked: bool,
        max_len: Option<usize>,
    ) -> Self {
        let mut clean = if multiline {
            initial.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            initial.replace("\r\n", " ").replace(['\r', '\n'], " ")
        };
        if let Some(limit) = max_len {
            if clean.chars().count() > limit {
                clean = clean.chars().take(limit).collect();
            }
        }
        let cursor = clean.len();
        Self {
            title,
            text: clean,
            cursor,
            multiline,
            masked,
            max_len,
            scroll: 0,
            preferred_col: None,
        }
    }

    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    pub fn insert_char(&mut self, c: char) {
        if c == '\r' {
            return;
        }
        let c = if c == '\n' && !self.multiline { ' ' } else { c };
        if c.is_control() && c != '\n' {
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

    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        for c in normalized.chars() {
            if c == '\n' && !self.multiline {
                self.insert_char(' ');
            } else if c == '\n' || !c.is_control() {
                self.insert_char(c);
            }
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

    fn prev_char_boundary(&self, idx: usize) -> usize {
        self.text[..idx]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        self.text[idx..]
            .chars()
            .next()
            .map(|c| idx + c.len_utf8())
            .unwrap_or(self.text.len())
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
                    let mut last_space: Option<(usize, usize)> = None;
                    let mut break_at = para_end;
                    let mut next_start = para_end;

                    for (rel, ch) in self.text[line_start..para_end].char_indices() {
                        let abs = line_start + rel;
                        let cw = if self.masked { 1 } else { char_width(ch) };
                        if cur_w + cw > max_w && abs > line_start {
                            if let Some((sp_start, sp_after)) = last_space {
                                break_at = sp_start;
                                next_start = sp_after;
                            } else {
                                break_at = abs;
                                next_start = abs;
                            }
                            break;
                        }
                        if ch == ' ' && !self.masked {
                            last_space = Some((abs, abs + 1));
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
    pub(crate) fn cursor_visual(&self, lines: &[VisualLine]) -> (usize, usize) {
        for (i, line) in lines.iter().enumerate() {
            let is_last = i + 1 == lines.len();
            if self.cursor >= line.start
                && (self.cursor <= line.end || (is_last && self.cursor <= line.next))
            {
                let end = self.cursor.min(line.end);
                let col = if self.masked {
                    self.text[line.start..end].chars().count()
                } else {
                    width(&self.text[line.start..end])
                };
                return (i, col);
            }
            // Cursor sitting on a collapsed wrap space belongs at the end of
            // this line.
            if self.cursor > line.end && self.cursor < line.next {
                let col = if self.masked {
                    self.text[line.start..line.end].chars().count()
                } else {
                    width(&self.text[line.start..line.end])
                };
                return (i, col);
            }
        }
        let last = lines.len() - 1;
        let col = if self.masked {
            self.text[lines[last].start..lines[last].end]
                .chars()
                .count()
        } else {
            width(&self.text[lines[last].start..lines[last].end])
        };
        (last, col)
    }

    fn byte_at_visual_col(&self, line: &VisualLine, target_col: usize) -> usize {
        let mut col = 0usize;
        for (rel, ch) in self.text[line.start..line.end].char_indices() {
            let cw = char_width(ch);
            if col + cw > target_col {
                return line.start + rel;
            }
            col += cw;
        }
        line.end
    }

    /// Inner text width in cells given total terminal `cols`.
    pub(crate) fn inner_width(cols: u16) -> usize {
        let box_w = cols.saturating_sub(4).clamp(24, 78);
        // 1 border + 1 padding on each side, plus 1 cell room for end-of-line cursor.
        box_w.saturating_sub(5).max(16) as usize
    }

    /// Draw the centered bordered modal over the current screen buffer.
    pub(crate) fn draw(&mut self, out: &mut impl Write, cols: u16, rows: u16) -> io::Result<()> {
        if cols < 20 || rows < 8 {
            return Ok(());
        }
        let box_w = cols.saturating_sub(4).clamp(24, 78) as usize;
        let inner_w = Self::inner_width(cols);
        let vis_lines = if self.multiline {
            rows.saturating_sub(8).clamp(5, 14) as usize
        } else {
            rows.saturating_sub(8).clamp(3, 6) as usize
        };
        let box_h = vis_lines + 4; // top border + pad + content + pad + bottom border

        let x0 = (cols as usize).saturating_sub(box_w) / 2;
        let y0 = (rows as usize).saturating_sub(box_h) / 2;

        let lines = self.wrap_lines(inner_w);
        let (cur_row, cur_col) = self.cursor_visual(&lines);
        if cur_row < self.scroll {
            self.scroll = cur_row;
        } else if cur_row >= self.scroll + vis_lines {
            self.scroll = cur_row + 1 - vis_lines;
        }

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
                let n = self.char_count();
                let label = if n == 0 {
                    " hidden ".into()
                } else {
                    format!(" {n} chars ")
                };
                Some((label, HINT))
            }
            None => None,
        };
        let title_str = format!(" {} ", self.title);
        let title_w = width(&title_str);
        let count_w = count_str.as_ref().map(|(s, _)| width(s)).unwrap_or(0);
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
            let mut rendered = String::new();
            let mut used_cells = 0usize;

            if let Some(vl) = lines.get(line_idx) {
                let slice = &self.text[vl.start..vl.end];
                if line_idx == cur_row {
                    // Render up to cursor, inverted cursor cell, then rest of line.
                    let mut drew_cursor = false;
                    let mut col = 0usize;
                    for ch in slice.chars() {
                        let shown = if self.masked { '\u{2022}' } else { ch };
                        let cw = if self.masked { 1 } else { char_width(ch) };
                        if !drew_cursor && col == cur_col {
                            rendered.push_str(&format!("\x1b[7m{shown}\x1b[27m"));
                            drew_cursor = true;
                        } else {
                            rendered.push(shown);
                        }
                        col += cw;
                    }
                    used_cells = col;
                    if !drew_cursor && used_cells < content_cells {
                        rendered.push_str("\x1b[7m \x1b[27m");
                        used_cells += 1;
                    }
                } else if self.masked {
                    let count = slice.chars().count();
                    rendered.push_str(&"\u{2022}".repeat(count));
                    used_cells = count;
                } else {
                    rendered.push_str(slice);
                    used_cells = width(slice);
                }
            }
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
        let hint_w = width(hint);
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

fn char_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    width(c.encode_utf8(&mut buf)).max(1)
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
}
