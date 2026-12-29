//! The navigation contract, in one place.
//!
//! This exists as its own module for the reason `__fzf_menu` exists in
//! bash_productivity: the last time these bindings lived at each call site
//! there were eighteen copies of them, and they drifted. A screen does not get
//! to invent its own spelling of "go down" — it receives an `Action`.
//!
//! The bindings are nvim's, deliberately and completely: hjkl, gg/G, ctrl-d/u.
//! `github` reads as *nearly* nvim and that is worse than not trying, because
//! the keys you reach for by reflex are the ones it gets wrong.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    /// `l`: expand the thing under the cursor, or -- if there is nothing to
    /// expand -- move RIGHT, into the pane.
    ///
    /// Not a synonym for `Activate`. It was, in the first few screens, and
    /// that made directional navigation impossible: `l` on a run drilled into
    /// its jobs, so the pane beside it could never be reached. A screen that
    /// does nothing with `Open` returns `Flow::Continue`, which `app` reads as
    /// "the cursor may move on".
    Open,
    /// `h`: collapse, or move LEFT out of the region.
    Close,
    Top,
    Bottom,
    PageDown,
    PageUp,
    Activate,
    /// Move to the next/previous sibling in a `Tabs` strip.
    ///
    /// **Bound to no key.** `app` sends these when `h`/`l` are pressed with the
    /// strip focused, and that is the only way to reach them.
    ///
    /// They were `Tab` and shift-`Tab` for one commit. Riley's objection is the
    /// right one: a key that exists only to reach a region is a mode by
    /// another name, and the point of directional focus is that hjkl goes
    /// everywhere. Keeping `Tab` as a shortcut sounds harmless and is not --
    /// it is a second way to express the one thing, so it is a second thing to
    /// learn, document and keep working.
    NextTab,
    PrevTab,
    Help,
    /// `-` — go back one screen (like oil.nvim going up a directory).
    Back,
    /// `ctrl-c` — exit the whole app cleanly from any depth or edit field.
    Quit,
    /// `/` — start narrowing this list.
    Find,
    /// `<` — put the left column away.
    ///
    /// Plain characters, where a resize is often a ctrl chord: a terminal or a
    /// multiplexer with panes of its own keeps ctrl-h and ctrl-l for itself,
    /// and most terminals send ctrl-shift-h as ctrl-h. They are vim's own keys
    /// for a window's width, less the ctrl-w.
    Narrower,
    /// `>` — bring it back.
    Wider,
    /// `0` — to the column furthest left, or along a header to its first stop.
    ///
    /// nvim's start of the line, for a window that is a row of columns. With
    /// `gg` it is how any corner is reached in two keys, wherever the cursor
    /// was.
    Leftmost,
    /// `$` — to the column furthest right, or a header's last stop.
    Rightmost,
    /// `zh` — show more of what is wide on its left.
    ///
    /// vim's own keys for a line that goes on past the window, and the ones
    /// scaled_markdown.nvim gives a wide block, so a document has the same keys
    /// in the editor and in an app. The screen's to act on, from the list as
    /// well as the pane.
    ScrollLeft,
    /// `zl` — and on its right.
    ScrollRight,
    /// A character typed while a text field has the keyboard.
    ///
    /// The mode is HERE rather than in `app` for the reason this file exists:
    /// it is the one place a key is given a meaning. A second table in the
    /// loop would be a second place to look when `b` stops toggling the branch
    /// scope because something is listening for text.
    Type(char),
    Backspace,
    /// Forward-delete the character at the cursor (Delete / ctrl-d while typing).
    Delete,
    /// Delete the word before the cursor (ctrl-w while typing).
    DeleteWord,
    /// Move the text cursor left, right, home, end or by word while typing.
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    /// `Tab`, while typing: fill in the word, and again for the next one it
    /// could be. What it does on vim's own command line.
    Complete,
    /// Submit a multiline text editor (ctrl-s while typing).
    Save,
    /// Clear the whole field — ctrl-u, which is `PageUp` when not typing.
    Clear,
    /// Enter, while typing: take it.
    Accept,
    /// Esc, while typing: abandon it.
    Cancel,
    /// Anything a screen wants to bind for itself. Kept as a single variant so
    /// adding one is a screen-local change and never an edit to this table.
    Key(char),
    /// An unbound `Ctrl+<char>` chord (other than `ctrl-c/d/u`) for screen-local
    /// shortcuts such as `Ctrl+K` quick switcher.
    Ctrl(char),
    /// An `Alt+<char>` chord for screen-local shortcuts such as `Alt+E` emoji.
    Alt(char),
}

