//! Inline images: iTerm2's protocol for the pane, kitty's for rows.
//!
//! The pane half first, then the kitty half, whose header says why rows need
//! the second protocol.
//!
//! Sized in CELLS with preserveAspectRatio so the picture fits the pane it is
//! given rather than assuming a pixel geometry. Only the arguments iTerm2
//! actually defines are sent: an unrecognised key risks the whole sequence
//! being dropped, which takes the picture with it and leaves no clue why.

use base64::{engine::general_purpose::STANDARD, Engine};

/// Sized by HEIGHT in cells, deliberately, with width left to follow.
///
/// Giving both and trusting preserveAspectRatio to fit inside the box is what
/// the first version did, and wezterm binds on the WIDTH instead: a sheet asked
/// for 147x14 cells came back 147 wide and ~31 tall, painted straight over the
/// metrics below it. Height is the dimension a pane can least afford to have
/// guessed, so it is the one that gets stated.
///
/// The caller still clears the region below afterwards — see `app::draw_pane`.
/// Belt and braces, because this is a negotiation with a terminal rather than
/// an API, and the failure mode is an unreadable screen.
pub fn inline(png: &[u8], rows: u16) -> Vec<u8> {
    let b64 = STANDARD.encode(png);
    format!(
        "\x1b]1337;File=inline=1;size={};height={};preserveAspectRatio=1:{}\x07",
        png.len(),
        rows,
        b64
    )
    .into_bytes()
}

/// Whether inline images will be drawn rather than dumped as base64 text.
///
/// The same question `lib/sgr.sh` asks before emitting SGR 6 and
/// `altfont.lua` asks before emitting SGR 5, and it has the same shape: an
/// escape the terminal does not implement is not ignored, it is PRINTED. Over
/// ssh, in GNOME Terminal, inside `script`, an unguarded contact sheet is
/// eighty kilobytes of base64 across the screen.
pub fn supported() -> bool {
    std::env::var("TERM_PROGRAM").as_deref() == Ok("WezTerm")
}

// ─── The kitty graphics protocol, for pictures on ROWS ─────────────────────
//
// The iTerm2 protocol above draws a picture and forgets it: the picture is the
// cells it landed on, and overwriting them is how it goes away. That suits the
// pane, which is drawn whole and cleared whole. It cannot put a picture on a
// row, because rows are redrawn every frame and scroll, and nothing would say
// which picture is where.
//
// Kitty's protocol gives every picture an id and every placement of it an id
// of its own, so a placement can be moved or deleted by name. That is what a
// row needs. Measured in wezterm 20260707 by screenshot, not taken from the
// spec, and each of these shapes the code below:
//
//   * Writing spaces over a placement does NOT erase it. Every placement has
//     to be deleted by id when its row changes or goes.
//   * Placing an id that is already placed makes the picture VANISH, rather
//     than moving it. So a slot is always deleted before it is placed again.
//   * `ESC [ 2 J` deletes every placement. The picture DATA survives it, so a
//     redraw after a clear places again without sending again.
//   * Given only a row count, wezterm keeps the picture's pixel width and
//     stretches it to the height. So both are always sent, and a row's picture
//     is drawn in the shape of its box (`row_pixels`).
//   * wezterm answers the support query with your config as it stands, with no
//     `enable_kitty_graphics` in it.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/// A row's picture is this many cells wide and one row tall.
pub const ROW_CELLS: u16 = 2;

/// The kitty payload limit per escape. Longer data goes in chunks.
const CHUNK: usize = 4096;

/// Whether rows can carry pictures here.
///
/// Asked of the terminal at startup with kitty's own support query (see
/// `probe`), not guessed from `$TERM`. `TUI_IMAGES=off` (or `iterm`) turns it
/// off, for comparing.
pub fn kitty() -> bool {
    match std::env::var("TUI_IMAGES").as_deref() {
        Ok("off") | Ok("iterm") => false,
        _ => crate::term_info().kitty,
    }
}

