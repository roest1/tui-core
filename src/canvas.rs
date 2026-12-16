//! A pane another program draws into.
//!
//! A `Pane` is lines a screen hands over, and `app` draws them all again
//! whenever anything about the pane changed. That is the wrong shape for a
//! program that draws itself, a piece at a time and with pictures of its own:
//! `github` shows a README through a Neovim it runs, and a full clear for
//! every line scrolled would take Neovim's pictures with it each time.
//!
//! So a canvas says what CHANGED, and `app` writes that and nothing else. The
//! one time it is asked for everything is when the region really is blank: the
//! first time, after a resize, or after something else was drawn there.
//!
//! ─── What it cannot do ───────────────────────────────────────────────────
//!
//! Drive the terminal. The program behind a canvas is showing somebody else's
//! text, so what it hands over is held to what any pane's is: text is cleaned
//! and cut to the region, and a picture has to BE one (`is_picture`). A canvas
//! that wants anything else has to ask for it here, where it can be refused.

use std::io::{self, Write};
use std::os::fd::RawFd;

use crossterm::{cursor, queue, style};

use crate::nav::Action;

/// One thing to put on the canvas, at a cell counted from its own top left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paint {
    /// Text on one row, with the colours a `Pane` line may have.
    Text { row: u16, col: u16, text: String },
    /// One picture, as the escape sequence that draws it at the cursor. It has
    /// to fit the canvas already: the terminal draws it whole.
    Picture { row: u16, col: u16, bytes: Vec<u8> },
}

pub trait Canvas {
    /// What to draw, in order.
    ///
    /// `whole` is false for what changed since the last call, and true for all
    /// of it, because the region has been cleared. A true call answers for
    /// everything before it, so anything still waiting to be drawn is dropped.
    fn paint(&mut self, whole: bool) -> Vec<Paint>;

    /// A motion made with the pane focused: `Up`, `Down`, `Top`, `Bottom`,
    /// `PageUp` or `PageDown`, and never another key.
    fn scroll(&mut self, action: Action);

    /// The line at the top and how many there are, for the footer.
    fn place(&self) -> Option<(usize, usize)> {
        None
    }

    /// A descriptor that becomes readable when there is more to `paint`.
    ///
    /// The loop sleeps on this and on the keyboard at once, so a program that
    /// draws whenever it likes costs nothing while it does not. Answer `None`
    /// once it has closed: a closed one is always readable.
    fn fd(&self) -> Option<RawFd> {
        None
    }
}

/// Where on the screen a canvas is, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Region {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

pub(crate) fn draw(out: &mut impl Write, paints: &[Paint], at: Region) -> io::Result<()> {
    for paint in paints {
        let (Paint::Text { row, col, .. } | Paint::Picture { row, col, .. }) = paint;
        if *row >= at.height || *col >= at.width {
            continue;
        }
        let to = cursor::MoveTo(at.x + col, at.y + row);
        match paint {
            Paint::Text { text, .. } => {
                let text = crate::app::truncate(text, at.width - col);
                queue!(out, to, style::Print(text))?;
            }
            Paint::Picture { bytes, .. } if is_picture(bytes) => {
                queue!(out, to)?;
                out.write_all(bytes)?;
            }
            Paint::Picture { .. } => {}
        }
    }
    Ok(())
}

