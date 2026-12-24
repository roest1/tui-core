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
use std::sync::{Arc, LazyLock, Mutex, Weak};

/// A row's picture is this many cells wide and one row tall.
pub const ROW_CELLS: u16 = 2;

/// The kitty payload limit per escape. Longer data goes in chunks.
const CHUNK: usize = 4096;

/// The Kitty graphics protocol Unicode placeholder character (`U+10EEEE`).
pub const PLACEHOLDER: char = '\u{10EEEE}';

/// Kitty's `rowcolumn-diacritics` table: index `n` is the combining mark that
/// encodes row or column `n` on a `U+10EEEE` placeholder cell.
#[rustfmt::skip]
const DIACRITICS: &[u32] = &[
    0x00305, 0x0030d, 0x0030e, 0x00310, 0x00312, 0x0033d, 0x0033e, 0x0033f, 0x00346, 0x0034a, 0x0034b, 0x0034c,
    0x00350, 0x00351, 0x00352, 0x00357, 0x0035b, 0x00363, 0x00364, 0x00365, 0x00366, 0x00367, 0x00368, 0x00369,
    0x0036a, 0x0036b, 0x0036c, 0x0036d, 0x0036e, 0x0036f, 0x00483, 0x00484, 0x00485, 0x00486, 0x00487, 0x00592,
    0x00593, 0x00594, 0x00595, 0x00597, 0x00598, 0x00599, 0x0059c, 0x0059d, 0x0059e, 0x0059f, 0x005a0, 0x005a1,
    0x005a8, 0x005a9, 0x005ab, 0x005ac, 0x005af, 0x005c4, 0x00610, 0x00611, 0x00612, 0x00613, 0x00614, 0x00615,
    0x00616, 0x00617, 0x00657, 0x00658, 0x00659, 0x0065a, 0x0065b, 0x0065d, 0x0065e, 0x006d6, 0x006d7, 0x006d8,
    0x006d9, 0x006da, 0x006db, 0x006dc, 0x006df, 0x006e0, 0x006e1, 0x006e2, 0x006e4, 0x006e7, 0x006e8, 0x006eb,
    0x006ec, 0x00730, 0x00732, 0x00733, 0x00735, 0x00736, 0x0073a, 0x0073d, 0x0073f, 0x00740, 0x00741, 0x00743,
    0x00745, 0x00747, 0x00749, 0x0074a, 0x007eb, 0x007ec, 0x007ed, 0x007ee, 0x007ef, 0x007f0, 0x007f1, 0x007f3,
    0x00816, 0x00817, 0x00818, 0x00819, 0x0081b, 0x0081c, 0x0081d, 0x0081e, 0x0081f, 0x00820, 0x00821, 0x00822,
    0x00823, 0x00825, 0x00826, 0x00827, 0x00829, 0x0082a, 0x0082b, 0x0082c, 0x0082d, 0x00951, 0x00953, 0x00954,
    0x00f82, 0x00f83, 0x00f86, 0x00f87, 0x0135d, 0x0135e, 0x0135f, 0x017dd, 0x0193a, 0x01a17, 0x01a75, 0x01a76,
    0x01a77, 0x01a78, 0x01a79, 0x01a7a, 0x01a7b, 0x01a7c, 0x01b6b, 0x01b6d, 0x01b6e, 0x01b6f, 0x01b70, 0x01b71,
    0x01b72, 0x01b73, 0x01cd0, 0x01cd1, 0x01cd2, 0x01cda, 0x01cdb, 0x01ce0, 0x01dc0, 0x01dc1, 0x01dc3, 0x01dc4,
    0x01dc5, 0x01dc6, 0x01dc7, 0x01dc8, 0x01dc9, 0x01dcb, 0x01dcc, 0x01dd1, 0x01dd2, 0x01dd3, 0x01dd4, 0x01dd5,
    0x01dd6, 0x01dd7, 0x01dd8, 0x01dd9, 0x01dda, 0x01ddb, 0x01ddc, 0x01ddd, 0x01dde, 0x01ddf, 0x01de0, 0x01de1,
    0x01de2, 0x01de3, 0x01de4, 0x01de5, 0x01de6, 0x01dfe, 0x020d0, 0x020d1, 0x020d4, 0x020d5, 0x020d6, 0x020d7,
    0x020db, 0x020dc, 0x020e1, 0x020e7, 0x020e9, 0x020f0, 0x02cef, 0x02cf0, 0x02cf1, 0x02de0, 0x02de1, 0x02de2,
    0x02de3, 0x02de4, 0x02de5, 0x02de6, 0x02de7, 0x02de8, 0x02de9, 0x02dea, 0x02deb, 0x02dec, 0x02ded, 0x02dee,
    0x02def, 0x02df0, 0x02df1, 0x02df2, 0x02df3, 0x02df4, 0x02df5, 0x02df6, 0x02df7, 0x02df8, 0x02df9, 0x02dfa,
    0x02dfb, 0x02dfc, 0x02dfd, 0x02dfe, 0x02dff, 0x0a66f, 0x0a67c, 0x0a67d, 0x0a6f0, 0x0a6f1, 0x0a8e0, 0x0a8e1,
    0x0a8e2, 0x0a8e3, 0x0a8e4, 0x0a8e5, 0x0a8e6, 0x0a8e7, 0x0a8e8, 0x0a8e9, 0x0a8ea, 0x0a8eb, 0x0a8ec, 0x0a8ed,
    0x0a8ee, 0x0a8ef, 0x0a8f0, 0x0a8f1, 0x0aab0, 0x0aab2, 0x0aab3, 0x0aab7, 0x0aab8, 0x0aabe, 0x0aabf, 0x0aac1,
    0x0fe20, 0x0fe21, 0x0fe22, 0x0fe23, 0x0fe24, 0x0fe25, 0x0fe26, 0x10a0f, 0x10a38, 0x1d185, 0x1d186, 0x1d187,
    0x1d188, 0x1d189, 0x1d1aa, 0x1d1ab, 0x1d1ac, 0x1d1ad, 0x1d242, 0x1d243, 0x1d244,
];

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

