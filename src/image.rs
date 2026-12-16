//! Pictures, by kitty's graphics protocol: in the pane and on rows.
//!
//! One protocol for both. The pane used iTerm2's until 2026-12-03, which sent
//! the whole picture again on every redraw and let the terminal choose the
//! size; kitty's sends a picture once, places it by name, and fills the box it
//! is given. A terminal that does not answer kitty's query gets no pictures,
//! and every screen says what it has in words as well.
//
// Every picture has an id and every placement of it an id of its own, so a
// placement can be moved or deleted by name. Measured in wezterm 20260707 by
// screenshot, not taken from the spec, and each of these shapes the code
// below:
//
//   * Writing spaces over a placement does NOT erase it. Every placement has
//     to be deleted by id when its row changes or goes.
//   * Placing an id that is already placed makes the picture VANISH, rather
//     than moving it. So a slot is always deleted before it is placed again.
//   * `ESC [ 2 J` deletes every placement. The picture DATA survives it, so a
//     redraw after a clear places again without sending again.
//   * Given only a row count, wezterm keeps the picture's pixel width and
//     stretches it to the height. So both are always sent, and the box is
//     the picture's own shape: `row_pixels` for a row, `pane_box` for the pane.
//   * wezterm answers the support query with your config as it stands, with no
//     `enable_kitty_graphics` in it.

use base64::{engine::general_purpose::STANDARD, Engine};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/// A row's picture is this many cells wide and one row tall.
pub const ROW_CELLS: u16 = 2;

/// The kitty payload limit per escape. Longer data goes in chunks.
const CHUNK: usize = 4096;

