//! How many terminal cells a string actually occupies.
//!
//! ## Why this exists rather than `.chars().count()`
//!
//! A terminal is a fixed grid and most characters take one cell, so counting
//! characters is right until it is not. Emoji are East Asian **Wide**: `✅` is
//! one `char` and TWO cells. Every piece of layout here -- truncating a label
//! to fit, reserving room for a badge, deciding whether the tab strip has run
//! out of width -- was counting characters, so an emoji anywhere in a
//! fixed-width column silently shifted everything after it by one cell per
//! emoji.
//!
//! The first answer to that was to ban emoji from columns. That was the wrong
//! trade: the glyphs carry colour and meaning that a word does not, which is
//! precisely why the fzf implementation used them. The right answer is to
//! measure properly, which is this file.
//!
//! ## Why not the `unicode-width` crate
//!
//! It is a dependency and its own release cycle for what comes to two tables:
//! Unicode's emoji-presentation blocks, wide by default with no variation
//! selector needed, and East Asian text, which arrives in titles and names other
//! people wrote. Those blocks are whole and settled, so they are a dozen ranges.
//! Both are what wezterm draws, measured by asking it where the cursor went
//! (20261214, 2026-12-22).
//!
//! Not in here: the marks of other scripts that are drawn on the letter before
//! them (Arabic, Hebrew, Thai, Devanagari), which are counted as a cell each.
//! If a screen ever needs those, swap this for the crate. The signature is the
//! same and the call sites would not change.

/// `s` with everything that could DRIVE the terminal taken out.
///
/// A screen draws text it was handed -- a branch name, a pull request's title,
/// a line of a CI log -- and whoever wrote that text chose its bytes. A
/// terminal obeys what it is sent: `ESC ] 52` sets the clipboard, `ESC [ 2 J`
/// clears the screen, a carriage return moves the cursor into the list beside
/// the pane. So `app` passes everything a screen gives it through here on the
/// way out, and a screen cannot forget to.
///
/// Kept: colours, which screens use on purpose -- `ESC [ ... m` with nothing
/// in it but digits, `;` and `:`. Dropped: every other escape sequence, whole,
/// and every control character. A tab becomes a space, since the terminal
/// would otherwise jump to a tab stop the layout knows nothing about.
///
/// An allowlist, not a list of what is dangerous. The second would need to
/// be complete, about every terminal.
pub fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.chars().any(char::is_control) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // CSI: parameters, then one final byte that says what it is.
                Some('[') => {
                    let mut params = String::new();
                    let last = chars.by_ref().find(|&p| {
                        let done = ('\x40'..='\x7e').contains(&p);
                        if !done {
                            params.push(p);
                        }
                        done
                    });
                    let colour = params
                        .chars()
                        .all(|p| p.is_ascii_digit() || p == ';' || p == ':');
                    if last == Some('m') && colour {
                        out.push_str("\x1b[");
                        out.push_str(&params);
                        out.push('m');
                    }
                }
                // The ones that carry a string: OSC, DCS, SOS, PM, APC. Gone
                // up to the bell or the `ESC \` that ends them -- or to the
                // end, if nothing does.
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(p) = chars.next() {
                        if p == '\x07' || (p == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                // Any other escape is itself and one character.
                _ => {}
            },
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.into()
}