/// Whether Kitty Unicode placeholders (`U=1` + `U+10EEEE`) will be used.
///
/// Controlled by `TUI_IMAGES`: `off` or `direct` disables placeholders,
/// `placeholders` forces them whenever `kitty` is supported, and anything else
/// uses `term_info().kitty_placeholders`.
pub fn placeholders_supported() -> bool {
    match std::env::var("TUI_IMAGES").as_deref() {
        Ok("off") | Ok("direct") => false,
        Ok("placeholders") => crate::term_info().kitty,
        _ => crate::term_info().kitty_placeholders,
    }
}

/// The pixel size a row's picture should be drawn at: `ROW_CELLS` cells by
/// one, as the terminal measured its cells. It is placed into exactly that
/// box and STRETCHED to it, so a picture of any other shape is distorted.
pub fn row_pixels() -> (u32, u32) {
    let (w, h) = crate::term_info().cell;
    (w * ROW_CELLS as u32, h)
}

/// A picture's id: a 24-bit hash of its bytes, never zero (which kitty
/// reserves). Keeping it within 24 bits lets Unicode placeholder cells carry
/// the whole id in their truecolor foreground without needing a third
/// diacritic. The same bytes are the same picture, so it is sent once per
/// session.
pub fn id_of(png: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in png {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h & 0x00ff_ffff).max(1)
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

/// Register a Kitty virtual placement (`U=1`) for picture `id` spanning
/// `cols` x `rows` cells. Does not draw anything or move the cursor; cells
/// referencing `id` via `U+10EEEE` display the corresponding tile.
fn virtual_place(id: u32, cols: u16, rows: u16) -> Vec<u8> {
    format!("\x1b_Ga=p,U=1,i={id},c={cols},r={rows},q=2\x1b\\").into_bytes()
}

/// Encode one row (`row`, 0-based) of `cols` Kitty Unicode placeholder cells
/// for 24-bit image `id`. Foreground truecolor carries `id`; each cell carries
/// `U+10EEEE` + row diacritic + column diacritic, then resets foreground color.
pub fn placeholder_row(id: u32, row: u16, cols: u16) -> String {
    let r = (id >> 16) & 0xff;
    let g = (id >> 8) & 0xff;
    let b = id & 0xff;
    let row_d = DIACRITICS
        .get(row as usize)
        .and_then(|&cp| char::from_u32(cp));
    let mut s = format!("\x1b[38;2;{r};{g};{b}m");
    for col in 0..cols {
        s.push(PLACEHOLDER);
        if let Some(rd) = row_d {
            s.push(rd);
            if let Some(cd) = DIACRITICS
                .get(col as usize)
                .and_then(|&cp| char::from_u32(cp))
            {
                s.push(cd);
            }
        }
    }
    s.push_str("\x1b[39m");
    s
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
    /// Virtual placements (`U=1`) registered in the terminal: `id -> (cols, rows)`.
    virtuals: HashMap<u32, (u16, u16)>,
    /// Screen cell `(x, y)` -> the picture placed there.
    slots: HashMap<(u16, u16), u32>,
    /// The pane's picture, whose data is freed when another replaces it.
    pane: Option<u32>,
    /// Whether that picture is placed now. A clear takes the placement.
    pane_placed: bool,
    /// The pictures handed out by `tiles`, by id.
    tiled: HashMap<u32, Tiled>,
    /// Counts what `tiled_in` drew, so that the longest unseen goes first.
    clock: u64,
}

/// A picture that is part of a screen's text.
struct Tiled {
    /// The whole hash of the bytes and the box. The id is 24 bits of it, and a
    /// thousand pictures share one about once in thirty sessions.
    hash: u64,
    /// The screen's. When it lets go of the picture there is nothing to send.
    png: Weak<Vec<u8>>,
    cells: (u16, u16),
    /// What it takes in the terminal: four bytes a pixel, whatever the PNG was.
    bytes: usize,
    /// `Kitty::clock` when it was last on the screen.
    seen: u64,
}

/// How much the pictures in lines may take in the terminal together. What goes
/// is what was longest unseen. wezterm will not do this: past 320 MB it frees
/// only pictures with no placement, and these keep theirs, so without a limit a
/// long list of them grows for as long as the tab is open (its source, read
/// 2026-12-22). Well under 320, so that its other pictures are not freed either.
const TILED_BYTES: usize = 128 << 20;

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
fn sync_in(k: &mut Kitty, x0: u16, x1: u16, want: &[Want], use_placeholders: bool) -> Vec<u8> {
    let wanted: HashMap<(u16, u16), (u32, &[u8])> =
        want.iter().map(|w| (w.at, (id_of(w.png), w.png))).collect();
    let mut out = Vec::new();
    if use_placeholders {
        // With Unicode placeholders, overwriting a row with spaces erases the
        // image cell automatically, so no `a=d` delete dance is needed. We
        // still emit the placeholder text for every wanted slot because a row
        // repaint (e.g. reticle or highlight change) may have blanked it.
        k.slots.retain(|(x, _), _| !(x0..x1).contains(x));
        let mut todo: Vec<_> = wanted.into_iter().collect();
        todo.sort_unstable_by_key(|(at, _)| *at);
        for (at, (id, png)) in todo {
            if k.sent.insert(id) {
                out.extend(transmit(id, png));
            }
            if k.virtuals.get(&id) != Some(&(ROW_CELLS, 1)) {
                out.extend(virtual_place(id, ROW_CELLS, 1));
                k.virtuals.insert(id, (ROW_CELLS, 1));
            }
            out.extend(format!("\x1b[{};{}H", at.1 + 1, at.0 + 1).into_bytes());
            out.extend(placeholder_row(id, 0, ROW_CELLS).into_bytes());
            k.slots.insert(at, id);
        }
        return out;
    }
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

/// `rgba`, four bytes a pixel and `width` pixels a row, as a PNG.
///
/// Not compressed: it is for pictures of a cell or two that are drawn here
/// (a box's corner), and a deflate of its own or a crate for one is more than
/// a few hundred bytes are worth. `rgba` that is not whole rows is cut to the
/// rows it has.
pub(crate) fn png(width: u32, rgba: &[u8]) -> Vec<u8> {
    let row = width as usize * 4;
    let height = rgba.len().checked_div(row).unwrap_or(0);
    // Every row after a filter byte that says it is as it stands.
    let mut raw = Vec::with_capacity(height * (row + 1));
    for pixels in rgba.chunks_exact(row.max(1)).take(height) {
        raw.push(0);
        raw.extend_from_slice(pixels);
    }
    // zlib around stored blocks, each at most the 65535 bytes its length holds.
    let mut data = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(0xffff).collect();
    for (n, block) in blocks.iter().enumerate() {
        let len = block.len() as u16;
        data.push(u8::from(n + 1 == blocks.len()));
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&(!len).to_le_bytes());
        data.extend_from_slice(block);
    }
    if blocks.is_empty() {
        data.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65521;
        (a, (b + a) % 65521)
    });
    data.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let crc = |bytes: &[u8]| {
        !bytes.iter().fold(!0u32, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |c, _| {
                (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1))
            })
        })
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], body: &[u8]| {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let named = [name.as_slice(), body].concat();
        out.extend_from_slice(&named);
        out.extend_from_slice(&crc(&named).to_be_bytes());
    };
    // Eight bits a channel, color and alpha: type 6.
    let mut header = [width.to_be_bytes(), (height as u32).to_be_bytes()].concat();
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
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
fn pane_in(
    k: &mut Kitty,
    at: (u16, u16),
    shown: Option<(&[u8], (u16, u16))>,
    use_placeholders: bool,
) -> Vec<u8> {
    let id = shown.map(|(png, _)| id_of(png));
    let mut out = Vec::new();
    if let Some(old) = k.pane.filter(|old| Some(*old) != id) {
        // Its placements go with it, the rows' too if a row shared it, so
        // they are no longer counted as placed: a row wanting it sends again.
        out.extend(free(old));
        k.sent.remove(&old);
        k.virtuals.remove(&old);
        k.slots.retain(|_, placed| *placed != old);
        k.pane_placed = false;
    } else if !use_placeholders && k.pane_placed {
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
        if use_placeholders {
            if k.virtuals.get(&id) != Some(&(c, r)) {
                out.extend(virtual_place(id, c, r));
                k.virtuals.insert(id, (c, r));
            }
            for row in 0..r {
                out.extend(format!("\x1b[{};{}H", at.1 + row + 1, at.0 + 1).into_bytes());
                out.extend(placeholder_row(id, row, c).into_bytes());
            }
        } else {
            out.extend(format!("\x1b[{};{}H", at.1 + 1, at.0 + 1).into_bytes());
            out.extend(place(id, PANE_PID, c, r));
        }
        k.pane_placed = true;
    }
    out
}