/// Whether pictures will be drawn here.
///
/// Asked of the terminal at startup with kitty's own support query (see
/// `probe`), not guessed from `$TERM`: an escape a terminal does not implement
/// is not always ignored, and over ssh or inside `script` a picture can arrive
/// as a screenful of base64. `TUI_IMAGES=off` turns pictures off, for
/// comparing.
pub fn supported() -> bool {
    std::env::var("TUI_IMAGES").as_deref() != Ok("off") && crate::term_info().kitty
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

/// A picture's every placement deleted AND its data freed (`d=I`, upper
/// case). The pane's pictures go this way when the next one replaces them:
/// a contact sheet is a few hundred kilobytes, one per font looked at.
fn free(id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").into_bytes()
}

/// The pane's one placement. Row placements are numbered from their cell
/// (`pid`), which cannot reach this.
const PANE_PID: u32 = u32::MAX;

/// What the terminal holds: which pictures it has, and which is placed where.
#[derive(Default)]
struct Kitty {
    sent: HashSet<u32>,
    /// Screen cell `(x, y)` -> the picture placed there.
    slots: HashMap<(u16, u16), u32>,
    /// The pane's picture, whose data is freed when another replaces it.
    pane: Option<u32>,
    /// Whether that picture is placed now. A clear takes the placement.
    pane_placed: bool,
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

/// The cell box a pane picture fills: `rows` tall, and as wide as its shape
/// says, unless that is wider than `cols`, when it is `cols` wide and as tall
/// as its shape says. `None` when the PNG's size cannot be read.
///
/// Both numbers are sent, because wezterm stretches a picture given one. A
/// picture drawn at the pane's own pixel size (`term_info().cell` times the
/// cells) comes out 1:1.
pub fn pane_box(png: &[u8], cols: u16, rows: u16) -> Option<(u16, u16)> {
    fit(png_size(png)?, crate::term_info().cell, cols, rows)
}

/// Width and height from a PNG's header, which the format puts first.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    Some((be(&png[16..20]), be(&png[20..24])))
}

fn fit(px: (u32, u32), cell: (u32, u32), cols: u16, rows: u16) -> Option<(u16, u16)> {
    let (pw, ph) = (px.0 as u64, px.1 as u64);
    let (cw, ch) = (cell.0.max(1) as u64, cell.1.max(1) as u64);
    if pw == 0 || ph == 0 || cols == 0 || rows == 0 {
        return None;
    }
    // Rounded to the nearest cell: a picture drawn for N cells is N cells.
    let across = |r: u64| (pw * r * ch * 2 + ph * cw) / (ph * cw * 2);
    let down = |c: u64| (ph * c * cw * 2 + pw * ch) / (pw * ch * 2);
    let c = across(rows as u64).max(1);
    if c <= cols as u64 {
        return Some((c as u16, rows));
    }
    let r = down(cols as u64).clamp(1, rows as u64);
    Some((cols, r as u16))
}

/// The bytes that show `png` in the pane at `at`, `cells` in size, or nothing
/// there. The pane's last picture is freed when this one is another.
fn pane_in(k: &mut Kitty, at: (u16, u16), shown: Option<(&[u8], (u16, u16))>) -> Vec<u8> {
    let id = shown.map(|(png, _)| id_of(png));
    let mut out = Vec::new();
    if let Some(old) = k.pane.filter(|old| Some(*old) != id) {
        // Its placements go with it, the rows' too if a row shared it, so
        // they are no longer counted as placed: a row wanting it sends again.
        out.extend(free(old));
        k.sent.remove(&old);
        k.slots.retain(|_, placed| *placed != old);
        k.pane_placed = false;
    } else if k.pane_placed {
        if let Some(old) = k.pane {
            out.extend(delete(old, PANE_PID));
        }
    }
    k.pane = id;
    k.pane_placed = false;
    if let (Some(id), Some((png, (c, r)))) = (id, shown) {
        if k.sent.insert(id) {
            out.extend(transmit(id, png));
        }
        out.extend(format!("\x1b[{};{}H", at.1 + 1, at.0 + 1).into_bytes());
        out.extend(place(id, PANE_PID, c, r));
        k.pane_placed = true;
    }
    out
}

/// `pane_in` on the terminal's own record.
pub(crate) fn pane(at: (u16, u16), shown: Option<(&[u8], (u16, u16))>) -> Vec<u8> {
    match KITTY.lock() {
        Ok(mut k) => pane_in(&mut k, at, shown),
        Err(_) => Vec::new(),
    }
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
    let name = crate::term_info().name.as_deref();
    if let Ok(mut k) = KITTY.lock() {
        cleared_in(&mut k, name.is_some_and(|n| n.starts_with("WezTerm")));
    }
}

/// `keeps` is whether the terminal still has the pictures themselves.
///
/// Measured: wezterm does. kitty frees one that is placed nowhere, and placing
/// it again draws nothing and says nothing, so every avatar went at the first
/// redraw. Anything not known to keep them is sent them again.
fn cleared_in(k: &mut Kitty, keeps: bool) {
    k.slots.clear();
    k.pane_placed = false;
    if !keeps {
        k.sent.clear();
    }
}

/// The alternate screen is being left. Every placement is deleted on the way
/// out, so none is left over the shell, and every picture this process sent
/// is freed, so none is left in the terminal's memory for the life of the
/// tab. Coming back sends again.
pub(crate) fn leaving() -> Vec<u8> {
    match KITTY.lock() {
        Ok(mut k) => leaving_in(&mut k),
        Err(_) => Vec::new(),
    }
}

fn leaving_in(k: &mut Kitty) -> Vec<u8> {
    if k.slots.is_empty() && k.sent.is_empty() && !k.pane_placed {
        return Vec::new();
    }
    let mut out = DELETE_ALL.to_vec();
    let mut sent: Vec<u32> = k.sent.iter().copied().collect();
    sent.sort_unstable();
    for id in sent {
        out.extend(free(id));
    }
    *k = Kitty::default();
    out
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

    /// After a clear a picture is placed again, and sent again first unless
    /// the terminal is one that kept it.
    #[test]
    fn a_clear_sends_again_where_the_data_went_with_it() {
        for (keeps, sends) in [(true, false), (false, true)] {
            let mut k = Kitty::default();
            let png = b"face".to_vec();
            let want = [Want {
                at: (4, 2),
                png: &png,
            }];
            sync_in(&mut k, 0, 40, &want);
            cleared_in(&mut k, keeps);
            let again = text(&sync_in(&mut k, 0, 40, &want));
            assert!(again.contains("a=p,"), "{again:?}");
            assert_eq!(again.contains("a=t,"), sends, "{again:?}");
        }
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
    fn a_pane_picture_keeps_its_shape_inside_the_box() {
        let cell = (10, 20);
        // Drawn at the pane's own pixels: exactly its cells.
        assert_eq!(fit((800, 200), cell, 100, 10), Some((80, 10)));
        // A square avatar six rows tall is twelve cells wide at 10x20.
        assert_eq!(fit((96, 96), cell, 100, 6), Some((12, 6)));
        // Too wide for the pane: as wide as the pane, and shorter.
        assert_eq!(fit((800, 200), cell, 40, 10), Some((40, 5)));
        assert_eq!(fit((0, 200), cell, 40, 10), None);
    }

    #[test]
    fn a_png_says_its_size_and_anything_else_says_nothing() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(300u32.to_be_bytes());
        png.extend(40u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((300, 40)));
        assert_eq!(png_size(b"GIF89a, not a png at all"), None);
    }

    /// The next picture frees the last one's data; the same one again only
    /// places, and a clear in between means nothing to delete.
    #[test]
    fn the_pane_frees_what_it_no_longer_shows() {
        let mut k = Kitty::default();
        let (a, b) = (b"sheet a".to_vec(), b"sheet b".to_vec());
        let first = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10)))));
        assert!(
            first.contains("a=t,") && first.contains("c=40,r=10"),
            "{first:?}"
        );
        assert!(first.contains("\x1b[3;51H"), "{first:?}");

        k.pane_placed = false; // what `cleared` does
        let same = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10)))));
        assert!(!same.contains("a=t,") && !same.contains("a=d"), "{same:?}");

        k.pane_placed = false;
        let next = text(&pane_in(&mut k, (50, 2), Some((&b, (40, 10)))));
        let freed = next.find(&format!("d=I,i={}", id_of(&a))).expect("a freed");
        assert!(freed < next.find("a=t,").expect("b sent"), "{next:?}");

        let gone = text(&pane_in(&mut k, (50, 2), None));
        assert!(gone.contains(&format!("d=I,i={}", id_of(&b))), "{gone:?}");
        assert!(!k.sent.contains(&id_of(&b)) && k.pane.is_none());
    }

    /// Measured: placing a placed id makes it vanish. Drawn twice with no
    /// clear between, the pane deletes its placement first.
    #[test]
    fn a_pane_drawn_twice_without_a_clear_deletes_before_placing() {
        let mut k = Kitty::default();
        let a = b"sheet a".to_vec();
        pane_in(&mut k, (50, 2), Some((&a, (40, 10))));
        let again = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10)))));
        let del = again.find("a=d,d=i").expect("deleted");
        assert!(del < again.find("a=p,").expect("placed"), "{again:?}");
    }

    #[test]
    fn leaving_frees_every_picture_and_forgets_them() {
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
        let out = text(&leaving_in(&mut k));
        assert!(out.starts_with("\x1b_Ga=d,d=a,"), "{out:?}");
        assert!(out.contains(&format!("d=I,i={}", id_of(&png))), "{out:?}");
        assert!(leaving_in(&mut k).is_empty());
    }

    #[test]
    fn ids_are_stable_and_never_zero() {
        assert_eq!(id_of(b"abc"), id_of(b"abc"));
        assert_ne!(id_of(b"abc"), id_of(b"abd"));
        assert_ne!(id_of(b""), 0);
    }
}
