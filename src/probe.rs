//! Asking the terminal what it actually looks like.
//!
//! ─── Why ask rather than read the config ─────────────────────────────────
//!
//! The colours live in `wezterm/wezterm.lua` and the prompt's in
//! `ps1/ps1.bash`, and both are Lua and shell respectively — parsing either
//! from here would be a second implementation of somebody else's format, wrong
//! the first time either file is rearranged. The terminal already resolved all
//! of it. OSC 10/11/4 ask it what it resolved TO, so a theme change is picked
//! up with no code aware that a theme exists.
//!
//! ─── Why the cell size matters more than it sounds ───────────────────────
//!
//! An inline image is scaled by the terminal to fit the cells it is given. A
//! canvas that is not already the right number of PIXELS therefore gets
//! resampled, and resampled text is the blur you see. Knowing the cell size
//! turns "some canvas, scaled" into "exactly this many pixels, drawn 1:1".
//!
//! ─── Why this cannot hang ────────────────────────────────────────────────
//!
//! Every one of these is a question a terminal is free to ignore, and a read
//! that blocks forever on a terminal that ignored it is a program that never
//! starts. One deadline covers the whole batch; whatever has not answered by
//! then keeps its default, which is the value this repo's config sets anyway.
//!
//! ─── Why the deadline is a whole second ──────────────────────────────────
//!
//! It is only ever waited out by a terminal that answers NOTHING, because the
//! device-attributes reply ends the wait the moment it arrives -- a few
//! milliseconds, locally. What a short deadline buys is a hazard: a reply that
//! turns up after it, over a slow link, is no longer read here. The event loop
//! reads it instead, as keystrokes, and `rgb:` is three single-key actions on
//! some screen.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct TermInfo {
    /// Cell size in pixels. The fallback is a typical 11pt cell — wrong by a
    /// little on some machines, which costs sharpness and nothing else.
    pub cell: (u32, u32),
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    /// Answers to the 256-colour indices that were asked for.
    pub palette: HashMap<u8, [u8; 3]>,
    /// False when nothing answered — the caller can then avoid promising
    /// pixel-exact rendering it cannot deliver.
    pub measured: bool,
    /// The numbers in the device-attributes reply, which are what a terminal
    /// says it can do: 4 is sixel. Empty when it did not answer.
    pub attributes: Vec<u16>,
    /// What the terminal calls itself, with its version, if it would say:
    /// `WezTerm 20261209-...`, `kitty(0.46.2)`.
    pub name: Option<String>,
    /// Whether the terminal answered kitty's graphics query. See
    /// `image::supported`, which is what the rest of the code asks.
    pub kitty: bool,
    /// Whether the terminal supports kitty graphics protocol Unicode
    /// placeholders (`U=1` virtual placements and `U+10EEEE` cells).
    pub kitty_placeholders: bool,
    /// Whether a symbol followed by U+FE0F, such as `🛡️`, is drawn in two
    /// cells. False when the terminal does not say. See `width`.
    pub wide_fe0f: bool,
}

impl Default for TermInfo {
    fn default() -> Self {
        Self {
            cell: (10, 22),
            // rose-pine moon, which is what wezterm.lua sets. A fallback that
            // matches the config is a fallback nobody notices.
            fg: [0xe0, 0xde, 0xf4],
            bg: [0x23, 0x21, 0x36],
            palette: HashMap::new(),
            measured: false,
            attributes: Vec::new(),
            name: None,
            kitty: false,
            kitty_placeholders: false,
            wide_fe0f: false,
        }
    }
}

impl TermInfo {
    pub fn color(&self, index: u8, fallback: [u8; 3]) -> [u8; 3] {
        self.palette.get(&index).copied().unwrap_or(fallback)
    }
}