/// `png` as text: `rows` lines, each `cols` cells wide, to go in a `Row::label`
/// or in `Pane::lines`, alone or among words. A picture that scrolls with the
/// text around it, where `Row::pictured` is one row and `Pane::image` stays put.
///
/// `app` sends the picture when a line of it is about to be drawn, and again
/// after whatever took it from the terminal. Ask `pane_box` for a box of its own
/// shape: in another, one terminal stretches it and the next leaves a margin.
///
/// Keep `png` for as long as the lines are used: without it they draw blank. And
/// keep the lines, because this reads every byte of the picture.
///
/// `None` where the terminal has no placeholders (`placeholders_supported`), and
/// for a box that is empty or larger than they can count to, 297 each way.
pub fn tiles(png: &Arc<Vec<u8>>, cols: u16, rows: u16) -> Option<Vec<String>> {
    if !placeholders_supported() {
        return None;
    }
    tiles_in(&mut *KITTY.lock().ok()?, png, cols, rows)
}

fn tiles_in(k: &mut Kitty, png: &Arc<Vec<u8>>, cols: u16, rows: u16) -> Option<Vec<String>> {
    let most = DIACRITICS.len();
    if cols == 0 || rows == 0 || cols as usize > most || rows as usize > most {
        return None;
    }
    // The box is part of the name: a picture has one virtual placement, and at
    // two sizes it would be drawn at the later one in both places.
    let boxed = [cols.to_le_bytes(), rows.to_le_bytes()].concat();
    let hash = png
        .iter()
        .chain(&boxed)
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| {
            (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let mut id = (hash & 0x00ff_ffff).max(1) as u32;
    // Taken by another picture: the next one that is free.
    while match k.tiled.get(&id) {
        Some(other) => other.hash != hash,
        None => k.sent.contains(&id),
    } {
        id = (id + 1) & 0x00ff_ffff;
        id = id.max(1);
    }
    let seen = k.clock;
    let bytes = png_size(png).map_or(png.len(), |(w, h)| w as usize * h as usize * 4);
    let tiled = k.tiled.entry(id).or_insert(Tiled {
        hash,
        png: Weak::new(),
        cells: (cols, rows),
        bytes,
        seen,
    });
    tiled.png = Arc::downgrade(png);
    Some((0..rows).map(|r| placeholder_row(id, r, cols)).collect())
}

/// The ids of the pictures `line` has a piece of.
fn ids_on(line: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    // Almost every line of almost every frame ends here.
    if !line.contains(PLACEHOLDER) {
        return ids;
    }
    for part in line.split("\x1b[38;2;").skip(1) {
        let Some((color, rest)) = part.split_once('m') else {
            continue;
        };
        let rgb: Vec<u8> = color.split(';').filter_map(|n| n.parse().ok()).collect();
        if let ([r, g, b], true) = (rgb.as_slice(), rest.starts_with(PLACEHOLDER)) {
            let id = u32::from_be_bytes([0, *r, *g, *b]);
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// What to send before drawing `line`, so that the terminal has its pictures.
/// Most lines this is empty.
///
/// Called for every line on the screen in every frame, drawn again or not: it is
/// also how a picture that is still in view is known to be.
fn tiled_in(k: &mut Kitty, line: &str, most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for id in ids_on(line) {
        k.clock += 1;
        let Some(tiled) = k.tiled.get_mut(&id) else {
            continue;
        };
        tiled.seen = k.clock;
        let cells = tiled.cells;
        if !k.sent.contains(&id) {
            let Some(png) = tiled.png.upgrade() else {
                continue;
            };
            out.extend(make_room(k, id, most));
            out.extend(transmit(id, &png));
            k.sent.insert(id);
        }
        if k.virtuals.insert(id, cells) != Some(cells) {
            out.extend(virtual_place(id, cells.0, cells.1));
        }
    }
    out
}

/// Free the pictures in lines that were longest unseen, until `id` fits in
/// `most` bytes with the rest.
fn make_room(k: &mut Kitty, id: u32, most: usize) -> Vec<u8> {
    let mut held: Vec<(u64, u32, usize)> = k
        .tiled
        .iter()
        .filter(|(at, _)| k.sent.contains(at))
        .map(|(at, tiled)| (tiled.seen, *at, tiled.bytes))
        .collect();
    held.sort_unstable();
    let new = k.tiled.get(&id).map_or(0, |tiled| tiled.bytes);
    let mut total = new + held.iter().map(|(_, _, bytes)| bytes).sum::<usize>();
    let mut out = Vec::new();
    for (_, old, bytes) in held {
        if total <= most {
            break;
        }
        out.extend(free(old));
        k.sent.remove(&old);
        k.virtuals.remove(&old);
        total -= bytes;
    }
    // Named by nothing and held by nobody: the id can go to another picture.
    let sent = &k.sent;
    k.tiled
        .retain(|at, tiled| *at == id || sent.contains(at) || tiled.png.strong_count() > 0);
    out
}

/// `tiled_in` on the terminal's own record.
pub(crate) fn before_line(line: &str) -> Vec<u8> {
    if !line.contains(PLACEHOLDER) {
        return Vec::new();
    }
    match KITTY.lock() {
        Ok(mut k) => tiled_in(&mut k, line, TILED_BYTES),
        Err(_) => Vec::new(),
    }
}

/// Whether `c` is one of the marks that say which piece of a picture a
/// `PLACEHOLDER` is. They take no cell there, and some of them would elsewhere.
pub(crate) fn is_mark(c: char) -> bool {
    DIACRITICS.binary_search(&(c as u32)).is_ok()
}

/// `pane_in` on the terminal's own record.
pub(crate) fn pane(at: (u16, u16), shown: Option<(&[u8], (u16, u16))>) -> Vec<u8> {
    let use_ph = placeholders_supported();
    match KITTY.lock() {
        Ok(mut k) => pane_in(&mut k, at, shown, use_ph),
        Err(_) => Vec::new(),
    }
}

/// `sync_in` on the terminal's own record.
pub(crate) fn sync(x0: u16, x1: u16, want: &[Want]) -> Vec<u8> {
    let use_ph = placeholders_supported();
    match KITTY.lock() {
        Ok(mut k) => sync_in(&mut k, x0, x1, want, use_ph),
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
    k.virtuals.clear();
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
    // What a screen holds lines of is still what those lines name.
    *k = Kitty {
        tiled: std::mem::take(&mut k.tiled),
        clock: k.clock,
        ..Kitty::default()
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture made here is one any reader of the format takes: its size
    /// where `png_size` looks, its pixels stored whole, and each chunk's
    /// checksum the one the format gives (the end chunk's is always this).
    #[test]
    fn a_png_made_here_is_well_formed() {
        let rgba: Vec<u8> = (0..3 * 2 * 4).collect();
        let made = png(3, &rgba);
        assert_eq!(png_size(&made), Some((3, 2)));
        assert!(made.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"));
        // The rows, each after its filter byte, inside one stored block.
        let stored: Vec<u8> = rgba
            .chunks(12)
            .flat_map(|row| [&[0], row].concat())
            .collect();
        let from = made.windows(4).position(|w| w == b"IDAT").unwrap() + 4;
        assert_eq!(&made[from..from + 2], [0x78, 0x01]);
        assert_eq!(&made[from + 2..from + 7], [1, 26, 0, !26, 0xff]);
        assert_eq!(&made[from + 7..from + 7 + 26], stored);
    }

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
        let first = text(&sync_in(&mut k, 0, 40, &want, false));
        assert!(first.contains("a=t,"), "{first:?}");
        assert!(first.contains("\x1b[3;5H"), "{first:?}");
        assert!(first.contains(&format!("a=p,i={},p={}", id_of(&png), pid((4, 2)))));
        assert!(sync_in(&mut k, 0, 40, &want, false).is_empty());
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
            sync_in(&mut k, 0, 40, &want, false);
            cleared_in(&mut k, keeps);
            let again = text(&sync_in(&mut k, 0, 40, &want, false));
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
            false,
        );
        let moved = text(&sync_in(
            &mut k,
            0,
            40,
            &[Want {
                at: (4, 3),
                png: &png,
            }],
            false,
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
            false,
        );
        assert!(sync_in(&mut k, 20, 80, &[], false).is_empty());
        assert!(text(&sync_in(&mut k, 0, 20, &[], false)).contains("a=d,d=i"));
    }

    #[test]
    fn after_a_clear_it_places_again_without_sending_again() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        let want = [Want {
            at: (4, 2),
            png: &png,
        }];
        sync_in(&mut k, 0, 40, &want, false);
        k.slots.clear(); // what `cleared` does
        let again = text(&sync_in(&mut k, 0, 40, &want, false));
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
        let first = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10))), false));
        assert!(
            first.contains("a=t,") && first.contains("c=40,r=10"),
            "{first:?}"
        );
        assert!(first.contains("\x1b[3;51H"), "{first:?}");

        k.pane_placed = false; // what `cleared` does
        let same = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10))), false));
        assert!(!same.contains("a=t,") && !same.contains("a=d"), "{same:?}");

        k.pane_placed = false;
        let next = text(&pane_in(&mut k, (50, 2), Some((&b, (40, 10))), false));
        let freed = next.find(&format!("d=I,i={}", id_of(&a))).expect("a freed");
        assert!(freed < next.find("a=t,").expect("b sent"), "{next:?}");

        let gone = text(&pane_in(&mut k, (50, 2), None, false));
        assert!(gone.contains(&format!("d=I,i={}", id_of(&b))), "{gone:?}");
        assert!(!k.sent.contains(&id_of(&b)) && k.pane.is_none());
    }

    /// Measured: placing a placed id makes it vanish. Drawn twice with no
    /// clear between, the pane deletes its placement first.
    #[test]
    fn a_pane_drawn_twice_without_a_clear_deletes_before_placing() {
        let mut k = Kitty::default();
        let a = b"sheet a".to_vec();
        pane_in(&mut k, (50, 2), Some((&a, (40, 10))), false);
        let again = text(&pane_in(&mut k, (50, 2), Some((&a, (40, 10))), false));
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
            false,
        );
        let out = text(&leaving_in(&mut k));
        assert!(out.starts_with("\x1b_Ga=d,d=a,"), "{out:?}");
        assert!(out.contains(&format!("d=I,i={}", id_of(&png))), "{out:?}");
        assert!(leaving_in(&mut k).is_empty());
    }

    #[test]
    fn ids_are_stable_nonzero_and_24_bit() {
        assert_eq!(id_of(b"abc"), id_of(b"abc"));
        assert_ne!(id_of(b"abc"), id_of(b"abd"));
        assert_ne!(id_of(b""), 0);
        assert!(id_of(b"abc") <= 0x00ff_ffff);
        assert!(id_of(b"") <= 0x00ff_ffff);
    }

    #[test]
    fn unicode_placeholders_sync_without_delete_dance() {
        let mut k = Kitty::default();
        let png = b"face".to_vec();
        let id = id_of(&png);
        let first = text(&sync_in(
            &mut k,
            0,
            40,
            &[Want {
                at: (4, 2),
                png: &png,
            }],
            true,
        ));
        assert!(first.contains(&format!("a=t,f=100,i={id}")), "{first:?}");
        assert!(
            first.contains(&format!("a=p,U=1,i={id},c={ROW_CELLS},r=1")),
            "{first:?}"
        );
        assert!(first.contains(PLACEHOLDER), "{first:?}");
        assert!(!first.contains("a=d,"), "{first:?}");

        // Moving to another row neither re-sends PNG nor deletes old slot.
        let moved = text(&sync_in(
            &mut k,
            0,
            40,
            &[Want {
                at: (4, 3),
                png: &png,
            }],
            true,
        ));
        assert!(!moved.contains("a=t,"), "{moved:?}");
        assert!(!moved.contains("a=p,U=1"), "{moved:?}");
        assert!(!moved.contains("a=d,"), "{moved:?}");
        assert!(moved.contains("\x1b[4;5H"), "{moved:?}");
        assert!(moved.contains(PLACEHOLDER), "{moved:?}");
    }

    #[test]
    fn unicode_placeholders_pane_draws_each_row_and_frees_on_replace() {
        let mut k = Kitty::default();
        let (a, b) = (b"sheet a".to_vec(), b"sheet b".to_vec());
        let first = text(&pane_in(&mut k, (10, 2), Some((&a, (4, 3))), true));
        assert!(first.contains("a=t,"), "{first:?}");
        assert!(first.contains("a=p,U=1,"), "{first:?}");
        assert!(first.contains("\x1b[3;11H"), "{first:?}");
        assert!(first.contains("\x1b[4;11H"), "{first:?}");
        assert!(first.contains("\x1b[5;11H"), "{first:?}");

        let next = text(&pane_in(&mut k, (10, 2), Some((&b, (4, 3))), true));
        assert!(next.contains(&format!("d=I,i={}", id_of(&a))), "{next:?}");
        assert!(!k.virtuals.contains_key(&id_of(&a)));
        assert!(k.virtuals.contains_key(&id_of(&b)));
    }

    fn pic(name: &str) -> Arc<Vec<u8>> {
        Arc::new(name.as_bytes().to_vec())
    }

    #[test]
    fn a_picture_in_lines_is_sent_when_a_line_of_it_is_drawn() {
        let mut k = Kitty::default();
        let png = pic("one");
        let lines = tiles_in(&mut k, &png, 6, 4).expect("valid size");
        assert_eq!(lines.len(), 4);
        for line in &lines {
            assert_eq!(crate::width::width(line), 6);
        }
        let row = format!("words {} and more", lines[2]);
        let first = text(&tiled_in(&mut k, &row, 1000));
        assert!(first.contains("a=t,f=100"), "{first:?}");
        assert!(first.contains("a=p,U=1"), "{first:?}");
        assert!(first.contains("c=6,r=4"), "{first:?}");
        assert!(tiled_in(&mut k, &lines[3], 1000).is_empty());
        assert!(tiled_in(&mut k, "plain", 1000).is_empty());

        // After a clear it is placed again, and sent again where it was lost.
        cleared_in(&mut k, true);
        let again = text(&tiled_in(&mut k, &row, 1000));
        assert!(
            !again.contains("a=t,") && again.contains("U=1"),
            "{again:?}"
        );
        cleared_in(&mut k, false);
        assert!(text(&tiled_in(&mut k, &row, 1000)).contains("a=t,"));

        // Leaving the screen frees it, and the same lines still name it.
        assert!(text(&leaving_in(&mut k)).contains("a=d,d=I"));
        assert!(text(&tiled_in(&mut k, &row, 1000)).contains("a=t,"));

        assert!(tiles_in(&mut k, &png, 0, 4).is_none());
        assert!(tiles_in(&mut k, &png, 6, 298).is_none());
    }

    #[test]
    fn one_picture_at_two_sizes_is_two_pictures() {
        let mut k = Kitty::default();
        let png = pic("one");
        let small = tiles_in(&mut k, &png, 2, 1).unwrap();
        let large = tiles_in(&mut k, &png, 6, 3).unwrap();
        assert_ne!(ids_on(&small[0]), ids_on(&large[0]));
        assert_eq!(tiles_in(&mut k, &png, 2, 1).unwrap(), small);
        assert_eq!(ids_on(&format!("{} x {}", small[0], large[1])).len(), 2);
    }

    #[test]
    fn a_taken_id_goes_to_no_second_picture() {
        let mut k = Kitty::default();
        let one = pic("one");
        let id = ids_on(&tiles_in(&mut k, &one, 2, 1).unwrap()[0])[0];
        k.tiled.get_mut(&id).unwrap().hash ^= 1 << 40;
        let next = ids_on(&tiles_in(&mut k, &one, 2, 1).unwrap()[0])[0];
        assert_eq!(next, id + 1);
    }

    #[test]
    fn the_longest_unseen_picture_makes_room() {
        let mut k = Kitty::default();
        // Not PNGs, so each counts as its own four bytes.
        let pics: Vec<_> = ["aaaa", "bbbb", "cccc"].iter().map(|n| pic(n)).collect();
        let lines: Vec<String> = pics
            .iter()
            .map(|p| tiles_in(&mut k, p, 2, 1).unwrap().remove(0))
            .collect();
        let id = |n: usize| ids_on(&lines[n])[0];
        tiled_in(&mut k, &lines[0], 8);
        tiled_in(&mut k, &lines[1], 8);
        tiled_in(&mut k, &lines[0], 8); // still in view
        let third = text(&tiled_in(&mut k, &lines[2], 8));
        assert!(
            third.contains(&format!("a=d,d=I,i={},", id(1))),
            "{third:?}"
        );
        assert!(!third.contains(&format!("a=d,d=I,i={},", id(0))));
        // And it comes back when it is scrolled to.
        assert!(text(&tiled_in(&mut k, &lines[1], 8)).contains("a=t,"));
    }

    #[test]
    fn a_picture_let_go_of_is_not_sent() {
        let mut k = Kitty::default();
        let line = tiles_in(&mut k, &pic("gone"), 2, 1).unwrap().remove(0);
        assert!(tiled_in(&mut k, &line, 1000).is_empty());
    }

    #[test]
    fn the_marks_are_in_order_for_is_mark() {
        assert!(DIACRITICS.is_sorted());
        assert!(is_mark('\u{305}') && !is_mark('a'));
    }
}