/// The prefixes are `g` and `z`, and no key takes more than one of them, so what is
/// pending is a character rather than a state machine.
#[derive(Default)]
pub struct Keymap {
    pending: Option<char>,
    typing: bool,
}

impl Keymap {
    /// Switch between the two tables.
    ///
    /// There are exactly two and the difference is total: while a text field
    /// has the keyboard, a bare character is TEXT, and the single-key actions
    /// that make these screens quick -- `o`, `r`, `b`, `e` -- would otherwise
    /// fire on the first letter of anything you typed. That is the whole
    /// reason filtering needed a framework change rather than a screen one.
    pub fn typing(&mut self, on: bool) {
        self.typing = on;
        if on {
            // A half-typed prefix must not survive into a text field and
            // swallow the next keystroke.
            self.pending = None;
        }
    }

    pub fn resolve(&mut self, ev: KeyEvent) -> Option<Action> {
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
        let alt = ev.modifiers.contains(KeyModifiers::ALT);

        if self.typing {
            return match (ev.code, ctrl) {
                // ctrl-c still leaves, from anywhere. A text field you cannot
                // get out of is the one way this could trap someone.
                (KeyCode::Char('c'), true) => Some(Action::Quit),
                (KeyCode::Char('u'), true) => Some(Action::Clear),
                (KeyCode::Char('w'), true) => Some(Action::DeleteWord),
                (KeyCode::Char('a'), true) | (KeyCode::Home, _) => Some(Action::Home),
                (KeyCode::Char('e'), true) | (KeyCode::End, _) => Some(Action::End),
                (KeyCode::Char('d'), true) | (KeyCode::Delete, _) => Some(Action::Delete),
                (KeyCode::Char('s'), true) => Some(Action::Save),
                (KeyCode::Left, true) => Some(Action::WordLeft),
                (KeyCode::Right, true) => Some(Action::WordRight),
                // One no field has a use for, such as `ctrl-v`, which a terminal
                // hands on. A dock tells its screen; anything else drops it.
                (KeyCode::Char(c), true) => Some(Action::Ctrl(c.to_ascii_lowercase())),
                (KeyCode::Left, false) => Some(Action::Left),
                (KeyCode::Right, false) => Some(Action::Right),
                // A chord is not text: `alt-e` typed an `e`, and whoever has
                // the field (a dock tells its screen) had no way to mean
                // anything else by it.
                (KeyCode::Char(c), false) if alt => Some(Action::Alt(c.to_ascii_lowercase())),
                (KeyCode::Char(c), false) => Some(Action::Type(c)),
                (KeyCode::Tab, _) => Some(Action::Complete),
                (KeyCode::Backspace, _) => Some(Action::Backspace),
                (KeyCode::Enter, _) => Some(Action::Accept),
                (KeyCode::Esc, _) => Some(Action::Cancel),
                // Arrows keep working, so the cursor can move through a
                // filtered list without leaving the field.
                (KeyCode::Down, _) => Some(Action::Down),
                (KeyCode::Up, _) => Some(Action::Up),
                _ => None,
            };
        }

        // A prefix followed by anything it does not go with is that something
        // else, not a swallowed keystroke.
        match (self.pending.take(), ev.code, ctrl || alt) {
            (Some('g'), KeyCode::Char('g'), _) => return Some(Action::Top),
            (Some('z'), KeyCode::Char('h'), false) => return Some(Action::ScrollLeft),
            (Some('z'), KeyCode::Char('l'), false) => return Some(Action::ScrollRight),
            _ => {}
        }

        let action = match (ev.code, ctrl) {
            (KeyCode::Char('d'), true) => Action::PageDown,
            (KeyCode::Char('u'), true) => Action::PageUp,
            (KeyCode::Char('c'), true) => Action::Quit,
            (KeyCode::Char('j'), false) | (KeyCode::Down, _) => Action::Down,
            (KeyCode::Char('k'), false) | (KeyCode::Up, _) => Action::Up,
            (KeyCode::Char('l'), false) | (KeyCode::Right, _) => Action::Open,
            (KeyCode::Char('h'), false) | (KeyCode::Left, _) => Action::Close,
            (KeyCode::Char('G'), false) => Action::Bottom,
            (KeyCode::Char(c @ ('g' | 'z')), false) if !alt => {
                self.pending = Some(c);
                return None;
            }
            (KeyCode::Enter, _) => Action::Activate,
            (KeyCode::Char('/'), false) => Action::Find,
            (KeyCode::Char('?'), false) => Action::Help,
            (KeyCode::Char('-'), false) => Action::Back,
            (KeyCode::Char('<'), false) => Action::Narrower,
            (KeyCode::Char('>'), false) => Action::Wider,
            (KeyCode::Char('0'), false) => Action::Leftmost,
            (KeyCode::Char('$'), false) => Action::Rightmost,
            (KeyCode::Esc, _) => Action::Cancel,
            (KeyCode::Char(c), true) => Action::Ctrl(c.to_ascii_lowercase()),
            (KeyCode::Char(c), false) if alt => Action::Alt(c.to_ascii_lowercase()),
            (KeyCode::Char(c), false) => Action::Key(c),
            _ => return None,
        };
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    /// The two ends of a line, as nvim has them, and still text in a field: a
    /// price is typed with both.
    #[test]
    fn zero_and_dollar_are_the_ends_except_while_typing() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('0')), Some(Action::Leftmost));
        assert_eq!(k.resolve(key('$')), Some(Action::Rightmost));
        k.typing(true);
        assert_eq!(k.resolve(key('0')), Some(Action::Type('0')));
        assert_eq!(k.resolve(key('$')), Some(Action::Type('$')));
    }

    /// A wide block goes sideways with vim's keys, and `h` and `l` by themselves
    /// are still the ways out of a region.
    #[test]
    fn zh_and_zl_go_sideways() {
        let mut k = Keymap::default();
        for (c, does) in [('h', Action::ScrollLeft), ('l', Action::ScrollRight)] {
            assert_eq!(k.resolve(key('z')), None, "z is a prefix");
            assert_eq!(k.resolve(key(c)), Some(does));
        }
        assert_eq!(k.resolve(key('l')), Some(Action::Open));
    }

    /// The key after a prefix it does not go with is not lost, and neither is a
    /// second prefix.
    #[test]
    fn a_prefix_swallows_no_other_key() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('z')), None);
        assert_eq!(k.resolve(key('j')), Some(Action::Down));
        assert_eq!(k.resolve(key('z')), None);
        assert_eq!(k.resolve(ctrl('l')), Some(Action::Ctrl('l')));
        assert_eq!(k.resolve(key('z')), None);
        assert_eq!(k.resolve(key('g')), None);
        assert_eq!(k.resolve(key('g')), Some(Action::Top));
        k.resolve(key('z'));
        k.typing(true);
        assert_eq!(k.resolve(key('h')), Some(Action::Type('h')));
    }

    /// `alt-e` in a field is the chord and not the letter.
    #[test]
    fn an_alt_chord_is_not_typed() {
        let mut k = Keymap::default();
        k.typing(true);
        let chord = KeyEvent::new(KeyCode::Char('E'), KeyModifiers::ALT);
        assert_eq!(k.resolve(chord), Some(Action::Alt('e')));
        assert_eq!(k.resolve(key('e')), Some(Action::Type('e')));
    }

    /// A field has its own use for some, and `ctrl-v` is not the letter.
    #[test]
    fn a_control_chord_no_field_has_is_told_and_not_typed() {
        let mut k = Keymap::default();
        k.typing(true);
        assert_eq!(k.resolve(ctrl('v')), Some(Action::Ctrl('v')));
        assert_eq!(k.resolve(ctrl('u')), Some(Action::Clear));
        assert_eq!(k.resolve(ctrl('c')), Some(Action::Quit));
    }

    #[test]
    fn tab_is_a_key_only_while_typing() {
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        let mut k = Keymap::default();
        assert_eq!(k.resolve(tab), None);
        k.typing(true);
        assert_eq!(k.resolve(tab), Some(Action::Complete));
    }

    /// The whole point of the mode. Out of it, `o` opens a browser; in it, `o`
    /// is the letter o -- and a screen full of single-key actions is why
    /// filtering could not be done without this.
    #[test]
    fn the_same_letter_means_two_different_things() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('o')), Some(Action::Key('o')));
        k.typing(true);
        assert_eq!(k.resolve(key('o')), Some(Action::Type('o')));
        k.typing(false);
        assert_eq!(k.resolve(key('o')), Some(Action::Key('o')));
    }

    /// `Tab` is NOT bound. hjkl reaches the strip; a second way to do it
    /// would be a second thing to learn.
    #[test]
    fn tab_does_not_move_the_tabs() {
        let mut k = Keymap::default();
        assert_eq!(
            k.resolve(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            k.resolve(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)),
            None
        );
    }

    /// `/` starts it, and is not a screen key.
    #[test]
    fn slash_starts_a_search() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('/')), Some(Action::Find));
    }

    /// A text field you cannot leave is the one way this traps someone, so
    /// three keys get you out and one of them works everywhere.
    #[test]
    fn there_are_three_ways_out_of_a_field() {
        let mut k = Keymap::default();
        k.typing(true);
        assert_eq!(
            k.resolve(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Some(Action::Cancel)
        );
        assert_eq!(
            k.resolve(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(Action::Accept)
        );
        assert_eq!(k.resolve(ctrl('c')), Some(Action::Quit));
    }

    /// Moving the cursor without leaving the field, which is what makes
    /// "type a bit, arrow down, enter" work.
    #[test]
    fn arrows_still_navigate_while_typing() {
        let mut k = Keymap::default();
        k.typing(true);
        assert_eq!(
            k.resolve(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
            Some(Action::Down)
        );
        // But `j` is a letter now.
        assert_eq!(k.resolve(key('j')), Some(Action::Type('j')));
    }

    /// A pending `g` must not survive into a field and eat the next key.
    #[test]
    fn a_half_typed_prefix_does_not_cross_the_boundary() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('g')), None, "g is a prefix");
        k.typing(true);
        assert_eq!(k.resolve(key('g')), Some(Action::Type('g')));
    }

    /// ctrl-u is PageUp out of a field and "clear it" inside one, which is the
    /// readline meaning and the only overload here.
    #[test]
    fn ctrl_u_changes_meaning_with_the_mode() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(ctrl('u')), Some(Action::PageUp));
        k.typing(true);
        assert_eq!(k.resolve(ctrl('u')), Some(Action::Clear));
    }

    /// `-` goes back (like oil.nvim) in normal mode and types `-` in a field;
    /// `ctrl-c` quits from everywhere; `q` does neither.
    #[test]
    fn dash_goes_back_and_ctrl_c_quits() {
        let mut k = Keymap::default();
        assert_eq!(k.resolve(key('-')), Some(Action::Back));
        assert_eq!(k.resolve(ctrl('c')), Some(Action::Quit));
        assert_eq!(k.resolve(key('q')), Some(Action::Key('q')));
        k.typing(true);
        assert_eq!(k.resolve(key('-')), Some(Action::Type('-')));
        assert_eq!(k.resolve(ctrl('c')), Some(Action::Quit));
    }
}