/// Parse `rgb:RRRR/GGGG/BBBB` (and the 2- and 1-digit forms terminals also use).
fn parse_rgb(s: &str) -> Option<[u8; 3]> {
    let body = s.strip_prefix("rgb:")?;
    let mut out = [0u8; 3];
    for (i, part) in body.split('/').take(3).enumerate() {
        let hex = part.trim_end_matches(['\x07', '\x1b', '\\']);
        if hex.is_empty() {
            return None;
        }
        let v = u32::from_str_radix(hex, 16).ok()?;
        // Terminals answer in 16-bit-per-channel by convention; scale whatever
        // width they actually used down to 8.
        out[i] = match hex.len() {
            1 => (v * 17) as u8,
            2 => v as u8,
            3 => (v >> 4) as u8,
            _ => (v >> 8) as u8,
        };
    }
    Some(out)
}

/// The colour at the head of `rest`, which runs on into whatever reply came
/// after it.
fn reply_rgb(rest: &str) -> Option<[u8; 3]> {
    parse_rgb(rest.split(['\x07', '\x1b']).next()?)
}

/// Whether the device-attributes reply, `CSI ? ... c`, is in `buf`.
///
/// Looked for by its INTRODUCER. No other reply asked for here starts with
/// `CSI ?`, where a bare `c` is also a hex digit of any colour that has one.
fn da1_arrived(buf: &[u8]) -> bool {
    buf.windows(3)
        .position(|w| w == b"\x1b[?")
        .is_some_and(|at| buf[at..].contains(&b'c'))
}

/// Whether the kitty query was answered `OK`. An error answer (`i=31;E…`)
/// means the protocol is spoken and this use of it is not, which is a no.
fn kitty_ok(text: &str) -> bool {
    text.contains("\x1b_Gi=31;OK")
}

/// Whether the terminal supports kitty Unicode placeholders (`U=1` virtual
/// placements and `U+10EEEE` cells).
///
/// Only enabled where we know the terminal understands `U+10EEEE` — otherwise
/// it falls through to font rendering as missing-glyph boxes.
fn kitty_placeholders_ok(kitty: bool, term_name: Option<&str>) -> bool {
    if !kitty {
        return false;
    }
    let Some(n) = term_name else {
        return false;
    };
    if n.starts_with("kitty(") || n.eq_ignore_ascii_case("ghostty") || n.starts_with("ghostty ") {
        return true;
    }
    // WezTerm gained Unicode placeholder support in PR #7924 (carried in
    // roest1/wezterm-daily starting 2026-12-21).
    if let Some(rest) = n.strip_prefix("WezTerm ") {
        let date: String = rest.chars().take(8).collect();
        if date.len() == 8 {
            if let Ok(yyyymmdd) = date.parse::<u32>() {
                return yyyymmdd >= 20261221;
            }
        }
    }
    false
}

/// The numbers in `CSI ? 65 ; 4 ; 6 c`.
fn attributes(text: &str) -> Vec<u16> {
    text.split("\x1b[?")
        .skip(1)
        .filter_map(|rest| rest.split_once('c'))
        // kitty's ends in a `;`, with nothing after it.
        .map(|(nums, _)| nums.split(';').filter_map(|n| n.parse().ok()).collect())
        .next()
        .unwrap_or_default()
}

/// The name in `DCS > | name ST`.
fn name(text: &str) -> Option<String> {
    let (_, rest) = text.split_once("\x1bP>|")?;
    let (name, _) = rest.split_once('\x1b')?;
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    (!name.is_empty()).then_some(name)
}

/// Whether `SHIELD`, written from column one, left the cursor on column three.
fn wide_fe0f(text: &str) -> bool {
    text.split("\x1b[").any(|reply| {
        reply
            .split_once('R')
            .and_then(|(at, _)| at.split_once(';'))
            .is_some_and(|(row, col)| row.parse::<u16>().is_ok() && col == "3")
    })
}

/// A one-cell symbol and the selector that asks for its color emoji.
const SHIELD: &str = "\u{1f6e1}\u{fe0f}";