/// Whether `bytes` is one escape sequence that draws a picture, and only that.
///
/// The three protocols in use: sixel, kitty's, and iTerm2's. The last two can
/// also be told to touch files -- kitty's reads, and deletes, a path named in
/// place of the pixels, and iTerm2's saves a download unless it says `inline`
/// -- so those forms are refused.
pub fn is_picture(bytes: &[u8]) -> bool {
    let Some(body) = bytes.strip_prefix(b"\x1b") else {
        return false;
    };
    // tmux carries another terminal's sequence with every escape doubled.
    if let Some(inner) = body
        .strip_prefix(b"Ptmux;")
        .and_then(|b| b.strip_suffix(b"\x1b\\"))
    {
        let inner = String::from_utf8_lossy(inner).replace("\x1b\x1b", "\x1b");
        return !inner.starts_with("\x1bPtmux;") && is_picture(inner.as_bytes());
    }
    let Some(body) = body
        .strip_suffix(b"\x1b\\")
        .or_else(|| body.strip_suffix(b"\x07"))
    else {
        return false;
    };
    // Nothing that could end the sequence early and start another.
    if !body.iter().all(|b| (0x20..0x7f).contains(b)) {
        return false;
    }
    let Ok(body) = std::str::from_utf8(body) else {
        return false;
    };
    if let Some(sixel) = body.strip_prefix('P') {
        let params = sixel.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        return params.starts_with('q');
    }
    if let Some(kitty) = body.strip_prefix("_G") {
        let head = kitty.split(';').next().unwrap_or_default();
        return head
            .split(',')
            .filter_map(|k| k.strip_prefix("t="))
            .all(|medium| medium == "d");
    }
    if let Some(file) = body.strip_prefix("]1337;File=") {
        let head = file.split(':').next().unwrap_or_default();
        return head.split(';').any(|k| k == "inline=1");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_one_of_three_sequences_whole() {
        assert!(is_picture(b"\x1bP0;1;0q\"1;1;9;9#0~-\x1b\\"));
        assert!(is_picture(b"\x1b_Ga=T,f=32,s=1,v=1,t=d;AAAA\x1b\\"));
        assert!(is_picture(b"\x1b_Gq=2,m=0;AAAA\x1b\\"));
        assert!(is_picture(b"\x1b]1337;File=size=3;inline=1:AAAA\x07"));
        assert!(is_picture(
            b"\x1bPtmux;\x1b\x1b_Ga=T,t=d;AAAA\x1b\x1b\\\x1b\\"
        ));
    }

    /// What a stranger's text would want through here, if it could.
    #[test]
    fn nothing_else_is_a_picture() {
        for bad in [
            &b"\x1b]52;c;aGk=\x07"[..],
            b"\x1b[2J",
            b"plain",
            b"",
            // A second sequence riding behind a real picture, and inside one.
            b"\x1bP0;1;0q~\x1b\\\x1b]52;c;aGk=\x07",
            b"\x1bPq~\x07\x1b]52;c;aGk=\x1b\\",
            // A status query, which is a DCS too.
            b"\x1bP$qm\x1b\\",
            // Files named rather than pixels sent.
            b"\x1b_Ga=T,t=f;L2V0Yy9wYXNzd2Q=\x1b\\",
            b"\x1b_Ga=T,t=t;L3RtcC94\x1b\\",
            b"\x1b]1337;File=name=eA==:AAAA\x07",
            b"\x1b]1337;SetUserVar=a=b\x07",
            b"\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\",
        ] {
            assert!(!is_picture(bad), "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn it_is_drawn_inside_its_region_and_cleaned() {
        let at = Region {
            x: 10,
            y: 5,
            width: 4,
            height: 2,
        };
        let text = |row, col, text: &str| Paint::Text {
            row,
            col,
            text: text.into(),
        };
        let mut out = Vec::new();
        draw(
            &mut out,
            &[
                text(0, 0, "ab\x1b]52;c;aGk=\x07"),
                text(1, 3, "z"),
                text(2, 0, "below"),
                text(0, 4, "beside"),
                Paint::Picture {
                    row: 1,
                    col: 1,
                    bytes: b"\x1b[2J".to_vec(),
                },
            ],
            at,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("\x1b[6;11Hab"), "{out:?}");
        assert!(out.contains("\x1b[7;14Hz"), "{out:?}");
        for gone in ["52;c", "below", "beside", "2J"] {
            assert!(!out.contains(gone), "{out:?}");
        }
    }
}