/// Cells one character occupies.
///
/// Zero for a combining mark, two for a default-emoji-presentation character
/// and for East Asian text, one for everything else.
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    match u {
        // Combining marks: drawn on top of the previous cell, so they add
        // nothing. A variation selector (FE0F) is in here: whether it widens
        // the character before it is the terminal's choice, see `drawn`.
        // The tags are the letters that make a black flag into Scotland's.
        0x0300..=0x036F | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0x200D | 0xE0020..=0xE007F => 0,
        // The same in East Asian text: the vowel and the final of a Hangul
        // syllable written in pieces, tone marks, and the voiced marks of kana.
        // Before the wide ranges, which the last two are inside.
        0x1160..=0x11FF | 0x302A..=0x302F | 0x3099..=0x309A => 0,
        // Hangul, kana, Chinese characters, their punctuation and the
        // full-width forms. The gaps are one cell: 303F is a half-width space,
        // 3248 to 324F are ambiguous, and FF61 on is half-width kana.
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x3247
        | 0x3250..=0xA4C6
        | 0xA960..=0xA97C
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE19
        | 0xFE30..=0xFE6B
        | 0xFF01..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1B000..=0x1B2FB
        | 0x20000..=0x3FFFD => 2,
        // The ranges Unicode marks Emoji_Presentation=Yes below U+1F000.
        // Written out rather than approximated, because `↑` (2191) and `★`
        // (2605) are NEIGHBOURS of wide characters and are one cell -- an
        // approximation that swept up the whole block would break the branch
        // table's arrows.
        0x231A..=0x231B
        | 0x23E9..=0x23EC
        | 0x23F0
        | 0x23F3
        | 0x25FD..=0x25FE
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267F
        | 0x2693
        | 0x26A1
        | 0x26AA..=0x26AB
        | 0x26BD..=0x26BE
        | 0x26C4..=0x26C5
        | 0x26CE
        | 0x26D4
        | 0x26EA
        | 0x26F2..=0x26F3
        | 0x26F5
        | 0x26FA
        | 0x26FD
        | 0x2705
        | 0x270A..=0x270B
        | 0x2728
        | 0x274C
        | 0x274E
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27B0
        | 0x27BF
        | 0x2B1B..=0x2B1C
        | 0x2B50
        | 0x2B55 => 2,
        // Everything in the supplemental symbol planes: the pictographs,
        // transport, flags and the rest. Wide by default, all of them.
        0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A => 2,
        0x1F200..=0x1F320
        | 0x1F32D..=0x1F335
        | 0x1F337..=0x1F37C
        | 0x1F37E..=0x1F393
        | 0x1F3A0..=0x1F3CA
        | 0x1F3CF..=0x1F3D3
        | 0x1F3E0..=0x1F3F0
        | 0x1F3F4
        | 0x1F3F8..=0x1F43E
        | 0x1F440
        | 0x1F442..=0x1F4FC
        | 0x1F4FF..=0x1F53D
        | 0x1F54B..=0x1F54E
        | 0x1F550..=0x1F567
        | 0x1F57A
        | 0x1F595..=0x1F596
        | 0x1F5A4
        | 0x1F5FB..=0x1F64F
        | 0x1F680..=0x1F6C5
        | 0x1F6CC
        | 0x1F6D0..=0x1F6D2
        | 0x1F6D5..=0x1F6D7
        | 0x1F6DC..=0x1F6DF
        | 0x1F6EB..=0x1F6EC
        | 0x1F6F4..=0x1F6FC
        | 0x1F7E0..=0x1F7EB
        | 0x1F7F0
        | 0x1F90C..=0x1F93A
        | 0x1F93C..=0x1F945
        | 0x1F947..=0x1F9FF
        | 0x1FA70..=0x1FAFF => 2,
        _ => 1,
    }
}

/// Cells `c` adds after `before`.
///
/// `⚠` is one cell, and `⚠` followed by U+FE0F asks for the color emoji.
/// Terminals disagree about that pair: by Unicode 14's rules it is two cells,
/// and by older ones, wezterm's default among them, it stays one. `two` is
/// what this terminal does, as `probe` measured it.
///
/// What is part of the emoji before it adds nothing (`joined`), except that a
/// skin tone makes a hand that is one cell without it, such as `✌`, two.
fn drawn(c: char, before: Option<char>, two: bool) -> usize {
    let widens = |b: char| char_width(b) == 1 && !b.is_ascii_alphabetic() && b != ' ';
    match before {
        Some(b) if c == '\u{fe0f}' && two && widens(b) => 1,
        Some(b) if TONES.contains(&c) && joined(c, before) => 2 - char_width(b).min(2),
        _ if joined(c, before) => 0,
        _ => char_width(c),
    }
}

/// What makes one emoji of the one before it and the one after.
const JOINER: char = '\u{200d}';

/// The skin tones, which are emoji of their own where no hand is before them.
const TONES: std::ops::RangeInclusive<char> = '\u{1f3fb}'..='\u{1f3ff}';