/// Must be called with the terminal already in raw mode, so the replies are
/// readable rather than being line-buffered into the void.
pub fn probe(indices: &[u8]) -> TermInfo {
    let mut info = TermInfo::default();

    let mut query = String::from("\x1b[16t\x1b]11;?\x07\x1b]10;?\x07");
    for i in indices {
        query.push_str(&format!("\x1b]4;{i};?\x07"));
    }
    // Kitty's own support test, as its documentation gives it: a one-pixel
    // query that stores nothing. A terminal that speaks the protocol answers
    // `ESC _ G i=31;OK`; one that does not drops the APC string silently,
    // and the device-attributes reply below still ends the wait.
    query.push_str("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    // Its name. These two are kept for a program behind a `Canvas`, which
    // would ask them itself and whose answers would arrive as keystrokes.
    query.push_str("\x1b[>0q");
    // How wide it draws the pair cannot be asked, only measured: write it, ask
    // where the cursor is, and clear the line before the first frame.
    query.push_str(&format!("\r{SHIELD}\x1b[6n\r\x1b[K"));
    // A primary-device-attributes request goes LAST and is the finish line:
    // every terminal answers it, and it cannot overtake the replies queued
    // before it. Without a known-final reply the only options are waiting the
    // whole deadline every launch, or guessing how many answers to expect.
    query.push_str("\x1b[c");

    let mut out = std::io::stdout();
    if out.write_all(query.as_bytes()).is_err() || out.flush().is_err() {
        return info;
    }

    let stdin = std::io::stdin();
    let fd = stdin.as_raw_fd();
    let start = Instant::now();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];

    while start.elapsed() < DEADLINE {
        let mut fds = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let left = DEADLINE.saturating_sub(start.elapsed()).as_millis() as i32;
        // SAFETY: one initialised pollfd, count 1, and a non-negative timeout.
        let ready = unsafe { libc::poll(&mut fds, 1, left.max(1)) };
        if ready <= 0 {
            break;
        }
        match stdin.lock().read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        // DA1 arrived: everything queued ahead of it is already in `buf`.
        if da1_arrived(&buf) {
            break;
        }
    }

    let text = String::from_utf8_lossy(&buf);

    // CSI 6 ; height ; width t
    if let Some(rest) = text.split("\x1b[6;").nth(1) {
        let nums: Vec<&str> = rest.split(['t', ';']).collect();
        if nums.len() >= 2 {
            if let (Ok(h), Ok(w)) = (nums[0].parse::<u32>(), nums[1].parse::<u32>()) {
                if w > 0 && h > 0 && w < 100 && h < 200 {
                    info.cell = (w, h);
                    info.measured = true;
                }
            }
        }
    }

    for (marker, slot) in [("\x1b]11;", &mut info.bg), ("\x1b]10;", &mut info.fg)] {
        if let Some(rgb) = text.split(marker).nth(1).and_then(reply_rgb) {
            *slot = rgb;
            info.measured = true;
        }
    }

    info.kitty = kitty_ok(&text);
    info.attributes = attributes(&text);
    info.name = name(&text);
    info.kitty_placeholders = kitty_placeholders_ok(info.kitty, info.name.as_deref());
    info.wide_fe0f = wide_fe0f(&text);

    for part in text.split("\x1b]4;").skip(1) {
        let mut it = part.splitn(2, ';');
        let Some(idx) = it.next().and_then(|s| s.trim().parse::<u8>().ok()) else {
            continue;
        };
        if let Some(rgb) = it.next().and_then(reply_rgb) {
            info.palette.insert(idx, rgb);
        }
    }

    info
}

#[cfg(test)]
mod tests {
    use super::{
        attributes, da1_arrived, kitty_ok, kitty_placeholders_ok, name, parse_rgb, wide_fe0f,
    };

    #[test]
    fn kitty_placeholders_only_on_terminals_that_implement_them() {
        assert!(!kitty_placeholders_ok(false, Some("kitty(0.48.2)")));
        assert!(kitty_placeholders_ok(true, Some("kitty(0.48.2)")));
        assert!(kitty_placeholders_ok(true, Some("ghostty 1.1.0")));
        assert!(!kitty_placeholders_ok(
            true,
            Some("WezTerm 20261209-123456")
        ));
        assert!(kitty_placeholders_ok(true, Some("WezTerm 20261221-150500")));
        assert!(kitty_placeholders_ok(
            true,
            Some("WezTerm 20261221_100355_a699eb69")
        ));
        assert!(!kitty_placeholders_ok(true, None));
    }

