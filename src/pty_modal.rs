//! An interactive program (such as `nvim` or `oil.nvim`) running on its own PTY
//! inside a centered, bordered modal overlay over the TUI.
//!
//! Used by `Flow::EditPty` so screens can embed the user's real Neovim (config,
//! plugins, vim modes, `:wq`) visually over the live screen without leaving the
//! alternate screen or losing context behind it.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::fd::RawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use crossterm::{cursor, queue, style};

use crate::width::width;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    fg: Color,
    bg: Color,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    reverse: bool,
}

impl Style {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn emit_sgr(self, out: &mut String, force_reverse: bool) {
        out.push_str("\x1b[0");
        if self.bold {
            out.push_str(";1");
        }
        if self.dim {
            out.push_str(";2");
        }
        if self.italic {
            out.push_str(";3");
        }
        if self.underline {
            out.push_str(";4");
        }
        if self.reverse ^ force_reverse {
            out.push_str(";7");
        }
        match self.fg {
            Color::Default => {}
            Color::Indexed(n) => {
                out.push_str(&format!(";38;5;{n}"));
            }
            Color::Rgb(r, g, b) => {
                out.push_str(&format!(";38;2;{r};{g};{b}"));
            }
        }
        match self.bg {
            Color::Default => {}
            Color::Indexed(n) => {
                out.push_str(&format!(";48;5;{n}"));
            }
            Color::Rgb(r, g, b) => {
                out.push_str(&format!(";48;2;{r};{g};{b}"));
            }
        }
        out.push('m');
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    wide_cont: bool,
    style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            wide_cont: false,
            style: Style::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseState {
    Ground,
    Escape,
    EscIntermediate,
    Csi,
    Osc,
    OscEsc,
    StringSkip,
    StringSkipEsc,
}

struct AltBackup {
    cells: Vec<Cell>,
    cx: usize,
    cy: usize,
    style: Style,
}

/// Minimal pure-Rust VT100/xterm screen grid capable of hosting Neovim cleanly.
pub(crate) struct VtScreen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    alt: Option<AltBackup>,
    cx: usize,
    cy: usize,
    saved: (usize, usize),
    scroll_top: usize,
    scroll_bot: usize,
    pending_wrap: bool,
    cursor_visible: bool,
    bracketed_paste: bool,
    app_cursor: bool,
    style: Style,
    state: ParseState,
    csi_buf: Vec<u8>,
    utf8_buf: Vec<u8>,
    utf8_need: usize,
    pub replies: Vec<u8>,
}

impl VtScreen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = (cols as usize).max(1);
        let rows = (rows as usize).max(1);
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            alt: None,
            cx: 0,
            cy: 0,
            saved: (0, 0),
            scroll_top: 0,
            scroll_bot: rows - 1,
            pending_wrap: false,
            cursor_visible: true,
            bracketed_paste: false,
            app_cursor: false,
            style: Style::default(),
            state: ParseState::Ground,
            csi_buf: Vec::new(),
            utf8_buf: Vec::new(),
            utf8_need: 0,
            replies: Vec::new(),
        }
    }

    pub fn resize(&mut self, new_cols: u16, new_rows: u16) {
        let nc = (new_cols as usize).max(1);
        let nr = (new_rows as usize).max(1);
        if nc == self.cols && nr == self.rows {
            return;
        }
        let mut next = vec![Cell::default(); nc * nr];
        let copy_r = self.rows.min(nr);
        let copy_c = self.cols.min(nc);
        for r in 0..copy_r {
            for c in 0..copy_c {
                next[r * nc + c] = self.cells[r * self.cols + c];
            }
        }
        self.cols = nc;
        self.rows = nr;
        self.cells = next;
        self.cx = self.cx.min(nc - 1);
        self.cy = self.cy.min(nr - 1);
        self.scroll_top = 0;
        self.scroll_bot = nr - 1;
        self.pending_wrap = false;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.feed_byte(b);
        }
    }

    fn feed_byte(&mut self, b: u8) {
        if self.utf8_need > 0 && self.state == ParseState::Ground {
            if (b & 0xc0) == 0x80 {
                self.utf8_buf.push(b);
                self.utf8_need -= 1;
                if self.utf8_need == 0 {
                    let bytes = std::mem::take(&mut self.utf8_buf);
                    if let Ok(s) = std::str::from_utf8(&bytes) {
                        for ch in s.chars() {
                            self.put_char(ch);
                        }
                    }
                }
                return;
            } else {
                self.utf8_buf.clear();
                self.utf8_need = 0;
            }
        }

        match self.state {
            ParseState::Ground => match b {
                0x1b => self.state = ParseState::Escape,
                b'\r' => {
                    self.cx = 0;
                    self.pending_wrap = false;
                }
                b'\n' | 0x0b | 0x0c => {
                    self.pending_wrap = false;
                    self.linefeed();
                }
                0x08 => {
                    self.pending_wrap = false;
                    self.cx = self.cx.saturating_sub(1);
                }
                b'\t' => {
                    self.pending_wrap = false;
                    let next = ((self.cx / 8) + 1) * 8;
                    self.cx = next.min(self.cols - 1);
                }
                0x07 | 0x00..=0x06 | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f => {}
                0x20..=0x7e => self.put_char(b as char),
                0xc0..=0xdf => {
                    self.utf8_buf.clear();
                    self.utf8_buf.push(b);
                    self.utf8_need = 1;
                }
                0xe0..=0xef => {
                    self.utf8_buf.clear();
                    self.utf8_buf.push(b);
                    self.utf8_need = 2;
                }
                0xf0..=0xf7 => {
                    self.utf8_buf.clear();
                    self.utf8_buf.push(b);
                    self.utf8_need = 3;
                }
                _ => {}
            },
            ParseState::Escape => match b {
                b'[' => {
                    self.csi_buf.clear();
                    self.state = ParseState::Csi;
                }
                b']' => {
                    self.csi_buf.clear();
                    self.state = ParseState::Osc;
                }
                b'P' | b'_' | b'^' | b'X' => self.state = ParseState::StringSkip,
                b'(' | b')' | b'*' | b'+' | b'#' | b' ' => {
                    self.state = ParseState::EscIntermediate;
                }
                b'M' => {
                    self.pending_wrap = false;
                    self.reverse_index();
                    self.state = ParseState::Ground;
                }
                b'D' => {
                    self.pending_wrap = false;
                    self.linefeed();
                    self.state = ParseState::Ground;
                }
                b'E' => {
                    self.cx = 0;
                    self.pending_wrap = false;
                    self.linefeed();
                    self.state = ParseState::Ground;
                }
                b'7' => {
                    self.saved = (self.cx, self.cy);
                    self.state = ParseState::Ground;
                }
                b'8' => {
                    self.cx = self.saved.0.min(self.cols - 1);
                    self.cy = self.saved.1.min(self.rows - 1);
                    self.pending_wrap = false;
                    self.state = ParseState::Ground;
                }
                b'c' => {
                    let (cols, rows) = (self.cols as u16, self.rows as u16);
                    *self = Self::new(cols, rows);
                }
                _ => self.state = ParseState::Ground,
            },
            ParseState::EscIntermediate => {
                // Consume one final byte (e.g. `ESC ( B`) and return to ground.
                if (0x30..=0x7e).contains(&b) {
                    self.state = ParseState::Ground;
                }
            }
            ParseState::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    let seq = std::mem::take(&mut self.csi_buf);
                    self.handle_csi(&seq, b);
                    self.state = ParseState::Ground;
                } else if b == 0x1b {
                    self.csi_buf.clear();
                    self.state = ParseState::Escape;
                } else if self.csi_buf.len() < 128 {
                    self.csi_buf.push(b);
                }
            }
            ParseState::Osc => match b {
                0x07 => {
                    self.asked();
                    self.state = ParseState::Ground;
                }
                0x1b => self.state = ParseState::OscEsc,
                _ if self.csi_buf.len() < 128 => self.csi_buf.push(b),
                _ => {}
            },
            ParseState::OscEsc => {
                self.state = if b == b'\\' {
                    self.asked();
                    ParseState::Ground
                } else {
                    ParseState::Osc
                };
            }
            ParseState::StringSkip => {
                if b == 0x1b {
                    self.state = ParseState::StringSkipEsc;
                }
            }
            ParseState::StringSkipEsc => {
                self.state = if b == b'\\' {
                    ParseState::Ground
                } else {
                    ParseState::StringSkip
                };
            }
        }
    }

    fn blank_cell(&self) -> Cell {
        Cell {
            ch: ' ',
            wide_cont: false,
            style: Style {
                bg: self.style.bg,
                ..Style::default()
            },
        }
    }

    fn put_char(&mut self, ch: char) {
        let mut s = [0u8; 4];
        let cw = width(ch.encode_utf8(&mut s));
        if cw == 0 {
            return;
        }
        if self.pending_wrap {
            self.cx = 0;
            self.linefeed();
            self.pending_wrap = false;
        }
        if cw == 2 && self.cx + 1 >= self.cols {
            let idx = self.cy * self.cols + self.cx;
            self.cells[idx] = self.blank_cell();
            self.cx = 0;
            self.linefeed();
        }
        let idx = self.cy * self.cols + self.cx;
        self.cells[idx] = Cell {
            ch,
            wide_cont: false,
            style: self.style,
        };
        if cw == 2 && self.cx + 1 < self.cols {
            self.cells[idx + 1] = Cell {
                ch: ' ',
                wide_cont: true,
                style: self.style,
            };
        }
        if self.cx + cw >= self.cols {
            self.cx = self.cols - 1;
            self.pending_wrap = true;
        } else {
            self.cx += cw;
        }
    }

    fn linefeed(&mut self) {
        if self.cy == self.scroll_bot {
            self.scroll_up(1);
        } else if self.cy + 1 < self.rows {
            self.cy += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.cy == self.scroll_top {
            self.scroll_down(1);
        } else {
            self.cy = self.cy.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, n: usize) {
        let top = self.scroll_top;
        let bot = self.scroll_bot;
        let height = bot.saturating_sub(top) + 1;
        let n = n.min(height);
        let blank = self.blank_cell();
        for r in top..=bot - n {
            let dst = r * self.cols;
            let src = (r + n) * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in (bot + 1 - n)..=bot {
            let start = r * self.cols;
            self.cells[start..start + self.cols].fill(blank);
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let top = self.scroll_top;
        let bot = self.scroll_bot;
        let height = bot.saturating_sub(top) + 1;
        let n = n.min(height);
        let blank = self.blank_cell();
        for r in (top + n..=bot).rev() {
            let dst = r * self.cols;
            let src = (r - n) * self.cols;
            self.cells.copy_within(src..src + self.cols, dst);
        }
        for r in top..top + n {
            let start = r * self.cols;
            self.cells[start..start + self.cols].fill(blank);
        }
    }

    fn handle_csi(&mut self, raw_params: &[u8], final_byte: u8) {
        let s = String::from_utf8_lossy(raw_params);
        if let Some(rest) = s.strip_prefix('?') {
            self.handle_private_csi(rest, final_byte);
            return;
        }
        if s.starts_with('>') {
            if final_byte == b'c' {
                self.replies.extend_from_slice(b"\x1b[>0;10;1c");
            }
            return;
        }
        if s.starts_with('<') || s.starts_with('=') {
            return;
        }

        let params: Vec<usize> = if s.is_empty() {
            Vec::new()
        } else {
            s.split(';')
                .map(|part| {
                    part.split(':')
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(|c: char| !c.is_ascii_digit())
                        .parse::<usize>()
                        .unwrap_or(0)
                })
                .collect()
        };
        let p = |i: usize, def: usize| params.get(i).copied().filter(|&v| v > 0).unwrap_or(def);
        let p0 = |i: usize| params.get(i).copied().unwrap_or(0);

        match final_byte {
            b'A' => {
                self.pending_wrap = false;
                self.cy = self.cy.saturating_sub(p(0, 1));
            }
            b'B' => {
                self.pending_wrap = false;
                self.cy = (self.cy + p(0, 1)).min(self.rows - 1);
            }
            b'C' => {
                self.pending_wrap = false;
                self.cx = (self.cx + p(0, 1)).min(self.cols - 1);
            }
            b'D' => {
                self.pending_wrap = false;
                self.cx = self.cx.saturating_sub(p(0, 1));
            }
            b'E' => {
                self.pending_wrap = false;
                self.cx = 0;
                self.cy = (self.cy + p(0, 1)).min(self.rows - 1);
            }
            b'F' => {
                self.pending_wrap = false;
                self.cx = 0;
                self.cy = self.cy.saturating_sub(p(0, 1));
            }
            b'G' | b'`' => {
                self.pending_wrap = false;
                self.cx = p(0, 1).saturating_sub(1).min(self.cols - 1);
            }
            b'd' => {
                self.pending_wrap = false;
                self.cy = p(0, 1).saturating_sub(1).min(self.rows - 1);
            }
            b'H' | b'f' => {
                self.pending_wrap = false;
                let row = p(0, 1).saturating_sub(1).min(self.rows - 1);
                let col = p(1, 1).saturating_sub(1).min(self.cols - 1);
                self.cy = row;
                self.cx = col;
            }
            b'J' => {
                let blank = self.blank_cell();
                match p0(0) {
                    0 => {
                        let start = self.cy * self.cols + self.cx;
                        self.cells[start..].fill(blank);
                    }
                    1 => {
                        let end = (self.cy * self.cols + self.cx + 1).min(self.cells.len());
                        self.cells[..end].fill(blank);
                    }
                    2 | 3 => self.cells.fill(blank),
                    _ => {}
                }
            }
            b'K' => {
                let blank = self.blank_cell();
                let row_start = self.cy * self.cols;
                match p0(0) {
                    0 => self.cells[row_start + self.cx..row_start + self.cols].fill(blank),
                    1 => self.cells[row_start..row_start + self.cx + 1].fill(blank),
                    2 => self.cells[row_start..row_start + self.cols].fill(blank),
                    _ => {}
                }
            }
            b'L' => {
                if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                    let saved_top = self.scroll_top;
                    self.scroll_top = self.cy;
                    self.scroll_down(p(0, 1));
                    self.scroll_top = saved_top;
                }
            }
            b'M' => {
                if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                    let saved_top = self.scroll_top;
                    self.scroll_top = self.cy;
                    self.scroll_up(p(0, 1));
                    self.scroll_top = saved_top;
                }
            }
            b'P' => {
                let n = p(0, 1).min(self.cols - self.cx);
                let row_start = self.cy * self.cols;
                let blank = self.blank_cell();
                for c in self.cx..self.cols - n {
                    self.cells[row_start + c] = self.cells[row_start + c + n];
                }
                self.cells[row_start + self.cols - n..row_start + self.cols].fill(blank);
            }
            b'@' => {
                let n = p(0, 1).min(self.cols - self.cx);
                let row_start = self.cy * self.cols;
                let blank = self.blank_cell();
                for c in (self.cx + n..self.cols).rev() {
                    self.cells[row_start + c] = self.cells[row_start + c - n];
                }
                self.cells[row_start + self.cx..row_start + self.cx + n].fill(blank);
            }
            b'X' => {
                let n = p(0, 1).min(self.cols - self.cx);
                let start = self.cy * self.cols + self.cx;
                let blank = self.blank_cell();
                self.cells[start..start + n].fill(blank);
            }
            b'S' => self.scroll_up(p(0, 1)),
            b'T' => self.scroll_down(p(0, 1)),
            b'r' => {
                let top = p(0, 1).saturating_sub(1).min(self.rows - 1);
                let bot = p(1, self.rows).saturating_sub(1).min(self.rows - 1);
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bot = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bot = self.rows - 1;
                }
                self.cx = 0;
                self.cy = 0;
                self.pending_wrap = false;
            }
            b's' => self.saved = (self.cx, self.cy),
            b'u' => {
                self.cx = self.saved.0.min(self.cols - 1);
                self.cy = self.saved.1.min(self.rows - 1);
                self.pending_wrap = false;
            }
            b'm' => self.apply_sgr(&s),
            b'n' if p0(0) == 6 => {
                let rep = format!("\x1b[{};{}R", self.cy + 1, self.cx + 1);
                self.replies.extend_from_slice(rep.as_bytes());
            }
            b'c' if p0(0) == 0 => {
                self.replies.extend_from_slice(b"\x1b[?62;c");
            }
            _ => {}
        }
    }

    /// Answer a program that asks for a color of the terminal, in the string
    /// that just ended. Neovim asks what is behind it to choose between a light
    /// and a dark theme, and waits: unanswered, it opens late and says so.
    fn asked(&mut self) {
        let info = crate::term_info();
        let (which, [r, g, b]) = match self.csi_buf.as_slice() {
            b"10;?" => (10, info.fg),
            b"11;?" => (11, info.bg),
            _ => return,
        };
        let answer = format!("\x1b]{which};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
        self.replies.extend_from_slice(answer.as_bytes());
    }

    fn handle_private_csi(&mut self, params: &str, final_byte: u8) {
        let on = match final_byte {
            b'h' => true,
            b'l' => false,
            _ => return,
        };
        for part in params.split(';') {
            match part.parse::<usize>() {
                Ok(1) => self.app_cursor = on,
                Ok(25) => self.cursor_visible = on,
                Ok(2004) => self.bracketed_paste = on,
                Ok(47 | 1047 | 1049) => {
                    if on {
                        if self.alt.is_none() {
                            let blank = vec![Cell::default(); self.cols * self.rows];
                            let prev = std::mem::replace(&mut self.cells, blank);
                            self.alt = Some(AltBackup {
                                cells: prev,
                                cx: self.cx,
                                cy: self.cy,
                                style: self.style,
                            });
                            self.cx = 0;
                            self.cy = 0;
                            self.pending_wrap = false;
                        }
                    } else if let Some(b) = self.alt.take() {
                        if b.cells.len() == self.cols * self.rows {
                            self.cells = b.cells;
                        }
                        self.cx = b.cx.min(self.cols - 1);
                        self.cy = b.cy.min(self.rows - 1);
                        self.style = b.style;
                        self.pending_wrap = false;
                    }
                }
                _ => {}
            }
        }
    }

    fn apply_sgr(&mut self, s: &str) {
        if s.is_empty() {
            self.style.reset();
            return;
        }
        // Flatten colon sub-params (`38:2:0:r:g:b` or `38;2;r;g;b`) cleanly.
        let mut nums = Vec::new();
        for token in s.split(';') {
            if token.contains(':') {
                let subs: Vec<u16> = token
                    .split(':')
                    .map(|t| t.parse::<u16>().unwrap_or(0))
                    .collect();
                if subs.len() >= 5 && (subs[0] == 38 || subs[0] == 48) && subs[1] == 2 {
                    let off = if subs.len() >= 6 { 3 } else { 2 };
                    let col = Color::Rgb(
                        subs[off].min(255) as u8,
                        subs[off + 1].min(255) as u8,
                        subs[off + 2].min(255) as u8,
                    );
                    if subs[0] == 38 {
                        self.style.fg = col;
                    } else {
                        self.style.bg = col;
                    }
                    continue;
                } else if subs.len() >= 3 && (subs[0] == 38 || subs[0] == 48) && subs[1] == 5 {
                    let col = Color::Indexed(subs[2].min(255) as u8);
                    if subs[0] == 38 {
                        self.style.fg = col;
                    } else {
                        self.style.bg = col;
                    }
                    continue;
                }
                if let Some(&first) = subs.first() {
                    nums.push(first);
                }
            } else {
                nums.push(token.parse::<u16>().unwrap_or(0));
            }
        }

        let mut i = 0;
        while i < nums.len() {
            match nums[i] {
                0 => self.style.reset(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.reverse = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.reverse = false,
                30..=37 => self.style.fg = Color::Indexed((nums[i] - 30) as u8),
                39 => self.style.fg = Color::Default,
                40..=47 => self.style.bg = Color::Indexed((nums[i] - 40) as u8),
                49 => self.style.bg = Color::Default,
                90..=97 => self.style.fg = Color::Indexed((nums[i] - 90 + 8) as u8),
                100..=107 => self.style.bg = Color::Indexed((nums[i] - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = nums[i] == 38;
                    if i + 2 < nums.len() && nums[i + 1] == 5 {
                        let col = Color::Indexed(nums[i + 2].min(255) as u8);
                        if is_fg {
                            self.style.fg = col;
                        } else {
                            self.style.bg = col;
                        }
                        i += 2;
                    } else if i + 4 < nums.len() && nums[i + 1] == 2 {
                        let col = Color::Rgb(
                            nums[i + 2].min(255) as u8,
                            nums[i + 3].min(255) as u8,
                            nums[i + 4].min(255) as u8,
                        );
                        if is_fg {
                            self.style.fg = col;
                        } else {
                            self.style.bg = col;
                        }
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    #[cfg(test)]
    fn row_text(&self, row: usize) -> String {
        let start = row * self.cols;
        let mut s = String::new();
        for c in 0..self.cols {
            let cell = self.cells[start + c];
            if !cell.wide_cont {
                s.push(cell.ch);
            }
        }
        s.trim_end().to_string()
    }
}

/// Interactive child process hosted on a PTY inside a centered bordered modal.
pub(crate) struct PtyModal {
    title: String,
    /// Not a descriptor, -1, when the program was never started.
    master_fd: RawFd,
    child: Option<Child>,
    result_path: Option<PathBuf>,
    screen: VtScreen,
    exited: Option<bool>,
    /// Input the program has not taken yet. A PTY holds about 64 KiB, so a long
    /// paste outruns a program that is slow to read. Waiting for it here would
    /// freeze the loop that also has to read what the program prints.
    unsent: VecDeque<u8>,
    state: State,
}

/// How far a program has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Running, and given nothing from the keyboard yet.
    Untouched,
    /// Running, and a key has gone to it. An error it ends with is then an
    /// answer: `:cq` in Neovim is how a person says never mind.
    Used,
    /// Ended with an error before it was given a key, or never started. What
    /// it said is left on the screen until a key is pressed: closed at once,
    /// the box is not seen and the key that opened it looks broken.
    Failed,
    /// A key was pressed after that.
    Dismissed,
}

impl PtyModal {
    pub fn modal_rect(cols: u16, rows: u16) -> (u16, u16, u16, u16) {
        let box_w = ((cols as usize * 82 / 100).clamp(44, 108))
            .min(cols.saturating_sub(2).max(10) as usize) as u16;
        let box_h = ((rows as usize * 78 / 100).clamp(12, 34))
            .min(rows.saturating_sub(2).max(6) as usize) as u16;
        let x = cols.saturating_sub(box_w) / 2;
        let y = rows.saturating_sub(box_h) / 2;
        (x, y, box_w, box_h)
    }

    pub fn spawn(
        title: String,
        argv: &[String],
        result_path: Option<PathBuf>,
        cols: u16,
        rows: u16,
    ) -> io::Result<Self> {
        let Some((program, args)) = argv.split_first() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "EditPty argv cannot be empty",
            ));
        };
        let (_, _, box_w, box_h) = Self::modal_rect(cols, rows);
        let inner_w = box_w.saturating_sub(2).max(1);
        let inner_h = box_h.saturating_sub(2).max(1);

        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let ws = libc::winsize {
            ws_row: inner_h,
            ws_col: inner_w,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: valid pointers to stack variables and winsize.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &ws,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        // Set CLOEXEC and O_NONBLOCK on master_fd.
        unsafe {
            let flags = libc::fcntl(master, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        }

        let mut cmd = Command::new(program);
        cmd.args(args)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        // SAFETY: pre_exec only uses async-signal-safe syscalls (setsid, ioctl, dup2, close).
        unsafe {
            cmd.pre_exec(move || {
                libc::close(master);
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                for fd in 0..=2 {
                    if libc::dup2(slave, fd) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                if slave > 2 {
                    libc::close(slave);
                }
                Ok(())
            });
        }

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                unsafe {
                    libc::close(slave);
                    libc::close(master);
                }
                return Err(e);
            }
        };
        // Parent no longer needs the slave end.
        unsafe {
            libc::close(slave);
        }

        Ok(Self {
            title,
            master_fd: master,
            child: Some(child),
            result_path,
            screen: VtScreen::new(inner_w, inner_h),
            exited: None,
            unsent: VecDeque::new(),
            state: State::Untouched,
        })
    }

    /// The box of a program that could not be started, with `why` in it.
    pub fn not_started(title: String, why: &str, cols: u16, rows: u16) -> Self {
        let (_, _, box_w, box_h) = Self::modal_rect(cols, rows);
        let mut screen = VtScreen::new(box_w.saturating_sub(2), box_h.saturating_sub(2));
        screen.feed(why.as_bytes());
        screen.cursor_visible = false;
        Self {
            title,
            master_fd: -1,
            child: None,
            result_path: None,
            screen,
            exited: Some(false),
            unsent: VecDeque::new(),
            state: State::Failed,
        }
    }

    /// Whether the program is gone and the box is there only to be read.
    /// There is nothing to wait for from it but a key.
    pub fn failed(&self) -> bool {
        self.state == State::Failed
    }

    pub fn fd(&self) -> RawFd {
        self.master_fd
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (_, _, box_w, box_h) = Self::modal_rect(cols, rows);
        let inner_w = box_w.saturating_sub(2).max(1);
        let inner_h = box_h.saturating_sub(2).max(1);
        self.screen.resize(inner_w, inner_h);
        let ws = libc::winsize {
            ws_row: inner_h,
            ws_col: inner_w,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // A program that has ended has no process group, and its number may be
        // another's by now.
        let Some(child) = self.child.as_ref().filter(|_| self.exited.is_none()) else {
            return;
        };
        unsafe {
            libc::ioctl(self.master_fd, libc::TIOCSWINSZ as _, &ws);
            libc::kill(-(child.id() as libc::pid_t), libc::SIGWINCH);
        }
    }

    /// Drain pending PTY output and check whether the child has exited.
    /// Returns `Some(answer)` once the child terminates, or `None` while running.
    pub fn poll_io(&mut self) -> Option<Option<String>> {
        match self.state {
            State::Failed => return None,
            State::Dismissed => return Some(None),
            State::Untouched | State::Used => {}
        }
        let mut buf = [0u8; 8192];
        let mut saw_eof = false;
        loop {
            let n = unsafe {
                libc::read(
                    self.master_fd,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n > 0 {
                self.screen.feed(&buf[..n as usize]);
            } else if n == 0 {
                saw_eof = true;
                break;
            } else {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                // Linux PTYs return EIO once the slave side closes.
                saw_eof = true;
                break;
            }
        }
        if !self.screen.replies.is_empty() {
            let replies = std::mem::take(&mut self.screen.replies);
            self.queue(&replies);
        }
        self.flush();

        if let (None, Some(child)) = (self.exited, self.child.as_mut()) {
            match child.try_wait() {
                Ok(Some(status)) => self.exited = Some(status.success()),
                Ok(None) if saw_eof => {
                    if let Ok(status) = child.wait() {
                        self.exited = Some(status.success());
                    }
                }
                _ => {}
            }
        }

        let success = self.exited?;
        if !success {
            if self.state == State::Untouched {
                self.state = State::Failed;
                self.screen.cursor_visible = false;
                return None;
            }
            return Some(None);
        }
        match &self.result_path {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => Some(Some(text)),
                Err(_) => Some(None),
            },
            None => Some(Some(String::new())),
        }
    }

    pub fn send_key(&mut self, ev: KeyEvent) {
        self.state = match self.state {
            State::Failed | State::Dismissed => State::Dismissed,
            State::Untouched | State::Used => State::Used,
        };
        if let Some(bytes) = encode_key(ev, self.screen.app_cursor) {
            self.queue(&bytes);
            self.flush();
        }
    }

    pub fn send_paste(&mut self, text: &str) {
        if self.failed() {
            return;
        }
        self.state = State::Used;
        if self.screen.bracketed_paste {
            self.queue(b"\x1b[200~");
            self.queue(text.as_bytes());
            self.queue(b"\x1b[201~");
        } else {
            self.queue(text.as_bytes());
        }
        self.flush();
    }

    /// Whether input is still waiting for the program to read. The loop then
    /// wakes when the PTY has room, and `poll_io` sends more.
    pub fn has_unsent(&self) -> bool {
        !self.unsent.is_empty()
    }

    /// Everything sent goes through here, so a key typed during a paste stays
    /// behind it.
    fn queue(&mut self, bytes: &[u8]) {
        self.unsent.extend(bytes);
    }

    /// Send what the PTY has room for and keep the rest.
    fn flush(&mut self) {
        while !self.unsent.is_empty() {
            let (next, _) = self.unsent.as_slices();
            // SAFETY: a live descriptor, and a pointer and length from one slice.
            let n = unsafe { libc::write(self.master_fd, next.as_ptr().cast(), next.len()) };
            if n > 0 {
                self.unsent.drain(..n as usize);
                continue;
            }
            match io::Error::last_os_error().kind() {
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock => break,
                // The program is gone, and nothing will read the rest.
                _ => self.unsent.clear(),
            }
        }
    }

    pub fn draw(&self, out: &mut impl Write, cols: u16, rows: u16) -> io::Result<()> {
        let (x, y, box_w, box_h) = Self::modal_rect(cols, rows);
        let inner_w = box_w.saturating_sub(2) as usize;
        let inner_h = box_h.saturating_sub(2) as usize;

        let border = "\x1b[38;5;211m";
        let reset = "\x1b[0m";

        // Top border with title
        let title_clean = crate::width::clean(&self.title);
        let max_title = inner_w.saturating_sub(4);
        let title_shown = crate::width::truncate(&title_clean, max_title);
        let title_w = width(&title_shown);
        let top_fill = inner_w.saturating_sub(title_w + 3);
        queue!(
            out,
            cursor::MoveTo(x, y),
            style::Print(format!(
                "{border}\u{256d}\u{2500} \x1b[1;38;5;255m{title_shown}{reset}{border} {}\u{256e}{reset}",
                "\u{2500}".repeat(top_fill)
            ))
        )?;

        // Body rows
        let mut line = String::with_capacity(inner_w * 4);
        for r in 0..inner_h {
            line.clear();
            line.push_str(border);
            line.push('\u{2502}');
            line.push_str(reset);
            if r < self.screen.rows {
                let row_start = r * self.screen.cols;
                let mut prev_style: Option<(Style, bool)> = None;
                let max_c = inner_w.min(self.screen.cols);
                for c in 0..max_c {
                    let cell = self.screen.cells[row_start + c];
                    if cell.wide_cont {
                        continue;
                    }
                    let is_cursor =
                        self.screen.cursor_visible && r == self.screen.cy && c == self.screen.cx;
                    if prev_style != Some((cell.style, is_cursor)) {
                        cell.style.emit_sgr(&mut line, is_cursor);
                        prev_style = Some((cell.style, is_cursor));
                    }
                    line.push(cell.ch);
                }
                if max_c < inner_w {
                    line.push_str(reset);
                    for _ in max_c..inner_w {
                        line.push(' ');
                    }
                }
            } else {
                for _ in 0..inner_w {
                    line.push(' ');
                }
            }
            line.push_str(reset);
            line.push_str(border);
            line.push('\u{2502}');
            line.push_str(reset);
            queue!(
                out,
                cursor::MoveTo(x, y + 1 + r as u16),
                style::Print(&line)
            )?;
        }

        // Bottom border with hint
        let hint = match self.failed() {
            true => " it ended with an error \u{b7} any key closes ",
            false => " :wq save \u{b7} :q! cancel ",
        };
        let hint_w = width(hint);
        let (left_fill, shown_hint) = if inner_w >= hint_w + 2 {
            (inner_w - hint_w - 1, hint)
        } else {
            (inner_w, "")
        };
        queue!(
            out,
            cursor::MoveTo(x, y + box_h - 1),
            style::Print(format!(
                "{border}\u{2570}{}\x1b[38;5;244m{shown_hint}{border}{}\u{256f}{reset}",
                "\u{2500}".repeat(left_fill),
                if shown_hint.is_empty() {
                    ""
                } else {
                    "\u{2500}"
                }
            ))
        )?;
        Ok(())
    }
}

impl Drop for PtyModal {
    fn drop(&mut self) {
        if let (None, Some(child)) = (self.exited, self.child.as_mut()) {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.master_fd >= 0 {
            unsafe {
                libc::close(self.master_fd);
            }
        }
    }
}

fn csi_modifier(mods: KeyModifiers) -> u8 {
    let mut n = 1u8;
    if mods.contains(KeyModifiers::SHIFT) {
        n += 1;
    }
    if mods.contains(KeyModifiers::ALT) {
        n += 2;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        n += 4;
    }
    n
}

pub(crate) fn encode_key(ev: KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let mods = ev.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let m = csi_modifier(mods);

    let mut out = Vec::new();
    match ev.code {
        KeyCode::Char(c) => {
            if alt {
                out.push(0x1b);
            }
            if ctrl {
                let lc = c.to_ascii_lowercase();
                let byte = match lc {
                    'a'..='z' => (lc as u8) - b'a' + 1,
                    ' ' | '@' | '2' => 0x00,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '7' | '/' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => return None,
                };
                out.push(byte);
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        KeyCode::Enter => {
            if alt {
                out.push(0x1b);
            }
            out.push(b'\r');
        }
        KeyCode::Backspace => {
            if alt {
                out.push(0x1b);
            }
            out.push(if ctrl { 0x08 } else { 0x7f });
        }
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Up => push_arrow(&mut out, b'A', m, app_cursor),
        KeyCode::Down => push_arrow(&mut out, b'B', m, app_cursor),
        KeyCode::Right => push_arrow(&mut out, b'C', m, app_cursor),
        KeyCode::Left => push_arrow(&mut out, b'D', m, app_cursor),
        KeyCode::Home => push_arrow(&mut out, b'H', m, app_cursor),
        KeyCode::End => push_arrow(&mut out, b'F', m, app_cursor),
        KeyCode::Insert => push_tilde(&mut out, 2, m),
        KeyCode::Delete => push_tilde(&mut out, 3, m),
        KeyCode::PageUp => push_tilde(&mut out, 5, m),
        KeyCode::PageDown => push_tilde(&mut out, 6, m),
        KeyCode::F(n) => {
            let seq: &[u8] = match n {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => return None,
            };
            out.extend_from_slice(seq);
        }
        _ => return None,
    }
    Some(out)
}

fn push_arrow(out: &mut Vec<u8>, code: u8, m: u8, app_cursor: bool) {
    if m == 1 {
        out.push(0x1b);
        out.push(if app_cursor { b'O' } else { b'[' });
        out.push(code);
    } else {
        out.extend_from_slice(format!("\x1b[1;{m}{}", code as char).as_bytes());
    }
}

fn push_tilde(out: &mut Vec<u8>, num: u8, m: u8) {
    if m == 1 {
        out.extend_from_slice(format!("\x1b[{num}~").as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{num};{m}~").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_screen_renders_text_colors_cursor_and_alt_screen() {
        let mut vt = VtScreen::new(20, 4);
        vt.feed(b"\x1b[1;38;2;255;128;0mHello\x1b[0m\r\nWorld");
        assert_eq!(vt.row_text(0), "Hello");
        assert_eq!(vt.row_text(1), "World");
        assert_eq!(vt.cells[0].style.fg, Color::Rgb(255, 128, 0));
        assert!(vt.cells[0].style.bold);

        // Enter alt screen, draw something else, then leave alt screen.
        vt.feed(b"\x1b[?1049h\x1b[2;3HAlt");
        assert_eq!(vt.row_text(0), "");
        assert_eq!(vt.row_text(1), "  Alt");
        vt.feed(b"\x1b[?1049l");
        assert_eq!(vt.row_text(0), "Hello");
        assert_eq!(vt.row_text(1), "World");
    }

    #[test]
    fn vt_screen_answers_dsr_and_scrolls_region() {
        let mut vt = VtScreen::new(10, 4);
        vt.feed(b"\x1b[2;3r\x1b[2;1Haaa\r\nbbb\r\nccc");
        assert_eq!(vt.row_text(1), "bbb");
        assert_eq!(vt.row_text(2), "ccc");
        vt.feed(b"\x1b[6n");
        assert_eq!(vt.replies, b"\x1b[3;4R");
    }

    #[test]
    fn a_program_that_asks_for_the_background_is_told() {
        let [r, g, b] = crate::term_info().bg;
        let want = format!("\x1b]11;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
        // Ended either way a string can be, and after a title, which is not
        // a question.
        for ask in ["\x1b]11;?\x07", "\x1b]0;a title\x07\x1b]11;?\x1b\\"] {
            let mut vt = VtScreen::new(20, 4);
            vt.feed(ask.as_bytes());
            assert_eq!(String::from_utf8_lossy(&vt.replies), want);
        }
    }

    #[test]
    fn encodes_ctrl_and_vim_keys() {
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(encode_key(esc, false), Some(vec![0x1b]));
        let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(encode_key(ctrl_w, false), Some(vec![23]));
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(encode_key(up, true), Some(b"\x1bOA".to_vec()));
    }
}