/// Whether `c` is drawn as part of the character before it.
///
/// Emoji joined by U+200D are one picture as wide as the first of them, such
/// as a family or a heart on fire, and a skin tone colors the hand before it:
/// two cells for each of the 251 joined ones Slack has a name for, asked of
/// wezterm on 2026-12-23.
pub(crate) fn joined(c: char, before: Option<char>) -> bool {
    match before {
        Some(JOINER) => {
            matches!(c, '\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}') || char_width(c) == 0
        }
        Some('\u{261d}'..='\u{270d}' | '\u{1f385}'..='\u{1faff}') if TONES.contains(&c) => true,
        _ => char_width(c) == 0,
    }
}

/// What `c` is to the character after it. One joined to an emoji is no
/// character of its own: U+FE0F after the `♀` of `🤷‍♀️` does not widen it.
fn after(c: char, before: Option<char>) -> Option<char> {
    let part = before == Some(JOINER) && joined(c, before);
    (!part).then_some(c)
}

/// Whether `c` belongs to the piece of a picture before it (`image::tiles`).
///
/// The marks that number the pieces come from every script, and past the
/// forty-sixth column they are ones counted as a cell each below: a wide picture
/// measured twice its width and was cut in half.
fn tile_mark(c: char, before: Option<char>) -> bool {
    before == Some(crate::image::PLACEHOLDER) && crate::image::is_mark(c)
}

/// Cells a whole string occupies, ANSI escapes excluded.
///
/// The escapes have to be skipped rather than counted: they are characters in
/// the string and nothing on screen, which is the same arithmetic `lib/sgr.sh`
/// and `make help`'s typewriter both have to do.
pub fn width(s: &str) -> usize {
    width_where(s, crate::term_info().wide_fe0f)
}

fn width_where(s: &str, two: bool) -> usize {
    let mut total = 0;
    let mut before = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            rest_of_escape(&mut chars, |_| {});
            continue;
        }
        if tile_mark(c, before) {
            continue;
        }
        total += drawn(c, before, two);
        before = after(c, before);
    }
    total
}

/// Consume the escape whose `ESC` was just read, handing each character to
/// `each`. CSI ... final-byte: everything up to and including the first letter
/// belongs to it.
fn rest_of_escape(chars: &mut std::str::Chars, mut each: impl FnMut(char)) {
    for e in chars.by_ref() {
        each(e);
        if e.is_ascii_alphabetic() {
            break;
        }
    }
}

/// `s` as it is read: without the escapes that color it.
pub fn unstyled(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\x1b') {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            rest_of_escape(&mut chars, |_| {});
        } else {
            out.push(c);
        }
    }
    out.into()
}

/// `s` without the escapes that color it, but for the one before each picture:
/// the foreground of a placeholder cell is its image's id, and without it the
/// cell is drawn as a missing glyph. `then` follows each picture, to put back
/// the color of the text round it.
pub(crate) fn unstyled_but_pictures(s: &str, then: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut color = String::new();
    let mut picture = false;
    let mut before = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        let cell = c == crate::image::PLACEHOLDER;
        if picture && !cell && !tile_mark(c, before) {
            out.push_str(then);
            picture = false;
        }
        if c == '\x1b' {
            color = c.to_string();
            rest_of_escape(&mut chars, |e| color.push(e));
            continue;
        }
        if cell && !picture {
            out.push_str(&color);
            picture = true;
        }
        out.push(c);
        if !tile_mark(c, before) {
            before = Some(c);
        }
    }
    if picture {
        out.push_str(then);
    }
    out
}

/// Pad `s` on the right to `cells`, measured properly. Longer strings are
/// returned unchanged -- the caller truncates if it needs to.
pub fn pad(s: &str, cells: usize) -> String {
    format!("{s}{}", " ".repeat(cells.saturating_sub(width(s))))
}

/// Pad `s` on the LEFT to `cells`, for a right-aligned column.
pub fn rpad(s: &str, cells: usize) -> String {
    format!("{}{s}", " ".repeat(cells.saturating_sub(width(s))))
}