    /// The answer wezterm gave, measured, and the silence everything else
    /// gives.
    #[test]
    fn kitty_is_only_what_answered_ok() {
        assert!(kitty_ok("\x1b_Gi=31;OK\x1b\\\x1b[?65;4;6;18;22;52c"));
        assert!(!kitty_ok("\x1b[?65;4;6;18;22;52c"));
        assert!(!kitty_ok("\x1b_Gi=31;EINVAL:bad\x1b\\\x1b[?62c"));
    }

    /// As wezterm answered, measured, and as a terminal that will not say.
    #[test]
    fn what_the_terminal_says_it_is() {
        let said = "\x1bP>|WezTerm 20261209\x1b\\\x1b[?65;4;6;18;22;52c";
        assert_eq!(name(said).as_deref(), Some("WezTerm 20261209"));
        assert_eq!(attributes(said), [65, 4, 6, 18, 22, 52]);
        let kitty = "\x1bP>|kitty(0.48.2)\x1b\\\x1b[?62;52;c";
        assert_eq!(name(kitty).as_deref(), Some("kitty(0.48.2)"));
        assert_eq!(attributes(kitty), [62, 52]);
        assert_eq!(name("\x1b[?62c"), None);
        assert_eq!(attributes("\x1b]11;rgb:cc/cc/cc\x07"), [0u16; 0]);
    }

    /// Column three is two cells. Anything else, silence included, is one.
    #[test]
    fn two_cells_is_only_a_cursor_on_column_three() {
        assert!(wide_fe0f("\x1b[6;22;10t\x1b[1;3R\x1b[?65;4c"));
        assert!(wide_fe0f("\x1b[24;3R"));
        assert!(!wide_fe0f("\x1b[1;2R\x1b[?65;4c"));
        assert!(!wide_fe0f("\x1b[1;13R"));
        assert!(!wide_fe0f("\x1b[6;22;3t\x1b[?65;4c"));
        assert!(!wide_fe0f(""));
    }

    /// The finish line has to be the device-attributes reply itself, whole.
    /// A colour full of `c`s is not it, and neither is the reply's first half
    /// -- stopping there leaves the rest to be read as keystrokes.
    #[test]
    fn only_a_whole_device_attributes_reply_ends_the_wait() {
        assert!(!da1_arrived(b"\x1b]11;rgb:cccc/cccc/cccc\x07"));
        assert!(!da1_arrived(b"\x1b]11;rgb:cccc/cccc/cccc\x07\x1b[?65;4"));
        assert!(da1_arrived(b"\x1b]11;rgb:cccc/cccc/cccc\x07\x1b[?65;4;6c"));
        // Whatever the terminal claims to be: a VT100 answers `?1;2c`, wezterm
        // `?65;...c`, and neither digit is special.
        assert!(da1_arrived(b"\x1b[?1;2c"));
        assert!(da1_arrived(b"\x1b[?42c"));
    }

    /// Terminals answer in whatever channel width they like; all of them mean
    /// the same colour.
    #[test]
    fn rgb_widths_all_scale_to_eight_bits() {
        assert_eq!(parse_rgb("rgb:e0e0/dede/f4f4"), Some([0xe0, 0xde, 0xf4]));
        assert_eq!(parse_rgb("rgb:e0/de/f4"), Some([0xe0, 0xde, 0xf4]));
        assert_eq!(parse_rgb("rgb:f/f/f"), Some([0xff, 0xff, 0xff]));
    }

    #[test]
    fn a_terminator_riding_along_is_not_part_of_the_number() {
        assert_eq!(
            parse_rgb("rgb:2323/2121/3636\x07"),
            Some([0x23, 0x21, 0x36])
        );
    }

    #[test]
    fn nonsense_is_rejected_rather_than_guessed() {
        assert_eq!(parse_rgb("#e0def4"), None);
        assert_eq!(parse_rgb("rgb:"), None);
    }
}