/// The pixel size a row's picture should be drawn at: `ROW_CELLS` cells by
/// one, as the terminal measured its cells. It is placed into exactly that
/// box and STRETCHED to it, so a picture of any other shape is distorted.
pub fn row_pixels() -> (u32, u32) {
    let (w, h) = crate::term_info().cell;
    (w * ROW_CELLS as u32, h)
}

/// A picture's id: a hash of its bytes, never zero (which kitty reserves).
/// The same bytes are the same picture, so it is sent once per session.
pub fn id_of(png: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in png {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h.max(1)
}

/// Send a PNG's bytes under `id`, in chunks, without placing it. `q=2`: the
/// terminal answers nothing, because an answer would arrive as keystrokes.
fn transmit(id: u32, png: &[u8]) -> Vec<u8> {
    let b64 = STANDARD.encode(png);
    let chunks: Vec<&str> = if b64.is_empty() {
        vec![""]
    } else {
        b64.as_bytes()
            .chunks(CHUNK)
            .map(|c| std::str::from_utf8(c).unwrap_or_default())
            .collect()
    };
    let mut out = Vec::new();
    for (n, chunk) in chunks.iter().enumerate() {
        let more = u8::from(n + 1 < chunks.len());
        let head = if n == 0 {
            format!("a=t,f=100,i={id},q=2,m={more}")
        } else {
            format!("m={more}")
        };
        out.extend_from_slice(format!("\x1b_G{head};{chunk}\x1b\\").as_bytes());
    }
    out
}

/// Place picture `id` at the cursor, as placement `pid`, over `cols` x `rows`
/// cells. `C=1` leaves the cursor where it was.
fn place(id: u32, pid: u32, cols: u16, rows: u16) -> Vec<u8> {
    format!("\x1b_Ga=p,i={id},p={pid},c={cols},r={rows},C=1,q=2\x1b\\").into_bytes()
}

/// Delete one placement, keeping the picture's data for the next.
fn delete(id: u32, pid: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=i,i={id},p={pid},q=2\x1b\\").into_bytes()
}

/// Every placement, deleted. The data stays.
const DELETE_ALL: &[u8] = b"\x1b_Ga=d,d=a,q=2\x1b\\";

/// What the terminal holds: which pictures it has, and which is placed where.
#[derive(Default)]
struct Kitty {
    sent: HashSet<u32>,
    /// Screen cell `(x, y)` -> the picture placed there.
    slots: HashMap<(u16, u16), u32>,
}

static KITTY: LazyLock<Mutex<Kitty>> = LazyLock::new(Mutex::default);

/// A placement id per screen cell, so a slot names its own placement.
fn pid((x, y): (u16, u16)) -> u32 {
    (((y as u32) << 16) | x as u32) + 1
}

/// One picture wanted at a screen cell.
pub(crate) struct Want<'a> {
    pub at: (u16, u16),
    pub png: &'a [u8],
}

/// The bytes that make columns `x0..x1` show exactly `want`, and nothing that
/// is already right. Most frames this is empty.
fn sync_in(k: &mut Kitty, x0: u16, x1: u16, want: &[Want]) -> Vec<u8> {
    let wanted: HashMap<(u16, u16), (u32, &[u8])> =
        want.iter().map(|w| (w.at, (id_of(w.png), w.png))).collect();
    let mut out = Vec::new();
    // Deletes first: re-placing a slot that is still placed makes it vanish.
    let mut stale: Vec<((u16, u16), u32)> = k
        .slots
        .iter()
        .filter(|((x, _), _)| (x0..x1).contains(x))
        .filter(|(at, id)| wanted.get(*at).map(|w| w.0) != Some(**id))
        .map(|(at, id)| (*at, *id))
        .collect();
    stale.sort_unstable();
    for (at, id) in stale {
        out.extend(delete(id, pid(at)));
        k.slots.remove(&at);
    }
    let mut todo: Vec<_> = wanted.into_iter().collect();
    todo.sort_unstable_by_key(|(at, _)| *at);
    for (at, (id, png)) in todo {
        if k.slots.get(&at) == Some(&id) {
            continue;
        }
        if k.sent.insert(id) {
            out.extend(transmit(id, png));
        }
        out.extend(format!("\x1b[{};{}H", at.1 + 1, at.0 + 1).into_bytes());
        out.extend(place(id, pid(at), ROW_CELLS, 1));
        k.slots.insert(at, id);
    }
    out
}