/// Shorten `s` to at most `cells`, adding an ellipsis when it had to cut.
///
/// Cuts on a character boundary and never inside an escape, so a truncated
/// string cannot leave the terminal in whatever state a severed SGR implied.
/// And it ends with a reset if it carried any styling, because the cut is
/// what dropped the reset the string ended with: a truncated red line in the
/// pane used to turn the plain lines under it red.
pub fn truncate(s: &str, cells: usize) -> String {
    truncate_where(s, cells, crate::term_info().wide_fe0f)
}

fn truncate_where(s: &str, cells: usize, two: bool) -> String {
    if width_where(s, two) <= cells {
        return s.to_string();
    }
    if cells == 0 {
        return String::new();
    }
    let budget = cells - 1;
    let mut out = String::new();
    let mut used = 0;
    let mut styled = false;
    let mut before = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            styled = true;
            out.push(c);
            rest_of_escape(&mut chars, |e| out.push(e));
            continue;
        }
        if tile_mark(c, before) {
            out.push(c);
            continue;
        }
        let w = drawn(c, before, two);
        if used + w > budget {
            break;
        }
        out.push(c);
        used += w;
        before = after(c, before);
    }
    out.push('\u{2026}');
    if styled {
        out.push_str("\x1b[0m");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_is_as_wide_as_its_cells() {
        let row = crate::image::placeholder_row(7, 60, 120);
        assert_eq!(width(&row), 120);
        assert_eq!(width(&truncate(&row, 80)), 80);
        assert_eq!(truncate(&row, 120), row);
    }

    /// The characters this repo's screens actually draw, and the pairs that
    /// make the naive answer wrong.
    #[test]
    fn the_glyphs_these_screens_use_measure_correctly() {
        // One cell: the markers and arrows the branch table lines up with.
        for c in [
            'a', ' ', '\u{25cf}', '\u{2605}', '\u{2191}', '\u{2193}', '\u{2713}', '\u{2502}',
        ] {
            assert_eq!(char_width(c), 1, "{c:?}");
        }
        // Two cells: the status emoji, which is the whole reason this exists.
        for c in [
            '\u{2705}',
            '\u{274c}',
            '\u{23f3}',
            '\u{1f512}',
            '\u{1f680}',
            '\u{1f33f}',
        ] {
            assert_eq!(char_width(c), 2, "{c:?}");
        }
    }

    /// Wide emoji that Unicode 14 and 15 put in gaps between older ranges. At
    /// one cell each, a pull request title holding one pushed the rest of its
    /// row right by a cell. `\u{1f6d8}` and `\u{1f6e0}` are the neighbours, which
    /// wezterm draws in one.
    #[test]
    fn emoji_from_unicode_14_and_15_are_two_cells() {
        for c in [
            '\u{1f6dc}',
            '\u{1f6dd}',
            '\u{1f6de}',
            '\u{1f6df}',
            '\u{1f7f0}',
        ] {
            assert_eq!(char_width(c), 2, "{c:?}");
        }
        for c in ['\u{1f6d8}', '\u{1f6e0}'] {
            assert_eq!(char_width(c), 1, "{c:?}");
        }
    }

    /// Titles as people write them. At one cell for each character, a Japanese
    /// title cut to the list's column was drawn across the pane beside it.
    #[test]
    fn east_asian_text_is_two_cells_a_character() {
        for (s, cells) in [
            ("\u{65e5}\u{672c}\u{8a9e}", 6),
            ("\u{4e2d}\u{6587}\u{ff0c}\u{3002}", 8),
            ("\u{30c6}\u{30b9}\u{30c8} ok", 9),
            ("\u{d55c}\u{ad6d}\u{c5b4}", 6),
            // Outside the first plane, and a full-width Latin letter.
            ("\u{20bb7}\u{ff21}", 4),
            // Half-width kana, made to be one cell, and the letters around them.
            ("\u{ff83}\u{ff7d}\u{ff84}", 3),
            ("\u{e9}\u{3b1}\u{42f}\u{2026}", 4),
            // The same syllables taken apart, as macOS writes file names: the
            // second and third pieces are drawn in the first one's cells.
            ("\u{1112}\u{1161}\u{11ab}", 2),
            ("\u{304b}\u{3099}", 2),
        ] {
            assert_eq!(width(s), cells, "{s:?}");
        }
    }

    /// Cut to a column, it stays in the column, a cell short where half a
    /// character would be left.
    #[test]
    fn east_asian_text_is_cut_to_its_column() {
        let title = "\u{8a2d}\u{5b9a}\u{3092}\u{8aad}\u{3080}";
        assert_eq!(truncate(title, 10), title);
        assert_eq!(
            truncate(title, 9),
            "\u{8a2d}\u{5b9a}\u{3092}\u{8aad}\u{2026}"
        );
        assert_eq!(truncate(title, 8), "\u{8a2d}\u{5b9a}\u{3092}\u{2026}");
        assert_eq!(pad("\u{8a2d}\u{5b9a}", 6), "\u{8a2d}\u{5b9a}  ");
    }

    /// `★` and `✅` are both one `char`. Counting characters says they are the
    /// same width; they are not, and that one cell per emoji is what shifted
    /// every column after it.
    #[test]
    fn counting_characters_is_what_this_replaces() {
        assert_eq!("\u{2605}".chars().count(), "\u{2705}".chars().count());
        assert_ne!(width("\u{2605}"), width("\u{2705}"));
        assert_eq!(width("\u{2605}"), 1);
        assert_eq!(width("\u{2705}"), 2);
    }

    /// Escapes are characters in the string and nothing on screen.
    #[test]
    fn ansi_escapes_occupy_no_cells() {
        assert_eq!(width("\x1b[38;5;203mfail\x1b[0m"), 4);
        assert_eq!(width("\x1b[1m\u{2705} ok\x1b[0m"), 5);
    }

    /// A variation selector adds nothing in a terminal that has not said
    /// otherwise.
    #[test]
    fn a_combining_mark_adds_nothing() {
        assert_eq!(width("\u{26a0}\u{fe0f}"), 1);
    }

    /// Where the terminal draws `⚠` and U+FE0F in two cells, so does this, and
    /// only for that: an emoji already two cells wide stays two.
    #[test]
    fn an_emoji_asked_for_in_color_is_as_wide_as_the_terminal_draws_it() {
        for (s, one, two) in [
            ("\u{1f6e1}\u{fe0f}", 1, 2),
            ("\u{1f3d6}\u{fe0f} x", 3, 4),
            // A keycap: the digit, the selector and an enclosing mark.
            ("1\u{fe0f}\u{20e3}", 1, 2),
            ("\u{1f6e1}", 1, 1),
            ("\u{2705}\u{fe0f}", 2, 2),
            ("a\u{fe0f}", 1, 1),
            ("\u{fe0f}", 0, 0),
        ] {
            assert_eq!(width_where(s, false), one, "{s:?} in one cell");
            assert_eq!(width_where(s, true), two, "{s:?} in two cells");
        }
    }

    #[test]
    fn emoji_joined_into_one_picture_are_as_wide_as_one() {
        for (emoji, what) in [
            ("\u{2764}\u{fe0f}\u{200d}\u{1f525}", "heart on fire"),
            ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", "family"),
            ("\u{1f937}\u{200d}\u{2640}\u{fe0f}", "woman shrugging"),
            ("\u{1f44b}\u{1f3fd}", "a hand with a skin tone"),
            ("\u{270c}\u{1f3fd}", "one that is a cell wide without"),
            (
                "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
                "Scotland's flag",
            ),
            ("\u{1f1ec}\u{1f1e7}", "a flag of two letters"),
        ] {
            assert_eq!(width_where(emoji, true), 2, "{what}");
            // And what is after it is counted as ever.
            assert_eq!(width_where(&format!("{emoji} ab"), true), 5, "{what}");
            assert_eq!(truncate_where(emoji, 2, true), emoji, "{what}");
        }
        // A joiner between letters is nothing, and takes nothing with it.
        assert_eq!(width_where("a\u{200d}b", true), 2);
        assert_eq!(width_where("a\u{200d} ", true), 2);
        // A skin tone on its own is an emoji.
        assert_eq!(width_where("a\u{1f3fd}", true), 3);
    }

    /// A cut never draws past its budget, whichever half of the pair it lands
    /// on.
    #[test]
    fn truncation_counts_a_color_emoji_as_drawn() {
        let s = "ab\u{1f6e1}\u{fe0f}cdef";
        for two in [false, true] {
            for cells in 1..9 {
                let cut = truncate_where(s, cells, two);
                assert!(width_where(&cut, two) <= cells, "{cut:?} in {cells}");
            }
        }
        assert_eq!(truncate_where(s, 5, true), "ab\u{1f6e1}\u{fe0f}\u{2026}");
    }

    /// Padding a column of mixed glyph widths has to land on one boundary, or
    /// the table it is building is not a table.
    #[test]
    fn padding_lines_up_across_mixed_widths() {
        let col = [pad("\u{2705} ok", 8), pad("fail", 8), pad("\u{23f3}", 8)];
        for c in &col {
            assert_eq!(width(c), 8, "{c:?}");
        }
        let right = [rpad("8h", 5), rpad("\u{2705}", 5)];
        for c in &right {
            assert_eq!(width(c), 5, "{c:?}");
        }
    }

    /// What a screen draws must not be able to drive the terminal. These are
    /// the things a pull request's title or a line of a log could carry.
    #[test]
    fn only_colours_get_through() {
        // The ordinary case costs nothing and changes nothing.
        assert!(matches!(
            clean("feat/x \u{2705}"),
            std::borrow::Cow::Borrowed(_)
        ));
        // Colours are kept exactly.
        let red = "\x1b[1;38;5;203mfail\x1b[0m";
        assert_eq!(clean(red), red);
        assert_eq!(clean("\x1b[38:2::1:2:3mx"), "\x1b[38:2::1:2:3mx");
        // The clipboard, by either terminator, and an unterminated one.
        assert_eq!(clean("a\x1b]52;c;aGk=\x07b"), "ab");
        assert_eq!(clean("a\x1b]52;c;aGk=\x1b\\b"), "ab");
        assert_eq!(clean("a\x1b]52;c;aGk="), "a");
        // Clearing the screen, moving the cursor, asking the terminal to
        // report -- and a private sequence that merely ENDS in `m`.
        assert_eq!(clean("a\x1b[2Jb\x1b[10;10Hc\x1b[5nd"), "abcd");
        assert_eq!(clean("a\x1b[?1049mb\x1b[>4;2mc"), "abc");
        // A device control string, and a two-character escape.
        assert_eq!(clean("a\x1bPq#0;2;0;0;0\x1b\\b\x1bcc"), "abc");
        // Bare control characters. A tab is a space; a bell is nothing.
        assert_eq!(clean("a\rb\nc\x07d\te\u{9b}2Jf\x7f"), "abcd e2Jf");
        // An escape cut off by the end of the string takes nothing with it
        // that was not part of it.
        assert_eq!(clean("ab\x1b"), "ab");
        assert_eq!(clean("ab\x1b[31"), "ab");
    }

    /// Truncation must respect cells too, and must never sever an escape --
    /// a half-written SGR leaves the terminal in whatever state the fragment
    /// implied, for everything printed after it.
    #[test]
    fn truncation_counts_cells_and_keeps_escapes_whole() {
        assert_eq!(truncate("abcdef", 4), "abc\u{2026}");
        assert_eq!(width(&truncate("abcdef", 4)), 4);
        // Two emoji is four cells, so a 3-cell budget keeps one and ellipses.
        assert_eq!(width(&truncate("\u{2705}\u{274c}", 3)), 3);
        let styled = truncate("\x1b[31mabcdef\x1b[0m", 4);
        assert!(styled.contains("\x1b[31m"), "{styled:?}");
        assert!(!styled.ends_with('\x1b'));
        // The cut dropped the string's own reset, so one is put back: whatever
        // is printed next must not inherit the red.
        assert_eq!(styled, "\x1b[31mabc\u{2026}\x1b[0m");
        assert_eq!(width(&styled), 4);
        // Nothing to do when it already fits.
        assert_eq!(truncate("ab", 8), "ab");
    }
}