/// `sync_in` on the terminal's own record.
pub(crate) fn sync(x0: u16, x1: u16, want: &[Want]) -> Vec<u8> {
    match KITTY.lock() {
        Ok(mut k) => sync_in(&mut k, x0, x1, want),
        Err(_) => Vec::new(),
    }
}

/// The screen was cleared, which took every placement with it.
pub(crate) fn cleared() {
    if let Ok(mut k) = KITTY.lock() {
        k.slots.clear();
    }
}

/// The alternate screen is being left. Every placement is deleted on the way
/// out, so none is left over the shell, and the data is treated as gone: what
/// the terminal keeps across the swap is not this program's to assume.
pub(crate) fn leaving() -> &'static [u8] {
    match KITTY.lock() {
        Ok(mut k) if !k.slots.is_empty() || !k.sent.is_empty() => {
            *k = Kitty::default();
            DELETE_ALL
        }
        _ => b"",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    #[test]
    fn a_long_picture_goes_in_chunks_and_says_which_is_last() {
        let png = vec![7u8; 5000]; // 6668 base64 bytes: two chunks
        let s = text(&transmit(9, &png));
        let parts: Vec<&str> = s.split("\x1b\\").filter(|p| !p.is_empty()).collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].starts_with("\x1b_Ga=t,f=100,i=9,q=2,m=1;"));
        assert!(parts[1].starts_with("\x1b_Gm=0;"));
    }

    #[test]
    fn the_first_frame_sends_and_places_and_the_next_writes_nothing() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        let want = [Want {
            at: (4, 2),
            png: &png,
        }];
        let first = text(&sync_in(&mut k, 0, 40, &want));
        assert!(first.contains("a=t,"), "{first:?}");
        assert!(first.contains("\x1b[3;5H"), "{first:?}");
        assert!(first.contains(&format!("a=p,i={},p={}", id_of(&png), pid((4, 2)))));
        assert!(sync_in(&mut k, 0, 40, &want).is_empty());
    }

    /// Measured: re-placing a placed slot makes the picture vanish, so a move
    /// deletes first, and the data is not sent twice.
    #[test]
    fn a_picture_that_moves_is_deleted_before_it_is_placed() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        sync_in(
            &mut k,
            0,
            40,
            &[Want {
                at: (4, 2),
                png: &png,
            }],
        );
        let moved = text(&sync_in(
            &mut k,
            0,
            40,
            &[Want {
                at: (4, 3),
                png: &png,
            }],
        ));
        let del = moved.find("a=d,d=i").expect("the old placement goes");
        let put = moved.find("a=p,").expect("the new one comes");
        assert!(del < put, "{moved:?}");
        assert!(!moved.contains("a=t,"), "sent again: {moved:?}");
    }

    /// The list and the sidebar sync separately; one must not delete the
    /// other's pictures.
    #[test]
    fn a_region_leaves_the_other_regions_pictures_alone() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        sync_in(
            &mut k,
            0,
            20,
            &[Want {
                at: (4, 2),
                png: &png,
            }],
        );
        assert!(sync_in(&mut k, 20, 80, &[]).is_empty());
        assert!(text(&sync_in(&mut k, 0, 20, &[])).contains("a=d,d=i"));
    }

    #[test]
    fn after_a_clear_it_places_again_without_sending_again() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        let want = [Want {
            at: (4, 2),
            png: &png,
        }];
        sync_in(&mut k, 0, 40, &want);
        k.slots.clear(); // what `cleared` does
        let again = text(&sync_in(&mut k, 0, 40, &want));
        assert!(
            again.contains("a=p,") && !again.contains("a=t,"),
            "{again:?}"
        );
    }

    #[test]
    fn ids_are_stable_and_never_zero() {
        assert_eq!(id_of(b"abc"), id_of(b"abc"));
        assert_ne!(id_of(b"abc"), id_of(b"abd"));
        assert_ne!(id_of(b""), 0);
    }
}
