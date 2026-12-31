//! The loop: draw, wait, move, repeat.
//!
//! ─── Why this is two redraws and not one ─────────────────────────────────
//!
//! The reticle animates at 60fps. The right-hand pane can hold a contact sheet
//! hundreds of kilobytes long, and its text is a full-screen clear and redraw.
//! Doing that every frame is megabytes a second down a pty for an animation
//! the pane is not part of, which is not a rounding error — it is the
//! difference between smooth and unusable.
//!
//! So the panes are redrawn on different clocks. `draw_rows` runs per frame and
//! writes only the left column. `draw_pane` runs when the SELECTION changes.
//! The terminal keeps the pane in between, which is exactly what an alternate
//! screen is for. A picture is sent once and placed by id after that (see
//! `image`), on either clock.
//!
//! ─── Why it blocks ───────────────────────────────────────────────────────
//!
//! When nothing is moving, `poll` waits indefinitely and the process costs
//! nothing. A TUI that spins at 60fps to show a static list is a laptop fan.

use std::collections::{HashMap, VecDeque};
use std::io::{self, IsTerminal, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::{cursor, queue, style, terminal};

use crate::canvas::Region;
pub use crate::columns::list_label_cells;
use crate::columns::{badges_width, crowded, dropped, is_dropped, Columns, Room, CARD};
use crate::command::Bar;
use crate::dock::{At, Berth, Docked, Look, Tool, Typed, Walked};
use crate::edge::{background, on, CardEdge};
use crate::filter::Place;
use crate::glide::{Glide, Lift, Places};
use crate::grid::Grid;
use crate::menu::{Door, Menu, Popup, Pressed, Spot};
use crate::nav::{Action, Keymap};
use crate::pty_modal::PtyModal;
use crate::reticle::Reticle;
use crate::screen::Chrome;
use crate::screen::DockEvent;
use crate::screen::{
    Column, Flow, FooterItem, Header, HeaderItem, Pane, Row, Screen, Split, Tabs, Tick,
};
use crate::term::Terminal;
use crate::textbox::TextBox;
use crate::tiles::{Mark, Tiles, Way};

const FRAME: Duration = Duration::from_millis(16);
/// The most of a paste a field will take. A field is one line holding one
/// identifier; this only stops a pasted novel being typed in a letter a frame.
const PASTE_MAX: usize = 256;
/// 256-colour indices worth resolving up front: the ones this repo's PS1
/// actually uses (75 for user@host, 110 for the path), plus the greens and
/// reds a specimen tends to want.
const PALETTE_WANTED: &[u8] = &[75, 110, 108, 114, 210, 221, 244, 250];

/// What an app decides once, for every screen it has: `run_with`.
///
/// Not a method of `Screen`, where a look that is one screen's own goes
/// (`Screen::chrome`): an app would answer the same on each, and the one it
/// forgot would be the odd one out with nothing to say so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    pub footer_keys: FooterKeys,
}

/// What becomes of the framework's own keys, `/ filter` and `- back` among
/// them, that do not fit on the last line of the footer.
///
/// Beside the command's box neither is asked: the footer has the box's rows to
/// fill, and all of them are there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FooterKeys {
    /// Left out, from the first that does not fit. The footer is as tall as
    /// what the screen says, and no taller for the framework.
    #[default]
    Cut,
    /// Put on lines of their own under it, and the list gives up the rows. For
    /// an app whose screens say enough to fill a line: with `Cut` the way back
    /// is then not named.
    Wrap,
}

pub fn run(root: Box<dyn Screen>) -> io::Result<()> {
    run_stack(vec![root])
}

/// Start with screens ALREADY pushed, topmost last.
///
/// So a command can open where you are standing without that becoming a mode.
/// `github` run inside a repo seeds `[root, org, repo]` and shows the repo; `q`
/// then walks up to the org and the root and quits at it, which is what this
/// function already did for screens pushed by hand. The alternative -- making
/// the repo the root when the cwd is one -- leaves the org and the rest of the
/// account unreachable without leaving the program.
///
/// Screens below the top are NOT asked for rows or a pane until they are
/// reached, so a seeded path costs nothing for the levels skipped past. That is
/// load-bearing rather than incidental: a screen that fetched on construction
/// would make the seeded case slower than the unseeded one.
pub fn run_stack(screens: Vec<Box<dyn Screen>>) -> io::Result<()> {
    run_with(screens, Settings::default())
}

/// `run_stack`, for an app that decides something in `Settings` itself.
pub fn run_with(screens: Vec<Box<dyn Screen>>, settings: Settings) -> io::Result<()> {
    let mut term = Terminal::take()?;
    // After raw mode, before anything is drawn: the replies are only readable
    // once the terminal has stopped line-buffering, and they would otherwise
    // land in the middle of the first frame.
    crate::set_term_info(crate::probe::probe(PALETTE_WANTED));
    let res = event_loop(screens, settings, &mut term);
    term.restore()?;
    res
}

/// One entry per screen on the stack. The cursor, the scroll offset and the
/// reticle travel WITH the screen, so coming back lands you on the row you
/// left rather than at the top — the same property the fzf implementation got
/// from running one fzf inside another.
struct Frame {
    screen: Box<dyn Screen>,
    sel: usize,
    top: usize,
    /// The screen put the cursor where it is, and the list has not been drawn
    /// since: see `landed`.
    sent: bool,
    reticle: Reticle,
    /// The last key was `gg` in the list. A `k` after it is for what is above the
    /// column, whatever has been listed above the cursor since: a screen that
    /// reads older rows near the top puts them there between the two keys, and
    /// `k` then went to one of them, again and again until there were no more.
    topped: bool,
    /// The row the cursor is on (`Row::moves_as`), while nothing that can be
    /// picked is after it: see `followed`.
    tail: Option<u64>,
    /// Which region hjkl is acting on. Travels with the screen, so coming back
    /// to one lands you where you were in every sense.
    focus: Focus,
    /// First pane line drawn, for when the pane has focus and more lines than
    /// fit.
    pane_top: usize,
    /// The column `Screen::keys_in` was last told of.
    told: Option<Column>,
    /// Which of `Screen::pane_stops` the brackets are on.
    pane_stop: usize,
    /// The sidebar's own cursor, for `Split::Sidebar`. Separate because the
    /// two lists are navigated separately and crossing between them must not
    /// move the cursor you are coming back to.
    side_sel: usize,
    side_top: usize,
    /// Identity (`Row::moves_as`) of the sidebar row under `side_sel`, so rows
    /// inserted/removed above it (such as Unreads) never shift what's selected.
    side_row_id: Option<u64>,
    /// The sidebar's own brackets, for the same reason it has its own cursor.
    /// Sharing the list's put them on whichever sidebar row had the LIST
    /// cursor's number, or on none.
    side_reticle: Reticle,
    /// What the MAIN list is narrowed to -- the mock's search bar.
    ///
    /// Persistent per screen, like the focus and the cursor, so coming back to
    /// a filtered list finds it as you left it.
    filter: String,
    /// What the sidebar is narrowed to, on a screen that has it
    /// (`Screen::sidebar_filter`). `side_sel` is a position in what is left.
    side_filter: String,
    /// The groups as they were before the filter opened them all, tab by tab.
    /// A tab left with a filter on gets its own back when it is returned to.
    folded: HashMap<Option<usize>, Vec<bool>>,
    /// The text field, when one has the keyboard.
    edit: Option<Edit>,
    /// The centered bordered text editor modal, when one has the keyboard.
    textbox: Option<TextBox>,
    /// The menu or the grid over the screen, when one has the keyboard.
    popup: Option<Popup>,
    /// An embedded PTY modal (e.g. real `nvim`) over the TUI, when open.
    pty_modal: Option<PtyModal>,
    /// False until the screen has been asked where to open. A screen seeded
    /// underneath the top one is asked when it is first popped to, not before.
    opened: bool,
    /// The tab on show when this was last drawn, for `retarget`.
    tab: Option<usize>,
    /// What `<` and `>` have done, tab by tab. A screen without tabs is `None`.
    rooms: HashMap<Option<usize>, Room>,
    /// The list on its way from one order to the next.
    glide: Option<Glide>,
    /// Whether the cursor went with its row to where that is now.
    carried: bool,
    /// The stop the cursor is on while a header has the keys, as
    /// `HeaderItem::stop` counts them.
    stop: usize,
    /// The text of the box under each column that has one (`Screen::dock`),
    /// by `Column as usize`. Here and not with the screen, because the caret
    /// is in it and the screen is never told where that is.
    docks: [Option<Docked>; 3],
    /// Of the list and the pane, the one the keys are in or were in last:
    /// whose box is drawn where the other is quiet (`Dock::quiet`). Kept,
    /// because the sidebar has no box and going there would leave none.
    wrote: Column,
}

impl Frame {
    fn new(screen: Box<dyn Screen>) -> Self {
        Self {
            screen,
            sel: 0,
            top: 0,
            sent: false,
            topped: false,
            tail: None,
            reticle: Reticle::new(0),
            focus: Focus::List,
            pane_top: 0,
            told: None,
            pane_stop: 0,
            side_sel: 0,
            side_top: 0,
            side_row_id: None,
            side_reticle: Reticle::new(0),
            filter: String::new(),
            side_filter: String::new(),
            folded: HashMap::new(),
            edit: None,
            textbox: None,
            popup: None,
            pty_modal: None,
            opened: false,
            tab: None,
            rooms: HashMap::new(),
            glide: None,
            carried: false,
            stop: 0,
            docks: [None, None, None],
            wrote: Column::List,
        }
    }

    fn room(&mut self) -> &mut Room {
        self.rooms.entry(self.tab).or_default()
    }

    /// Every row was replaced: put the cursor where the screen says.
    ///
    /// On another tab, the filter and the sidebar cursor describe the one that
    /// was LEFT. Carried across, a filter typed on one tab emptied the next.
    /// Here and not where a tab is picked, because a screen can switch its own:
    /// `p` on a branch is the pull requests tab.
    fn retarget(&mut self, rows: &mut Vec<Row>) {
        let tab = self.screen.tabs().map(|t| t.active);
        if tab != self.tab {
            self.tab = tab;
            self.top = 0;
            self.filter.clear();
            self.side_filter.clear();
            // The tab that is come back to may have been left with its sidebar
            // narrowed, and it was not told that this was over.
            self.screen.sidebar_searched(false, None);
            self.side_sel = 0;
            self.side_top = 0;
            self.side_row_id = None;
            self.side_reticle = Reticle::new(0);
            if self.folded.contains_key(&tab) {
                let at = self.screen.initial_sel();
                let at = self.refold(rows, Some(at)).unwrap_or(0);
                self.screen.focus(at);
            }
        }
        self.open(rows);
    }

    /// The rows were read again by the screen's own clock, with nobody having
    /// pressed anything. `before` and `sel` are the list and the cursor as they
    /// were.
    fn relisted(&mut self, rows: &[Row], before: &Places, sel: usize) {
        let Some(had) = before.get(sel).copied().flatten() else {
            return;
        };
        let vis = crate::filter::visible(rows, &self.filter);
        let now = places(rows, &vis);
        // Someone reading the pane is reading about ONE row, wherever the list
        // has put it.
        // Or writing under it: what is written is about that row too.
        if matches!(self.focus, Focus::Pane | Focus::Dock(Column::Pane, _)) {
            if let Some(at) = now.iter().position(|&id| id == Some(had)) {
                self.sel = at;
                self.reticle = Reticle::new(at);
            }
        }
        self.carried = now.get(self.sel).copied().flatten() == Some(had);
        if !self.carried {
            self.pane_top = 0;
        }
        if let Some(at) = under_cursor(rows, &vis, self.sel) {
            self.screen.focus(at);
        }
        self.glide = Glide::between(before, now);
    }

    /// Open every group, for as long as the filter has something to look for.
    /// One closed lists nothing, so `/` on a screen of closed groups, which is
    /// how the repositories open, found nothing and hid nothing.
    fn unfold(&mut self, rows: &mut Vec<Row>) {
        if self.folded.contains_key(&self.tab) {
            return;
        }
        if self.screen.searched(true, None) {
            // No flags of ours to put back.
            self.folded.insert(self.tab, Vec::new());
            *rows = self.screen.rows();
            return;
        }
        let folds = self.screen.folds();
        if folds.is_empty() {
            return;
        }
        let was = folds
            .into_iter()
            .map(|open| std::mem::replace(open, true))
            .collect();
        self.folded.insert(self.tab, was);
        *rows = self.screen.rows();
    }

    /// Put the groups back as they were, but for the one `keep` is in: closing
    /// that would take away the row that was looked for and found. Answers where
    /// `keep` is now.
    fn refold(&mut self, rows: &mut Vec<Row>, keep: Option<usize>) -> Option<usize> {
        let Some(mut was) = self.folded.remove(&self.tab) else {
            return keep;
        };
        if was.is_empty() {
            let id = keep.and_then(|row| rows.get(row)?.id);
            self.screen.searched(false, keep);
            *rows = self.screen.rows();
            let found = id.and_then(|id| rows.iter().position(|r| r.id == Some(id)));
            return found.or(keep);
        }
        let place = keep.map(|row| Place::of(rows, row));
        if let Some(open) = place
            .as_ref()
            .and_then(Place::needs)
            .and_then(|g| was.get_mut(g))
        {
            *open = true;
        }
        let folds = self.screen.folds();
        // Other groups than there were, when the list was read again meanwhile:
        // which is which is no longer known, so they stay open.
        if folds.len() == was.len() {
            for (open, was) in folds.into_iter().zip(was) {
                *open = was;
            }
        }
        *rows = self.screen.rows();
        place.map(|p| p.row(rows))
    }

    /// The field has nothing in it any more: the list as it was when `/` was
    /// pressed. Answers the row the cursor was on then.
    fn widen(&mut self, rows: &mut Vec<Row>) -> usize {
        let Some(Edit {
            what: Asking::Filter { was, unfolded },
            ..
        }) = self.edit
        else {
            return 0;
        };
        let keep = self.refold(rows, unfolded.then_some(was));
        let was = keep.unwrap_or(was);
        if let Some(edit) = &mut self.edit {
            // Its groups are as they were now, whatever is typed next.
            edit.what = Asking::Filter {
                was,
                unfolded: false,
            };
        }
        was
    }

    /// Put the cursor where the screen asks to open, with nothing animating.
    ///
    /// The start, a push, a `Flow::Retarget` and the first pop to a seeded
    /// screen all come through here. A push used to hard-code row 0, which was
    /// invisible for as long as nothing overrode `initial_sel` and then
    /// silently wrong for the first screen that did: `github` drilling into a
    /// failed run opened on the run's first job instead of on the step that
    /// failed.
    fn open(&mut self, rows: &[Row]) {
        let vis = crate::filter::visible(rows, &self.filter);
        self.sel = start_sel(self.screen.as_ref(), rows, &vis);
        self.sent = true;
        self.pane_top = 0;
        self.reticle = Reticle::new(self.sel);
        // The first time only. A `Flow::Retarget` comes through here too, and one
        // from a row would throw the keys up to the strip.
        if !self.opened && self.screen.opens_on_tabs() && self.screen.tabs().is_some() {
            self.focus = Focus::Tabs;
        }
        if let Some(at) = under_cursor(rows, &vis, self.sel) {
            self.screen.focus(at);
        }
        if let Some(row) = self.screen.initial_side_sel() {
            // One the filter hides leaves the cursor at the first that is left.
            let at = match self.side_filter.is_empty() {
                true => row,
                false => {
                    let vis = crate::filter::visible(&self.screen.sidebar(), &self.side_filter);
                    vis.iter().position(|&i| i == row).unwrap_or(0)
                }
            };
            self.side_sel = at;
            self.side_top = 0;
            self.side_row_id = None;
            self.side_reticle = Reticle::new(at);
        }
        self.opened = true;
    }

    /// Narrow the sidebar to `typed`, or list all of it. The screen is told where
    /// that opens or closes its groups; `keep` is as in `Screen::sidebar_searched`.
    fn narrow_sidebar(&mut self, typed: &str, keep: Option<usize>) {
        if typed.is_empty() != self.side_filter.is_empty() {
            self.screen.sidebar_searched(!typed.is_empty(), keep);
        }
        self.side_filter = typed.to_string();
    }

    /// List the whole sidebar again, with the cursor still on `row`.
    fn unfilter_sidebar(&mut self, row: Option<usize>) {
        self.narrow_sidebar("", row);
        self.side_back_to(row.unwrap_or(0), self.side_row_id);
    }

    /// Put the sidebar's cursor on `row` of the whole list. Where `id` is now
    /// another row, the next frame follows it there.
    fn side_back_to(&mut self, row: usize, id: Option<u64>) {
        self.side_sel = row;
        self.side_row_id = id;
        self.side_reticle = Reticle::new(row);
    }

    /// A key other than an arrow while the sidebar's filter is typed. `side` is
    /// the sidebar as it was drawn.
    fn type_in_sidebar(&mut self, action: Action, side: &[Row]) {
        let Some(edit) = &mut self.edit else { return };
        let Asking::Sidebar { was, id, kept } = edit.what else {
            return;
        };
        let keep = kept.then_some(was);
        match action {
            Action::Accept => {
                self.edit = None;
                return;
            }
            Action::Cancel => {
                self.edit = None;
                self.narrow_sidebar("", keep);
                self.side_back_to(was, id);
                return;
            }
            Action::Complete => edit.complete(side),
            _ => edit.typed(action),
        }
        if edit.text == self.side_filter {
            return;
        }
        let text = edit.text.clone();
        if text.is_empty() {
            // Its groups are as they were now, whatever is typed next.
            edit.what = Asking::Sidebar {
                was,
                id,
                kept: false,
            };
            self.narrow_sidebar("", keep);
            self.side_back_to(was, id);
            return;
        }
        self.narrow_sidebar(&text, None);
        let side = self.screen.sidebar();
        let vis = crate::filter::visible(&side, &text);
        self.side_sel = crate::filter::first_found(&side, &vis, &text);
        self.side_row_id = id_at(&side, &vis, self.side_sel);
    }
}

/// A text field with the keyboard.
struct Edit {
    what: Asking,
    text: String,
    /// What `tab` is going through, and which of them is in the field. Until
    /// another key is pressed.
    tabbed: Option<(Vec<(String, String)>, usize)>,
}

impl Edit {
    fn new(what: Asking, text: String) -> Self {
        Self {
            what,
            text,
            tabbed: None,
        }
    }

    /// A key that changes the text, and nothing for any other.
    fn typed(&mut self, action: Action) {
        self.tabbed = None;
        match action {
            Action::Type(c) => self.text.push(c),
            Action::DeleteWord => {
                let kept = self.text.trim_end();
                let word = kept.rfind(char::is_whitespace);
                // Whitespace can be more than one byte long.
                let end = word.map_or(0, |i| {
                    i + kept[i..].chars().next().map_or(0, char::len_utf8)
                });
                self.text.truncate(end);
            }
            Action::Backspace => {
                self.text.pop();
            }
            Action::Clear => self.text.clear(),
            _ => {}
        }
    }

    /// Fill in the last word, or the next thing it could have been.
    fn complete(&mut self, rows: &[Row]) {
        let (all, at) = match self.tabbed.take() {
            Some((all, at)) => {
                let next = (at + 1) % all.len();
                (all, next)
            }
            None => (crate::filter::completions(rows, &self.text), 0),
        };
        if let Some((text, _)) = all.get(at) {
            self.text.clone_from(text);
        }
        // With only one there is nothing to go through, and the next `tab` is
        // about what comes after it.
        if all.len() > 1 {
            self.tabbed = Some((all, at));
        }
    }

    /// The footer while a filter is typed. On a list with fields, a second line
    /// for what `tab` fills in: nobody looks for a name they were never shown.
    fn prompt(&self, rows: &[Row], vis: &[usize]) -> String {
        let typed = format!("filter: {}\u{2588}", self.text);
        let keys = "\u{2191}\u{2193} move \u{b7} enter keep \u{b7} esc clear";
        let Some((left, of)) = crate::filter::counted(rows, vis) else {
            return match vis {
                [] => format!("{typed}  (nothing matches)"),
                _ => format!("{typed}  {keys}"),
            };
        };
        let (all, at) = match &self.tabbed {
            Some((all, at)) => (all.clone(), Some(*at)),
            None => (crate::filter::completions(rows, &self.text), None),
        };
        let names: Vec<String> = all
            .iter()
            .enumerate()
            .map(|(i, (_, name))| match Some(i) == at {
                true => format!("\x1b[1;38;5;255m{name}\x1b[0m\x1b[38;5;244m"),
                false => name.clone(),
            })
            .collect();
        let tab = match names.is_empty() {
            true => "space for another \u{b7} a,b either \u{b7} -word without".into(),
            false => format!("tab  {}", names.join("  ")),
        };
        format!("{typed}  {left} of {of} \u{b7} {keys}\n{tab}")
    }
}

enum Asking {
    /// Narrowing the list. Every keystroke applies, so the list moves under
    /// you as you type -- which is what fzf did and what makes it feel like
    /// filtering rather than like a query box.
    Filter {
        /// The ROW the cursor was on, to put back if this is abandoned. A row
        /// rather than a position, because the position means something else
        /// the moment the filter changes.
        was: usize,
        /// Whether a filter was already on, so that `was` is a row of the list
        /// with every group open.
        unfolded: bool,
    },
    /// Narrowing the sidebar, in the same way.
    Sidebar {
        /// The row the cursor was on, and its `Row::moves_as`.
        was: usize,
        id: Option<u64>,
        /// Whether a filter was already on, as `Filter::unfolded`.
        kept: bool,
    },
    /// A value the SCREEN asked for, with its prompt.
    Screen(String),
}

/// What is left to do once a screen's answer has been applied to its frame.
enum Outcome {
    /// `Flow::Continue`: the screen did nothing with the key. For a direction
    /// that is the door to the next region.
    Nothing,
    /// Applied. Redraw.
    Applied,
    /// Applied, and what is on the terminal is not what was last drawn there,
    /// or belongs to another tab. A canvas has to draw itself whole again.
    Replaced,
    Quit,
    Pop,
    Push(Box<dyn Screen>),
}

/// Which region the keys are acting on.
///
/// ─── Why directional focus instead of a key per region ──────────────────
///
/// `Tab` used to be the only way to reach the strip, and a key that exists
/// solely to change what the other keys mean is a mode -- the thing this nav
/// contract is built to avoid. Riley's word for the fix was a smart TV, and it
/// is the right model: hjkl moves you around the screen, and the EDGE of a
/// region is the door to the next one.
///
/// The rule that makes it work without the screens knowing: a direction acts
/// within the focused region, and when it cannot -- the cursor is at the top
/// row, the tree node has nothing to collapse -- focus moves instead. For
/// `h`/`l` that is read straight off `Flow::Continue`, which already means
/// "nothing happened"; no screen had to change to take part.
///
/// `Tab` is bound to nothing: see `nav::Action::NextTab`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    /// The header strip. `h`/`l` change tab, `j` drops into the body.
    Tabs,
    /// The left column of a `Split::Sidebar` screen: its filters and
    /// controls. `l` crosses to the list, `k` off the top reaches the strip.
    Sidebar,
    /// The row list. The default, and where everything used to happen.
    List,
    /// The right-hand pane of a `Split::ListPane` screen. `j`/`k` scroll it,
    /// `h` goes back to the list.
    Pane,
    /// The line above a column, on one of its stops (`Frame::stop`). `h`/`l`
    /// go along the stops of every column, `j` drops into this one.
    Header(Column),
    /// The box under a column (`Screen::dock`), and where in it. `j` past the
    /// column's last row comes in on the text, and `k` goes back.
    Dock(Column, At),
}

impl Focus {
    /// The column the keys are in or above. None on the tab strip, which is
    /// above all of them.
    fn column(self) -> Option<Column> {
        match self {
            Focus::Tabs => None,
            Focus::Sidebar => Some(Column::Sidebar),
            Focus::List => Some(Column::List),
            Focus::Pane => Some(Column::Pane),
            Focus::Header(column) => Some(column),
            Focus::Dock(column, _) => Some(column),
        }
    }

    /// The rows or lines of `column`: where `j` goes from its header.
    fn under(column: Column) -> Self {
        match column {
            Column::Sidebar => Focus::Sidebar,
            Column::List => Focus::List,
            Column::Pane => Focus::Pane,
        }
    }
}

/// The columns in the order they stand, which is the order their headers are
/// asked for and their stops are walked in.
const COLUMNS: [Column; 3] = [Column::Sidebar, Column::List, Column::Pane];

/// Run `argv` with the terminal handed back, then take it again.
///
/// The child's status is deliberately ignored: a failed `make check` is
/// information, not an error for this process, and the user has just watched
/// the output scroll past. What matters is that the terminal comes back even
/// if the child dies badly -- hence resume() on every path.
///
/// In `dir` if one is given, and otherwise wherever this process is.
fn detach(
    term: &mut Terminal,
    out: &mut impl Write,
    argv: &[String],
    dir: Option<&Path>,
) -> io::Result<()> {
    let Some((program, args)) = argv.split_first() else {
        return Ok(());
    };
    term.suspend()?;
    let status = {
        let _child_owns_ctrl_c = ChildOwnsCtrlC::new();
        let mut child = Command::new(program);
        child.args(args);
        if let Some(dir) = dir {
            child.current_dir(dir);
        }
        child.status()
    };
    // A beat to read the last line before the alternate screen swallows it.
    let _ = writeln!(out);
    let _ = match &status {
        Ok(s) if s.success() => writeln!(out, "  done — enter to go back"),
        Ok(s) => match s.code() {
            Some(code) => writeln!(out, "  exited {code} — enter to go back"),
            None => writeln!(out, "  interrupted — enter to go back"),
        },
        Err(e) => writeln!(out, "  could not run {program}: {e} — enter to go back"),
    };
    let _ = out.flush();
    // Read on the RESTORED terminal, so this is a line-buffered wait rather
    // than a raw keypress. Resuming first would swap the screen out from under
    // the output the user is being asked to read.
    let mut sink = String::new();
    let _ = io::stdin().read_line(&mut sink);
    term.resume()
}

/// While a detached child runs, ctrl-c and ctrl-\ are the CHILD's.
///
/// The tty is cooked again by then, so both keys signal the whole foreground
/// process group -- this process included, and its default answer is to die.
/// Stopping `gh run watch` took the TUI with it.
///
/// A handler that does nothing, rather than `SIG_IGN`: an ignored signal stays
/// ignored across `exec`, so the child could not be interrupted either, while a
/// handler is reset to the default there. The old dispositions come back on
/// drop, so ctrl-c at the "enter to go back" prompt still leaves.
struct ChildOwnsCtrlC {
    int: libc::sighandler_t,
    quit: libc::sighandler_t,
}

extern "C" fn stay(_: libc::c_int) {}

impl ChildOwnsCtrlC {
    fn new() -> Self {
        let stay = stay as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: `stay` does nothing, which is async-signal-safe, and it is
        // a valid handler for the life of the process.
        unsafe {
            Self {
                int: libc::signal(libc::SIGINT, stay),
                quit: libc::signal(libc::SIGQUIT, stay),
            }
        }
    }
}

impl Drop for ChildOwnsCtrlC {
    fn drop(&mut self) {
        // SAFETY: both values are dispositions `signal` itself returned.
        unsafe {
            libc::signal(libc::SIGINT, self.int);
            libc::signal(libc::SIGQUIT, self.quit);
        }
    }
}

/// Apply what a screen answered, whichever of its handlers answered.
///
/// One function because there were four copies of this match, one per place a
/// screen is asked something, and they had drifted: a sidebar pick returned
/// `Flow::Dirty` and the list beside it was never re-read, so `enter` opened a
/// row other than the one on screen; and a question answered with another
/// question never opened the second field. A `Flow` now means the same thing
/// wherever it comes from.
fn apply(
    flow: Flow,
    frame: &mut Frame,
    rows: &mut Vec<Row>,
    term: &mut Terminal,
    out: &mut impl Write,
) -> io::Result<Outcome> {
    match flow {
        Flow::Continue => return Ok(Outcome::Nothing),
        Flow::Quit => return Ok(Outcome::Quit),
        Flow::Pop => return Ok(Outcome::Pop),
        Flow::Push(next) => return Ok(Outcome::Push(next)),
        Flow::Dirty => *rows = frame.screen.rows(),
        Flow::Detach(argv) => {
            detach(term, out, &argv, None)?;
            *rows = frame.screen.rows();
            return Ok(Outcome::Replaced);
        }
        Flow::DetachIn { dir, argv } => {
            detach(term, out, &argv, Some(&dir))?;
            *rows = frame.screen.rows();
            return Ok(Outcome::Replaced);
        }
        Flow::Ask { label, initial } => {
            frame.edit = Some(Edit::new(Asking::Screen(label), initial));
        }
        Flow::Edit {
            title,
            initial,
            multiline,
            masked,
            max_len,
        } => {
            frame.textbox = Some(TextBox::new(title, initial, multiline, masked, max_len));
        }
        Flow::Menu { items, at } => match Menu::new(items, at) {
            Some(mut menu) => {
                menu.beside = frame.screen.menu_at_end().is_some()
                    && matches!(frame.focus, Focus::List | Focus::Sidebar | Focus::Pane);
                frame.popup = Some(Popup::Menu(menu));
            }
            // Nothing to pick from is nothing picked.
            None => {
                let follow = frame.screen.chosen(None);
                return apply(follow, frame, rows, term, out);
            }
        },
        Flow::Grid { title, names } => match Grid::new(&title, names) {
            Some(grid) => frame.popup = Some(Popup::Grid(grid)),
            None => {
                let follow = frame.screen.chosen(None);
                return apply(follow, frame, rows, term, out);
            }
        },
        Flow::EditPty {
            title,
            argv,
            result_path,
        } => {
            let (cols, screen_rows) = Terminal::size()?;
            match PtyModal::spawn(title.clone(), &argv, result_path, cols, screen_rows) {
                Ok(pm) => {
                    frame.pty_modal = Some(pm);
                }
                // A box that says so. Going back to the screen looks like the
                // key did nothing.
                Err(e) => {
                    let program = argv.first().map_or("", String::as_str);
                    let why = format!("{program}: {e}");
                    frame.pty_modal = Some(PtyModal::not_started(title, &why, cols, screen_rows));
                }
            }
        }
        // Every row was replaced, so clamping the old index would land the
        // cursor somewhere arbitrary. The screen is asked where to open,
        // exactly as it is on a push.
        Flow::Retarget => {
            *rows = frame.screen.rows();
            frame.retarget(rows);
            return Ok(Outcome::Replaced);
        }
        Flow::Focus(column) => {
            frame.focus = Focus::under(column);
            frame.filter.clear();
            *rows = frame.screen.rows();
            frame.retarget(rows);
            return Ok(Outcome::Replaced);
        }
        Flow::Write(column) => {
            frame.focus = Focus::Dock(column, At::Typing);
            *rows = frame.screen.rows();
        }
    }
    Ok(Outcome::Applied)
}

fn event_loop(
    screens: Vec<Box<dyn Screen>>,
    settings: Settings,
    term: &mut Terminal,
) -> io::Result<()> {
    let mut out = io::stdout();
    // A frame is assembled here and written once. Queued straight into stdout
    // it left in a thousand small writes through a 1KB buffer, so the terminal
    // could paint between the clear and what was drawn over it.
    //
    // A `Vec` and not a `BufWriter`: a panic restores the terminal first and
    // THEN unwinds, and a `BufWriter` dropped on the way out would flush its
    // half-drawn frame over the panic message. A `Vec` drops silently.
    let mut buf: Vec<u8> = Vec::new();
    // What is left of a paste, still to be typed into the field it landed in.
    let mut pasted: VecDeque<char> = VecDeque::new();
    let mut keys = Keymap::default();
    let mut stack: Vec<Frame> = screens.into_iter().map(Frame::new).collect();
    // Only the TOP screen is focused and asked for rows. The ones underneath
    // are untouched until popped to, which is what keeps a seeded path free.
    // With no screens at all there is nothing to show.
    let Some(first) = stack.last_mut() else {
        return Ok(());
    };
    let mut rows = first.screen.rows();
    first.open(&rows);
    let mut last = Instant::now();
    let mut pane_dirty = true;
    // The cursor came to a stop in the pane, which is to be in sight.
    let mut stop_moved = false;
    let mut busy = false;
    let mut pane_lines = 0usize;
    let mut pane_room = 0usize;
    // Where a canvas is on the terminal, drawn and whole, if one is.
    let mut canvas_at: Option<Region> = None;
    // How the window was divided when it was last drawn.
    let mut drawn_as: Option<Columns> = None;
    // And whether its columns were flat or in cards.
    let mut drawn_look: Option<Chrome> = None;
    // Where a popup was last drawn: what was under it has to be drawn again.
    let mut popup_drawn: Option<Spot> = None;
    // What each row of a list was last drawn as.
    let mut painted = Painted::new();
    // The command behind the screen, and how the bottom of the window was
    // divided between it and the footer when last drawn.
    let mut bar = Bar::default();
    let mut drawn_foot: Option<Foot> = None;
    let mut drawn_corner = 0;
    // Where each column's dock was when it was last drawn.
    let mut berthed: [Option<Berth>; 3] = [None; 3];
    // What the screen answered when it was told that a dock's text changed
    // with no key pressed: an edit of its own, or a paste. Acted on where a
    // key's answer is.
    let mut told: Option<Flow> = None;

    loop {
        let depth = stack.len();
        let frame = stack.last_mut().expect("stack is never empty");
        // Drain embedded PTY modal I/O and check if the child (e.g. nvim) exited.
        if let Some(answer) = frame.pty_modal.as_mut().and_then(PtyModal::poll_io) {
            frame.pty_modal = None;
            let flow = frame.screen.answered(answer);
            let done_outcome = apply(flow, frame, &mut rows, term, &mut out)?;
            rows = frame.screen.rows();
            vis_clamp_after_modal(frame, &rows);
            pane_dirty = true;
            canvas_at = None;
            painted.clear();
            match done_outcome {
                Outcome::Quit => return Ok(()),
                Outcome::Push(next) => {
                    let mut pushed = Frame::new(next);
                    rows = pushed.screen.rows();
                    pushed.open(&rows);
                    stack.push(pushed);
                }
                Outcome::Pop if depth > 1 => {
                    stack.pop();
                    let back = stack.last_mut().expect("root is never popped");
                    rows = back.screen.rows();
                    if !back.opened {
                        back.open(&rows);
                    }
                }
                _ => {}
            }
            last = Instant::now();
            continue;
        }
        // `frame.sel` is a POSITION in `vis`, never a row index. The screen is
        // handed `vis[sel]`, which is ITS index -- the translation happens at
        // this boundary and nowhere else, which is why no screen knows a
        // filter exists and why every screen already written gained filtering
        // without a line changing in it.
        let mut vis = crate::filter::visible(&rows, &frame.filter);
        let left = (!frame.filter.is_empty()).then_some(vis.as_slice());
        if frame.screen.narrowed(left) {
            rows = frame.screen.rows();
            vis = crate::filter::visible(&rows, &frame.filter);
        }
        // Wherever these rows came from -- a key, a refresh that landed, a
        // group that closed -- the cursor rests on one that can be selected.
        // A screen that answered `Flow::Dirty` after closing a group used to
        // leave it on the blank row that took the place of what it was on.
        let stepping = frame.screen.block_step();
        let mut rested = settled(&rows, &vis, frame.sel);
        if matches!(frame.focus, Focus::Dock(Column::List, _)) {
            rested = followed(&rows, &vis, rested, frame.tail);
        }
        if stepping {
            rested = rest(&rows, &vis, rested);
        }
        if rested != frame.sel {
            frame.sel = rested;
            // And the screen is told, as it is when a key moves the cursor:
            // what it believes about where the cursor is has to stay true.
            if let Some(at) = under_cursor(&rows, &vis, rested) {
                frame.screen.focus(at);
            }
            pane_dirty = true;
        }
        // `None` when a filter hides every row. There is nothing to act ON
        // then, and a key sent with a made-up row 0 would act on a row nobody
        // can see -- so nothing is sent, and no pane is drawn, until something
        // is showing again.
        let cur = under_cursor(&rows, &vis, frame.sel);
        let (cols, screen_rows) = Terminal::size()?;
        let split = frame.screen.split();
        let sided = matches!(split, Split::Sidebar | Split::SidebarListPane);
        let paned = matches!(split, Split::ListPane | Split::SidebarListPane);
        let three_pane = matches!(split, Split::SidebarListPane);
        if !paned && frame.focus == Focus::Pane {
            frame.focus = Focus::List;
            frame.room().collapse = frame.room().collapse.min(1);
        }
        if !three_pane && frame.room().collapse > 1 {
            frame.room().collapse = 1;
        }
        // The sidebar's rows, and its own visible list: all of them, but on a
        // screen whose sidebar can be narrowed.
        let side: Vec<Row> = if sided {
            frame.screen.sidebar()
        } else {
            Vec::new()
        };
        let svis = crate::filter::visible(&side, &frame.side_filter);
        // Follow the sidebar row's identity (`Row::moves_as`) if rows were
        // inserted or removed above the cursor (e.g. a new unread channel).
        if let Some(id) = frame.side_row_id {
            if id_at(&side, &svis, frame.side_sel) != Some(id) {
                if let Some(pos) = svis.iter().position(|&i| side[i].id == Some(id)) {
                    frame.side_sel = pos;
                    frame.side_reticle = Reticle::new(pos);
                }
            }
        }
        frame.side_sel = settled(&side, &svis, frame.side_sel);
        frame.side_row_id = id_at(&side, &svis, frame.side_sel);
        // The row the sidebar's cursor is on, as `cur` is the list's. A sidebar
        // with no rows still sends its keys, about row 0: it has something to say
        // when there is nothing in it. One with every row filtered away does not.
        let side_cur = match frame.side_filter.is_empty() {
            true => Some(frame.side_sel),
            false => svis.get(frame.side_sel).copied(),
        };
        // The brackets chase their cursor from HERE, once per frame, rather
        // than from each place a cursor can move. A cursor moved by a clamp
        // above -- a refresh that shortened the list -- used to leave them
        // aimed at a row that was gone. Aiming where they already point does
        // nothing.
        frame.reticle.aim(frame.sel);
        frame.side_reticle.aim(frame.side_sel);
        let within = frame.focus.column();
        if within != frame.told {
            frame.told = within;
            frame.screen.keys_in(within);
            rows = frame.screen.rows();
        }
        // A block has a bar and no brackets, and brackets that are not drawn
        // must not keep the loop awake on their way to it.
        if blocked(&rows, &vis, frame.sel) {
            frame.reticle = Reticle::new(frame.sel);
        }
        if blocked(&side, &svis, frame.side_sel) {
            frame.side_reticle = Reticle::new(frame.side_sel);
        }
        let tabs = frame.screen.tabs();
        frame.tab = tabs.as_ref().map(|t| t.active);
        // A region with the keys is on the screen, however it came by them: `h`,
        // `/`, or `j` from the strip. So a column that was put away comes back
        // here and not at each of the places that can move the focus.
        //
        // A header with the keys counts as its column: the cursor is above the
        // rows it belongs to, and they stay where it can see them.
        let heads = COLUMNS.map(|column| frame.screen.header(column));
        let headed = heads.iter().any(Option::is_some);
        if let Focus::Header(column) = frame.focus {
            let there = match column {
                Column::Sidebar => sided,
                Column::List => true,
                Column::Pane => paned,
            };
            // Nothing to stand on: the screen took the stops away, or the
            // column itself.
            let stops = heads[column as usize].as_ref().map_or(0, stops_in);
            if !there {
                frame.focus = Focus::List;
            } else if stops == 0 {
                frame.focus = Focus::under(column);
            }
        }
        // The box under each column, and the text held for it. A change the
        // screen wants made to that is made before anything is measured: the
        // box is as tall as its text.
        let docks = COLUMNS.map(|column| match column {
            Column::Sidebar => None,
            column => frame.screen.dock(column),
        });
        for (i, dock) in docks.iter().enumerate() {
            Docked::hold(&mut frame.docks[i], dock.as_ref());
            let Some(docked) = frame.docks[i].as_mut() else {
                continue;
            };
            // One answer at a time is waiting to be acted on, and under a
            // program that has the whole keyboard none would be.
            if told.is_none() && pasted.is_empty() && frame.pty_modal.is_none() {
                if let Some(edit) = frame.screen.dock_edit(COLUMNS[i]) {
                    told = Some(frame.screen.on_dock(COLUMNS[i], docked.edit(edit)));
                }
            }
        }
        // A dock with the keys is on the screen, as a header is. One the
        // screen no longer has gives them to the column it was under.
        if let Focus::Dock(column, _) = frame.focus {
            let there = match column {
                Column::Sidebar => sided,
                Column::List => true,
                Column::Pane => paned,
            };
            if !there {
                frame.focus = Focus::List;
            } else if docks[column as usize].is_none() {
                frame.focus = Focus::under(column);
            }
        }
        // What could be written where the caret is, in the one box that is typed
        // in and has nothing over it.
        let bare = frame.popup.is_none() && frame.textbox.is_none() && frame.pty_modal.is_none();
        let typed_in = match frame.focus {
            Focus::Dock(column, At::Typing) if bare => Some(column),
            _ => None,
        };
        for (docked, column) in frame.docks.iter_mut().zip(COLUMNS) {
            let Some(docked) = docked else { continue };
            if typed_in == Some(column) {
                let offers = frame.screen.offers(column, docked.before());
                docked.offer(offers);
            } else {
                docked.withdraw();
            }
        }
        let offering = frame.docks.iter().flatten().any(|d| d.menu().is_some());
        let within = frame.focus.column();
        let on_left = match split {
            Split::Sidebar | Split::SidebarListPane => within == Some(Column::Sidebar),
            _ => within == Some(Column::List),
        };
        if on_left {
            frame.room().show_all();
        } else if three_pane && within == Some(Column::List) && frame.room().collapse >= 2 {
            frame.room().collapse = 1;
        }
        // Asked before the columns are divided, because a card's borders are
        // part of what decides how many of them the window has room for.
        let look = frame.screen.chrome();
        let framed = look == Chrome::Framed;
        // What is in a card is drawn on the card.
        let levels = framed.then(surfaces).flatten();
        let surface = levels.map_or(String::new(), |[card, _]| background(card));
        let card = if framed { CARD } else { 0 };
        let fit = frame.room().fit(if sided { &side } else { &rows }, cols);
        let crowded = crowded(&split, cols, fit, card);
        let columns = Columns::of(
            &split,
            cols,
            fit,
            frame.room().collapse,
            on_left,
            within == Some(Column::Pane),
            card,
        );
        // Every region has moved, and so has the divider.
        if drawn_as.replace(columns) != Some(columns) {
            pane_dirty = true;
        }
        // Flat is not a card with its border left off: every row is somewhere
        // else.
        if drawn_look.replace(look) != Some(look) {
            pane_dirty = true;
        }
        // Before the footer is written, because it says where the canvas is
        // scrolled to, and that moves with what has just arrived.
        let mut paints = Vec::new();
        let mut canvas_place = None;
        if canvas_at.is_some() {
            if let Some(canvas) = frame.screen.canvas() {
                paints = canvas.paint(false);
                canvas_place = canvas.place();
            }
        }
        // Where the cursor can be in the pane as it was last drawn, which is
        // the pane the next key is about.
        let mut pane_stops = match paned && canvas_at.is_none() {
            true => frame.screen.pane_stops(),
            false => Vec::new(),
        };
        frame.pane_stop = frame.pane_stop.min(pane_stops.len().saturating_sub(1));
        let on_stop = stop_said(frame, &pane_stops);
        // Each region says what ITS keys do. The screen only speaks for the
        // list, because that is the only region whose contents it owns -- and a
        // footer that still advertised `enter runs it` while the keys were
        // talking to the pane would be the kind of small lie that gets
        // believed.
        //
        // Each says it key by key, so that a screen that names its own keys as
        // items has the framework's drawn like them. For any other screen they
        // are put together as the one string they always were.
        let key = FooterItem::new;
        let boxes = frame.screen.boxes();
        let styled = frame.screen.footer_items();
        // The filter `/` would change from here, and the other column's.
        let in_side = within == Some(Column::Sidebar) && frame.screen.sidebar_filter();
        let (here, there, other) = match in_side {
            true => (&frame.side_filter, &frame.filter, "the list"),
            false => (&frame.filter, &frame.side_filter, "the sidebar"),
        };
        let unfiltered = here.is_empty();
        let said = match &frame.edit {
            // The field IS the footer. A separate line for it would cost a row
            // on every screen to serve the one moment something is being
            // typed, and the footer is already where this program answers
            // "what do the keys do now".
            Some(e) => {
                let field = match &e.what {
                    Asking::Filter { .. } => e.prompt(&rows, &vis),
                    Asking::Sidebar { .. } => e.prompt(&side, &svis),
                    Asking::Screen(label) => {
                        format!(
                            "{label}: {}\u{2588}  enter accept \u{b7} esc cancel",
                            e.text
                        )
                    }
                };
                match styled {
                    None => Said::Text(field),
                    // What is typed is no key, so none of it is drawn as one.
                    Some(_) => {
                        Said::Items(field.lines().map(|l| vec![FooterItem::note(l)]).collect())
                    }
                }
            }
            None => {
                // The position, not the visible range: the range would need the
                // pane height, which comes from the layout, which needs this
                // footer's line count. Circular for no gain.
                let at = match (canvas_at, canvas_place) {
                    (None, _) => Some((frame.pane_top + 1, pane_lines)),
                    (_, place) => place,
                };
                // A screen that names its keys one by one has few words for
                // each, and the framework's beside them are as short.
                let own = match (&frame.popup, styled.is_some()) {
                    (Some(popup), _) => Some(popup.keys()),
                    _ if offering => Some(vec![
                        FooterItem::new("\u{2191}/\u{2193}", "move"),
                        FooterItem::new("enter", "pick"),
                        FooterItem::new("esc", "close"),
                    ]),
                    (None, short) if on_stop.is_some() => {
                        Some(on_stop.clone().flatten().unwrap_or(stop_keys(short)))
                    }
                    (None, true) => brief_keys(frame.focus, columns.left(), at),
                    (None, false) => region_keys(frame.focus, columns.left(), at),
                };
                // The pane is not on the screen to be seen, so it has to be
                // said that there is one.
                // Among boxes that is `space`: `l` goes to the next one first,
                // and from any but the last in a row it never gets to the pane.
                let across = if boxes { "space" } else { "l" };
                let beside = (frame.focus == Focus::List && paned && !columns.right())
                    .then(|| key(across, "opens what is beside this"));
                // For the same reason it is said with the pane in sight, where
                // a plain list has `l` go straight there.
                let to_pane = (frame.focus == Focus::List && paned && boxes && columns.right())
                    .then(|| key("space", "to the pane"));
                let mut extra: Vec<_> = to_pane.into_iter().collect();
                // Said out loud, because a list that is quietly hiding rows is
                // the worst thing a filter can do -- you look for something,
                // it is not there, and nothing says why. Added to whichever
                // region's keys are showing, not put in place of them.
                if !here.is_empty() {
                    extra.extend([
                        FooterItem::note(format!("filtering on \"{here}\"")),
                        key("/", "to change"),
                        key("esc", "to clear"),
                    ]);
                }
                if !there.is_empty() {
                    let note = format!("{other} is filtered on \"{there}\"");
                    extra.push(FooterItem::note(note));
                }
                match styled {
                    None => {
                        let region = match (own, beside) {
                            (Some(own), _) => crate::footer::said(&own),
                            (None, Some(beside)) => format!(
                                "{}\n{}",
                                crate::footer::said(&[beside]),
                                frame.screen.footer()
                            ),
                            (None, None) => frame.screen.footer(),
                        };
                        Said::Text(match extra.is_empty() {
                            true => region,
                            false => format!(
                                "{region}{}{}",
                                crate::command::DOT,
                                crate::footer::said(&extra)
                            ),
                        })
                    }
                    Some(items) => {
                        let mut lines = match (own, beside) {
                            (Some(own), _) => vec![own],
                            (None, Some(beside)) => vec![vec![beside], items],
                            (None, None) => vec![items],
                        };
                        if let Some(last) = lines.last_mut() {
                            last.extend(extra);
                        }
                        Said::Items(lines)
                    }
                }
            }
        };
        // What `<` and `>` would do now. Not from the pane while both are there,
        // where `enter` is the same thing and already named; nor in a window
        // with room for one column, where `h` and `l` are.
        let (narrower, wider) = (key("<", "collapse"), key(">", "expand"));
        let resize = if crowded || !(sided || paned) {
            None
        } else if three_pane {
            match frame.room().collapse {
                0 => Some(vec![narrower]),
                1 => Some(vec![narrower, wider]),
                _ => Some(vec![wider]),
            }
        } else if columns == Columns::Right {
            Some(vec![wider])
        } else {
            (frame.focus != Focus::Pane).then_some(vec![narrower])
        };
        bar.show(frame.screen.command());
        let writing = matches!(frame.focus, Focus::Dock(_, At::Typing));
        let own_keys = if frame.popup.is_some() {
            framework_keys(false, None, None, 1)
        } else if frame.edit.is_some() || writing {
            Vec::new()
        } else {
            framework_keys(unfiltered, bar.key(), resize, depth)
        };
        let (under, shown) = match (said, bar.size(cols)) {
            (Said::Text(foot), size) => {
                let keys: Vec<String> = own_keys.iter().map(|k| crate::footer::said(k)).collect();
                match size {
                    Some(size) => {
                        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                        let (under, foot) = Foot::beside(&foot, &keys, size, cols);
                        (under, Shown::Text(foot, Vec::new()))
                    }
                    None => match settings.footer_keys {
                        FooterKeys::Cut => (Foot::alone(&foot, cols), Shown::Text(foot, keys)),
                        FooterKeys::Wrap => {
                            let foot = crate::footer::under(&foot, &keys, Foot::text_cells(cols));
                            (Foot::alone(&foot, cols), Shown::Text(foot, Vec::new()))
                        }
                    },
                }
            }
            (Said::Items(lines), Some(size)) => {
                let cells = crate::footer::cells(Foot::room(size, cols));
                let lines = crate::footer::beside(&lines, &own_keys, cells);
                (
                    Foot::by_the_box(rows_of(&lines), size, cols),
                    Shown::Items(lines),
                )
            }
            (Said::Items(lines), None) => {
                let cells = crate::footer::cells(cols);
                let lines = crate::footer::alone(&lines, &own_keys, cells, settings.footer_keys);
                (Foot::of(rows_of(&lines), cols), Shown::Items(lines))
            }
        };
        // A popup names fewer keys than what it is over, and the screen behind
        // it would move down into the row that left.
        let under = match drawn_foot.filter(|_| frame.popup.is_some()) {
            Some(was) => under.as_tall_as(was),
            None => under,
        };
        // The box names its own keys on its border, and the ones below it would
        // be typed. Blank but as tall, so nothing behind the box moves.
        let boxed = frame.textbox.is_some() || frame.pty_modal.is_some();
        let shown = match shown {
            Shown::Text(..) if boxed => Shown::Text("\n".repeat(under.lines.into()), Vec::new()),
            Shown::Items(_) if boxed => Shown::Items(Vec::new()),
            shown => shown,
        };
        let status = frame.screen.status(cols);
        let status = crate::width::clean(&status);
        let corner = corner(&status, cols);
        // The tabs or the title have another width.
        if std::mem::replace(&mut drawn_corner, corner) != corner {
            pane_dirty = true;
        }
        // The list, the pane and the divider all end where this begins.
        if drawn_foot.replace(under) != Some(under) {
            pane_dirty = true;
        }
        let geo = layout(screen_rows, tabs.is_some(), under.height);
        let geo = match look {
            Chrome::Framed => geo.framed(screen_rows, tabs.is_some()),
            Chrome::Flat if headed => geo.headed(screen_rows, tabs.is_some()),
            Chrome::Ruled if headed => geo.headed(screen_rows, tabs.is_some()).ruled(),
            Chrome::Flat | Chrome::Ruled => geo,
        };
        // Where each column on the screen is, and the part of it that is its
        // own to draw in. Whatever draws in a column, or counts its rows, is
        // told here and nowhere else.
        let spans = spans(columns, &split, cols, framed);
        let seats: [Option<Seat>; 3] = std::array::from_fn(|i| {
            let seat = spans[i].map(|span| seat(COLUMNS[i], span, &geo, screen_rows))?;
            // Boxes in a card would be a border around borders.
            let bare = boxes && COLUMNS[i] == Column::List;
            Some(if bare { seat.bare() } else { seat })
        });
        let [side_seat, list_seat, pane_seat] = seats;
        // Where each row is, on a screen whose list is boxes. `frame.top` is
        // then a line of them and not a position in the list.
        let tiles = list_seat
            .filter(|_| boxes)
            .map(|s| Tiles::of(&rows, &vis, s.inner.w));
        // Each dock is across the bottom of what is its column's own, inside a
        // card's border, and the two are level: the pane's ends where the
        // list's does, a row above the footer on a flat screen. That row is
        // the space between a box and the keys under it. Given to the box
        // (2026-12-23), a raised one stood on the footer's strip.
        let level = u16::try_from(geo.list_h).unwrap_or(u16::MAX);
        let berths = COLUMNS.map(|column| {
            let i = column as usize;
            if column == Column::Sidebar {
                return None;
            }
            let (dock, docked) = (docks[i].as_ref()?, frame.docks[i].as_mut()?);
            let Rect { x, y, w, h } = seats[i]?.inner;
            let rows = if boxes { h } else { h.min(level) };
            crate::dock::berth(dock, docked, (x, x + w), y + rows, rows)
        });
        // A box that grew a line took it from the rows above.
        if berthed != berths {
            berthed = berths;
            pane_dirty = true;
        }
        // The window has no room for the box the keys were in.
        if let Focus::Dock(column, _) = frame.focus {
            if berths[column as usize].is_none() {
                frame.focus = Focus::under(column);
                pane_dirty = true;
            }
        }
        let list_h = list_seat.map_or(geo.list_h, |s| {
            usize::from(above(
                berths[Column::List as usize].as_ref(),
                s.inner.y,
                s.inner.h,
            ))
        });
        let side_h = side_seat.map_or(geo.list_h, |s| usize::from(s.inner.h));
        // What the cursor is on: its row, or every row of its block.
        let held = if stepping {
            item(&rows, &vis, frame.sel)
        } else {
            (frame.sel, frame.sel)
        };
        frame.tail = tail(&rows, &vis, frame.sel);
        if tiles.is_none() {
            frame.top = filled(&rows, &vis, frame.top, held, list_h);
        }
        let side_held = (frame.side_sel, frame.side_sel);
        frame.side_top = filled(&side, &svis, frame.side_top, side_held, side_h);

        // Keep each cursor on screen.
        let sent = std::mem::take(&mut frame.sent);
        if let Some(tiles) = &tiles {
            frame.top = tiles.scroll(frame.top, frame.sel, list_h);
            frame.glide = None;
        } else {
            if sent {
                frame.top = landed(frame.top, held.0, list_h, vis.len());
            }
            frame.top = kept(&rows, &vis, frame.top, held, list_h);
        }
        frame.side_top = scrolled(frame.side_top, frame.side_sel, side_h);

        // Cards have a border each, and the cell between two is not a line.
        let dividers = if framed {
            Vec::new()
        } else {
            columns.dividers()
        };
        // Each header in the room its column has now. What is drawn is what
        // can be reached: a stop the window has no room for is not a place
        // the cursor can be.
        //
        // A card always has one, as wide as what is in the card and starting
        // where its rows' labels do.
        let placed: [Vec<Placed>; 3] = std::array::from_fn(|i| {
            let bare = framed && boxes && COLUMNS[i] == Column::List;
            let Some(seat) = seats[i].filter(|_| (headed || framed) && !bare) else {
                return Vec::new();
            };
            let (x0, mut x1) = head_span(seat, framed);
            if geo.head == Some(0) {
                x1 = x1.min(cols - corner);
            }
            let margin = if COLUMNS[i] == Column::Pane && !framed {
                2
            } else {
                MARGIN
            };
            match &heads[i] {
                Some(header) => place(header, x0, x1, margin),
                // The list's own name, where the title would have said it.
                None if COLUMNS[i] == Column::List => {
                    let title = format!("\x1b[1m{}", frame.screen.title());
                    let named = Header {
                        left: vec![HeaderItem::text(title)],
                        right: vec![HeaderItem::text(frame.screen.title_end())],
                    };
                    place(&named, x0, x1, margin)
                }
                None => Vec::new(),
            }
        });
        let reach: Vec<(Column, usize)> = COLUMNS
            .iter()
            .zip(&placed)
            .flat_map(|(&column, items)| items.iter().filter_map(move |p| Some((column, p.stop?))))
            .collect();
        if let Focus::Header(column) = frame.focus {
            let nearest = reach
                .iter()
                .filter(|(c, _)| *c == column)
                .map(|&(_, stop)| stop)
                .min_by_key(|stop| stop.abs_diff(frame.stop));
            match nearest {
                Some(stop) if stop != frame.stop => {
                    frame.stop = stop;
                    pane_dirty = true;
                }
                Some(_) => {}
                // The window has no room for any of them.
                None => {
                    frame.focus = Focus::under(column);
                    pane_dirty = true;
                }
            }
        }

        // A toolbar is placed as a header is, and what is drawn of it is what
        // can be reached.
        let tools: [Vec<Tool>; 3] = std::array::from_fn(|i| {
            let (Some(dock), Some(berth)) = (&docks[i], berths[i]) else {
                return Vec::new();
            };
            let (x0, x1, margin) = crate::dock::tools_span((berth.x, berth.x + berth.width));
            let placed = place(&dock.tools, x0, x1, margin).into_iter();
            placed
                .map(|p| Tool {
                    x: p.x,
                    text: p.text,
                    cells: p.cells,
                    stop: p.stop,
                })
                .collect()
        });
        if let Focus::Dock(column, At::Tools) = frame.focus {
            let i = column as usize;
            let reach = crate::dock::stops(&tools[i]);
            if let Some(docked) = frame.docks[i].as_mut() {
                match reach.iter().min_by_key(|stop| stop.abs_diff(docked.stop)) {
                    Some(&stop) => docked.stop = stop,
                    // The window has no room for any of them.
                    None => {
                        frame.focus = Focus::Dock(column, At::Text);
                        pane_dirty = true;
                    }
                }
            }
        }

        // What a menu opens beside: whatever has the keys.
        let door = || {
            let row_door = |s: Seat, column: Column, line: usize| {
                let y = s.inner.y + u16::try_from(line).unwrap_or(0).min(s.inner.h);
                let end = frame.screen.menu_at_end();
                // The first row the column does not have: its box's, if it has
                // one.
                let limit = berths[column as usize].map_or(screen_rows, |berth| berth.y);
                Door {
                    x: s.inner.x + end.map_or(MARGIN, |clear| s.inner.w.saturating_sub(clear)),
                    under: y + 1,
                    over: y,
                    lap: None,
                    end: end.map(|_| limit),
                }
            };
            Some(match frame.focus {
                Focus::Header(column) => {
                    let items = &placed[column as usize];
                    let on = items.iter().find(|p| p.stop == Some(frame.stop))?;
                    Door {
                        x: on.x,
                        under: geo.header_h,
                        over: geo.head?,
                        lap: None,
                        end: None,
                    }
                }
                // Over the whole box: what is being written stays in view.
                Focus::Dock(column, at) => {
                    let i = column as usize;
                    let berth = berths[i]?;
                    let stop = frame.docks[i].as_ref().map(|docked| docked.stop);
                    let on = tools[i]
                        .iter()
                        .find(|tool| at == At::Tools && tool.stop.is_some() && tool.stop == stop);
                    Door {
                        x: on.map_or(berth.x + MARGIN, |tool| tool.x),
                        under: berth.y + berth.height(),
                        over: berth.y,
                        lap: None,
                        end: None,
                    }
                }
                Focus::Sidebar => row_door(
                    side_seat?,
                    Column::Sidebar,
                    frame.side_sel.saturating_sub(frame.side_top),
                ),
                // A block taller than the window is scrolled with the cursor on a
                // row over the top of it.
                Focus::List => match &tiles {
                    None => row_door(
                        list_seat?,
                        Column::List,
                        frame.sel.saturating_sub(frame.top),
                    ),
                    Some(tiles) => {
                        let (x, line) = tiles.label_of(frame.sel)?;
                        let door =
                            row_door(list_seat?, Column::List, line.saturating_sub(frame.top));
                        Door {
                            x: list_seat?.inner.x + x,
                            end: None,
                            ..door
                        }
                    }
                },
                // Beside the line the cursor is on, where the pane has such.
                Focus::Pane => {
                    let stop = frame.screen.pane_stops().get(frame.pane_stop).copied();
                    let line = stop.map_or(0, |line| line.saturating_sub(frame.pane_top));
                    let door = row_door(pane_seat?, Column::Pane, line);
                    match door.end {
                        Some(_) => door,
                        None => Door {
                            x: pane_seat?.inner.x + STOP_TEXT,
                            ..door
                        },
                    }
                }
                Focus::Tabs => Door {
                    x: MARGIN,
                    under: geo.header_h,
                    over: 0,
                    lap: None,
                    end: None,
                },
            })
        };
        let door = matches!(frame.popup, Some(Popup::Menu(_)))
            .then(door)
            .flatten();
        let floor = screen_rows.saturating_sub(under.height);
        let popup_at = frame
            .popup
            .as_mut()
            .and_then(|popup| popup.place(door, cols, floor));
        // A window too small to show it cannot be asking.
        if frame.popup.is_some() && popup_at.is_none() {
            frame.popup = None;
            told = Some(frame.screen.chosen(None));
        }
        // One of the two at most: nothing is offered under a popup.
        let popup_at = popup_at.or_else(|| {
            let i = typed_in? as usize;
            let (docked, berth) = (frame.docks[i].as_mut()?, berths[i].as_ref()?);
            let pictured = docks[i].as_ref()?.raised && crate::image::placeholders_supported();
            let door = docked.door(berth, floor, pictured)?;
            let at = docked.menu()?.place(door, cols, floor);
            if at.is_none() {
                // `enter` would pick from a menu nobody can see.
                docked.withdraw();
            }
            at
        });
        if popup_drawn != popup_at {
            popup_drawn = popup_at;
            pane_dirty = true;
        }
        // What is drawn over the pane, where a picture in it would be over that.
        let pane_covered = boxed
            || pane_seat.zip(popup_at).is_some_and(|(s, popup)| {
                let Rect { x, y, w, h } = s.inner;
                (y..y + h).any(|row| popup.covers(x, row, w))
            });

        if pane_dirty {
            let ph = pane_seat.map_or(0, |s| {
                above(berths[Column::Pane as usize].as_ref(), s.inner.y, s.inner.h)
            });
            // Built BEFORE the frame is cleared only when there is one -- a
            // `Full` or `Sidebar` screen is never asked for a pane at all, so
            // it does not have to implement one it would never draw.
            //
            // Nor while the list has the window to itself.
            let pane = pane_seat.map(|s| {
                cur.map_or_else(Pane::default, |row| frame.screen.pane(row, s.inner.w, ph))
            });
            // A canvas takes what the pane's own lines leave. None under the
            // text box: its pictures would go over the box, and a canvas that
            // was never there is drawn whole once the box has closed.
            let region = pane_seat
                .zip(pane.as_ref().filter(|_| !pane_covered))
                .and_then(|(s, pane)| {
                    frame.screen.canvas()?;
                    let top = u16::try_from(pane.lines.len()).ok()?;
                    (top < ph).then(|| Region {
                        x: s.inner.x,
                        y: s.inner.y + top,
                        width: s.inner.w,
                        height: ph - top,
                    })
                });
            // The same canvas in the same place stays on the screen, and the
            // frame is drawn around it. Clearing it would mean sending every
            // picture on it again each time the cursor moved in the list.
            let keep = region.filter(|_| region == canvas_at);
            painted.clear();
            draw_frame(
                &mut buf,
                frame.screen.as_mut(),
                keep,
                &Surround {
                    tabs: tabs.as_ref(),
                    focus: frame.focus,
                    cols,
                    corner,
                    rows: screen_rows,
                    dividers: &dividers,
                    geo: &geo,
                    heads: &placed,
                    stop: frame.stop,
                    seats: &seats,
                    boxes,
                },
            )?;
            pane_lines = pane.as_ref().map(|p| p.lines.len()).unwrap_or(0);
            // A pane read to its end while the keys are in the box under it
            // stays at its end, as a list does: see `followed`.
            let ended =
                matches!(frame.focus, Focus::Dock(Column::Pane, _)) && frame.pane_top >= pane_room;
            // How far the pane can scroll: what it holds, less what fits.
            pane_room = pane_lines.saturating_sub(ph as usize);
            // The stops of this pane, which the next key is about. The ones the
            // footer was written from were the last pane's: in a window with one
            // column that is another row's, or none, as this one had never been
            // built. Then the footer is written again, at once.
            pane_stops = match pane_seat.is_some() && region.is_none() {
                true => frame.screen.pane_stops(),
                false => Vec::new(),
            };
            frame.pane_stop = frame.pane_stop.min(pane_stops.len().saturating_sub(1));
            let reworded = stop_said(frame, &pane_stops) != on_stop;
            // Here and not at the key, for the same reason: only now is it known
            // which line the stop is on, and how many are in sight.
            if std::mem::take(&mut stop_moved) && frame.focus == Focus::Pane {
                if let Some(&line) = pane_stops.get(frame.pane_stop) {
                    // As much of a stop of several lines as fits, and its first
                    // line before its last.
                    let long = frame.screen.pane_bar(frame.pane_stop).unwrap_or(1);
                    let end = line + long.saturating_sub(1);
                    let top = scrolled(frame.pane_top, end, ph.into());
                    frame.pane_top = scrolled(top, line, ph.into());
                }
            }
            if ended || frame.pane_top > pane_room {
                frame.pane_top = pane_room;
            }
            if let (Some(s), Some(mut pane)) = (pane_seat, pane) {
                if pane_covered {
                    pane.image = None;
                }
                // Asked again: this pane is a new one.
                let on = (frame.focus == Focus::Pane
                    && canvas_at.is_none()
                    && !frame.screen.cursor_drawn())
                .then(|| frame.screen.pane_stops().get(frame.pane_stop).copied())
                .flatten();
                // A stop of several lines has a bar, which stays, in grey,
                // while the keys are in the box under it, as a list's does.
                let barred = (matches!(frame.focus, Focus::Pane | Focus::Dock(Column::Pane, _))
                    && canvas_at.is_none())
                .then(|| {
                    let long = frame.screen.pane_bar(frame.pane_stop)?;
                    let at = *frame.screen.pane_stops().get(frame.pane_stop)?;
                    Some(at..at + long)
                })
                .flatten();
                if let Some(line) = on
                    .filter(|_| barred.is_none())
                    .and_then(|at| pane.lines.get_mut(at))
                {
                    *line = bracketed(line, s.inner.w);
                }
                let shown = region.map_or(ph, |r| r.y - s.inner.y);
                draw_pane(
                    &mut buf,
                    &pane,
                    Rect {
                        h: shown,
                        ..s.inner
                    },
                    frame.pane_top,
                    &surface,
                )?;
                let colour = match frame.focus {
                    Focus::Pane => BAR_KEYS,
                    _ => BAR,
                };
                for line in barred.into_iter().flatten() {
                    let Some(down) = line
                        .checked_sub(frame.pane_top)
                        .filter(|down| *down < usize::from(shown))
                    else {
                        continue;
                    };
                    queue!(
                        buf,
                        cursor::MoveTo(s.inner.x, s.inner.y + down as u16),
                        style::Print(crate::edge::on(&surface, fg(colour, '\u{2503}')))
                    )?;
                }
            }
            canvas_at = region;
            if region.is_some() && keep.is_none() {
                if let Some(canvas) = frame.screen.canvas() {
                    paints = canvas.paint(true);
                }
            }
            pane_dirty = reworded;
            busy |= pane_dirty;
        }
        // The box is drawn over the rows, and what it covered has to be there
        // when it shrinks.
        if boxed {
            painted.clear();
        }
        if let Some(Rect { x, y, w, .. }) = side_seat.map(|s| s.inner) {
            // Left: the sidebar. Right: the list. Both are real lists with
            // their own cursor, and only the focused one wears the brackets --
            // two sets on screen would be two answers to "where am I".
            draw_rows(
                &mut buf,
                &side,
                &svis,
                &View {
                    x0: x,
                    left: x + w,
                    top: frame.side_top,
                    sel: frame.side_sel,
                    reticle: (frame.focus == Focus::Sidebar).then_some(&frame.side_reticle),
                    lifts: &[],
                    marks: frame.side_reticle.row(),
                    wide: false,
                    pictures: !boxed,
                    popup: popup_at,
                    stepping: false,
                    surface: &surface,
                },
                y,
                side_h,
                &mut painted,
            )?;
        }
        // The list itself: the left column, middle column, right of a sidebar,
        // or the whole width. Or not at all, when another region has that.
        let listed = list_seat.map(|s| s.inner);
        // A list on its way to another order is drawn as it stands right now,
        // and everything else about it is already the new one.
        let order = match &frame.glide {
            Some(g) if g.is_of(&places(&rows, &vis)) => g.order(),
            _ => Vec::new(),
        };
        let moving: Vec<usize> = order.iter().map(|&(i, _)| vis[i]).collect();
        let lifts: Vec<Option<Lift>> = order.iter().map(|&(_, l)| l).collect();
        // A cursor that goes with its row is where the row has got to. One that
        // stays put has the rows pass under it.
        let sel = order
            .iter()
            .position(|&(i, _)| frame.carried && i == frame.sel)
            .unwrap_or(frame.sel);
        if let (Some(at), Some(tiles)) = (listed, &tiles) {
            let mark = Mark {
                sel: frame.sel,
                brackets: (frame.focus == Focus::List)
                    .then(|| (frame.reticle.row(), frame.reticle.spread())),
            };
            for line in 0..list_h {
                let pieces = tiles.line(&rows, &vis, frame.top + line, mark, levels);
                let mut whole: Vec<u8> = Vec::new();
                let y = at.y + line as u16;
                let blank = " ".repeat(tiles.width().into());
                queue!(whole, cursor::MoveTo(at.x, y), style::Print(blank))?;
                for (x, text) in pieces {
                    buf.extend(crate::image::before_line(&text));
                    queue!(whole, cursor::MoveTo(at.x + x, y), style::Print(text))?;
                }
                send(&mut buf, &mut painted, (at.x, y), whole)?;
            }
        } else if let Some(Rect { x, y, w, .. }) = listed {
            draw_rows(
                &mut buf,
                &rows,
                if moving.is_empty() { &vis } else { &moving },
                &View {
                    x0: x,
                    left: x + w,
                    top: frame.top,
                    sel,
                    // Only the focused region wears the brackets.
                    reticle: (frame.focus == Focus::List).then_some(&frame.reticle),
                    lifts: &lifts,
                    marks: match frame.reticle.row() {
                        // No row's: the screen has the cursor on a mark of its
                        // own.
                        _ if frame.screen.cursor_drawn() => usize::MAX,
                        at if at == frame.sel => sel,
                        at => at,
                    },
                    wide: frame.screen.wide_cursor(),
                    pictures: !boxed,
                    popup: popup_at,
                    stepping,
                    surface: &surface,
                },
                y,
                list_h,
                &mut painted,
            )?;
        }
        // Through `painted`, as a row is, so that an age counting up is a few
        // cells and not a frame.
        if corner > 0 {
            let at = (cols - corner, 0);
            let mut line = Vec::new();
            queue!(
                line,
                cursor::MoveTo(at.0, at.1),
                style::Print(crate::footer::quiet(&format!(" {status}")))
            )?;
            send(&mut buf, &mut painted, at, line)?;
        }
        if let Some(column @ (Column::List | Column::Pane)) = frame.focus.column() {
            frame.wrote = column;
        }
        // The rows of a quiet box are kept and not given to its column: a list
        // at its end would jump by a box's height at every `h` and `l`.
        let one_of_two = berths.iter().flatten().count() > 1;
        for (i, berth) in berths.iter().enumerate() {
            let (Some(berth), Some(dock), Some(docked)) =
                (berth, &docks[i], frame.docks[i].as_mut())
            else {
                continue;
            };
            let at = match frame.focus {
                Focus::Dock(column, at) if column == COLUMNS[i] => Some(at),
                _ => None,
            };
            let quiet = dock.quiet.as_ref();
            // Through `painted` like the rows above it, so a key typed in the
            // box sends the line it changed and no other.
            let lines = match quiet.filter(|_| one_of_two && frame.wrote != COLUMNS[i]) {
                Some(line) => crate::dock::quiet(line, berth)?,
                None => docked.rows(dock, berth, &tools[i], &look_of(at, dock.raised))?,
            };
            for (n, line) in lines.into_iter().enumerate() {
                // A corner that is a picture, sent before the row that has it
                // and whether or not the row is.
                buf.extend(crate::image::before_line(&String::from_utf8_lossy(&line)));
                let line = laid_on(line, &surface);
                send(&mut buf, &mut painted, (berth.x, berth.y + n as u16), line)?;
            }
        }
        let typing = match &frame.popup {
            Some(popup) => popup.typing(),
            None => {
                frame.edit.is_some() || boxed || matches!(frame.focus, Focus::Dock(_, At::Typing))
            }
        };
        match &shown {
            Shown::Text(foot, own_keys) => draw_footer(
                &mut buf,
                foot,
                under.cols,
                screen_rows.saturating_sub(under.height - under.lines),
                under.lines,
                own_keys,
            )?,
            Shown::Items(lines) => crate::footer::draw(
                &mut buf,
                lines,
                screen_rows.saturating_sub(under.height),
                under.cols,
                under.own_rows(),
                frame.screen.footer_strip(),
            )?,
        }
        bar.draw(&mut buf, cols, screen_rows, under.down)?;
        if let Some(at) = canvas_at.filter(|_| !paints.is_empty()) {
            crate::canvas::draw(&mut buf, &paints, at)?;
        }
        if let (Some(popup), Some(at)) = (&frame.popup, popup_at) {
            let look = look_of(None, true);
            match popup {
                Popup::Menu(menu) => menu.draw(&mut buf, at, &look)?,
                Popup::Grid(grid) => {
                    grid.draw(&mut buf, at, &look, &|item| frame.screen.tile(item))?;
                }
            }
        }
        let offered = typed_in.and_then(|column| frame.docks[column as usize].as_ref()?.menu());
        if let (Some(menu), Some(at)) = (offered, popup_at) {
            menu.draw(&mut buf, at, &look_of(None, true))?;
        }
        if let Some(tb) = frame.textbox.as_mut() {
            tb.draw(&mut buf, cols, screen_rows)?;
        }
        if let Some(pm) = frame.pty_modal.as_ref() {
            pm.draw(&mut buf, cols, screen_rows)?;
        }
        // The terminal is asked to show none of a frame until it has all of it.
        // One write is not enough: over ssh it arrives in pieces, and a screen
        // that was cleared in one and drawn in the next blinks.
        buf.splice(0..0, *b"\x1b[?2026h");
        buf.extend_from_slice(b"\x1b[?2026l");
        out.write_all(&buf)?;
        out.flush()?;
        buf.clear();

        let mut wake: Option<Duration> = None;
        match frame.screen.tick() {
            Tick::Idle => {}
            Tick::Busy => busy = true,
            Tick::Wake(d) => wake = Some(d),
            Tick::Changed => {
                busy = true;
                pane_dirty = true;
                let before = places(&rows, &vis);
                rows = frame.screen.rows();
                frame.relisted(&rows, &before, frame.sel);
                // Reading them took time that nothing moved in.
                last = Instant::now();
                continue;
            }
            Tick::Retarget => {
                busy = true;
                pane_dirty = true;
                canvas_at = None;
                let before = places(&rows, &vis);
                let (tab, sel) = (frame.tab, frame.sel);
                let (top, pane_top) = (frame.top, frame.pane_top);
                rows = frame.screen.rows();
                frame.retarget(&mut rows);
                // The same list in another order is not a list just opened.
                if frame.tab == tab && before.get(sel).copied().flatten().is_some() {
                    (frame.top, frame.pane_top) = (top, pane_top);
                    frame.relisted(&rows, &before, sel);
                    // Going along with its row, it was not sent anywhere.
                    frame.sent = !frame.carried;
                }
                last = Instant::now();
                continue;
            }
        }
        // While a field has the keyboard, bare letters are text. Set from the
        // frame on every iteration rather than tracked alongside it, so a
        // push, a pop, a detach or a tab switch cannot leave the keymap in the
        // wrong mode -- which is the one failure here that would be silent and
        // total: every single-key action firing while you tried to type.
        keys.typing(typing);

        let animating =
            frame.reticle.moving() || frame.side_reticle.moving() || frame.glide.is_some();
        let running = frame.pty_modal.as_ref().filter(|pm| !pm.failed());
        let modal_wake = running.is_some().then_some(Duration::from_millis(50));
        let wake = match (wake, modal_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let timeout = poll_timeout(animating || busy, wake);
        busy = false;

        if !typing {
            pasted.clear();
        }
        let also_fd = running
            .map(|pm| {
                let room = if pm.has_unsent() { libc::POLLOUT } else { 0 };
                (pm.fd(), libc::POLLIN | room)
            })
            .or_else(|| {
                let fd = canvas_at.and(frame.screen.canvas()).and_then(|c| c.fd());
                fd.map(|fd| (fd, libc::POLLIN))
            });
        // Nothing is waited for while some of a paste is left to type, or an
        // answer about a dock is still to be acted on.
        let ev = if !pasted.is_empty() || told.is_some() {
            None
        } else if wait(timeout, also_fd)? {
            Some(event::read()?)
        } else {
            None
        };
        // A resize moves every region, and only a full redraw puts the
        // divider, the pane and the footer where the new size says they go.
        if let Some(Event::Resize(nc, nr)) = ev {
            pane_dirty = true;
            canvas_at = None;
            if let Some(pm) = frame.pty_modal.as_mut() {
                pm.resize(nc, nr);
            }
        }
        // Embedded PTY modal receives all raw keystrokes and pastes directly.
        if let Some(pm) = frame.pty_modal.as_mut() {
            match ev {
                Some(Event::Key(k)) if k.kind == KeyEventKind::Press => pm.send_key(k),
                Some(Event::Paste(text)) => pm.send_paste(&text),
                _ => {}
            }
            last = Instant::now();
            continue;
        }
        let action = match ev {
            Some(Event::Key(k)) if k.kind == KeyEventKind::Press => keys.resolve(k),
            // A paste arrives WHOLE, which is the only thing that tells it
            // from typing. Outside a field it is dropped: every letter of it
            // would otherwise be a single-key action, and a stray middle
            // click is a screenful of those. Into a field it is typed, a
            // character per turn of the loop, so it narrows a list exactly as
            // the same letters from the keyboard would.
            //
            // The first line only, and a bounded amount of it: a field holds
            // one identifier, and a newline would have meant "accept". Split
            // on `\r` as well, which is what a terminal sends for a pasted
            // line break.
            Some(Event::Paste(text)) if frame.textbox.is_some() => {
                if let Some(tb) = frame.textbox.as_mut() {
                    tb.insert_str(&text);
                }
                None
            }
            Some(Event::Paste(text))
                if frame.edit.is_some() || frame.popup.as_ref().is_some_and(Popup::typing) =>
            {
                let line = text.split(['\r', '\n']).next().unwrap_or_default();
                pasted.extend(line.chars().filter(|c| !c.is_control()).take(PASTE_MAX));
                pasted.pop_front().map(Action::Type)
            }
            // Into a dock that is being typed in, whole: its line breaks are
            // lines there.
            Some(Event::Paste(text))
                if frame.popup.is_none() && matches!(frame.focus, Focus::Dock(_, At::Typing)) =>
            {
                if let Focus::Dock(column, _) = frame.focus {
                    if let Some(docked) = frame.docks[column as usize].as_mut() {
                        told = Some(frame.screen.on_dock(column, docked.paste(&text)));
                    }
                }
                None
            }
            _ => pasted.pop_front().map(Action::Type),
        };

        let mut outcome = Outcome::Nothing;
        if let Some(flow) = told.take() {
            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
        }
        if let Some(action) = action {
            bar.pressed();
            let before = frame.sel;
            // A region gaining or losing the keys, or the pane scrolling, is a
            // redraw of the chrome. Read off the state afterwards rather than
            // set at each of the places either can change, one of which had
            // been missed.
            let was = (frame.focus, frame.pane_top, frame.stop);
            let was_stop = frame.pane_stop;

            if let Some(popup) = frame.popup.as_mut() {
                match popup.pressed(action) {
                    Pressed::Stayed if action == Action::Quit => return Ok(()),
                    Pressed::Stayed => {}
                    Pressed::Done(item) => {
                        frame.popup = None;
                        let flow = frame.screen.chosen(item);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    }
                }
            // Centered bordered textbox modal owns all keystrokes until saved or cancelled.
            } else if let Some(tb) = frame.textbox.as_mut() {
                let mut done: Option<Option<String>> = None;
                let inner_w = TextBox::inner_width(cols);
                match action {
                    Action::Type(c) => tb.insert_char(c),
                    Action::Backspace => tb.backspace(),
                    Action::Delete => tb.delete(),
                    Action::DeleteWord => tb.delete_word_back(),
                    Action::Clear => tb.clear(),
                    Action::Left => tb.move_left(),
                    Action::Right => tb.move_right(),
                    Action::WordLeft => tb.move_word_left(),
                    Action::WordRight => tb.move_word_right(),
                    Action::Home => tb.move_home(),
                    Action::End => tb.move_end(),
                    Action::Up => tb.move_up(inner_w),
                    Action::Down => tb.move_down(inner_w),
                    Action::Accept => {
                        if tb.multiline {
                            tb.insert_char('\n');
                        } else {
                            done = Some(Some(tb.text.clone()));
                        }
                    }
                    Action::Save => done = Some(Some(tb.text.clone())),
                    Action::Cancel => done = Some(None),
                    Action::Quit => return Ok(()),
                    _ => {}
                }
                if let Some(answer) = done {
                    frame.textbox = None;
                    let flow = frame.screen.answered(answer);
                    outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    rows = frame.screen.rows();
                    vis = crate::filter::visible(&rows, &frame.filter);
                    let at = frame.sel.min(vis.len().saturating_sub(1));
                    frame.sel = first_selectable(&rows, &vis, at, -1);
                    // The box is gone, and the pane was under it. While it is
                    // open it covers the same cells every frame, so a key typed
                    // in it redraws the box and not the whole screen.
                    pane_dirty = true;
                }
            } else if matches!(&frame.edit, Some(e) if matches!(e.what, Asking::Sidebar { .. })) {
                match action {
                    Action::Quit => return Ok(()),
                    Action::Down | Action::Up => {
                        let dir = if action == Action::Down { 1 } else { -1 };
                        frame.side_sel = seek(&side, &svis, frame.side_sel, dir);
                        frame.side_row_id = id_at(&side, &svis, frame.side_sel);
                    }
                    _ => frame.type_in_sidebar(action, &side),
                }
            } else if let Some(edit) = frame.edit.as_mut() {
                let mut done: Option<Option<String>> = None;
                let filtering = matches!(edit.what, Asking::Filter { .. });
                match action {
                    Action::Complete if filtering => edit.complete(&rows),
                    Action::Accept => done = Some(Some(edit.text.clone())),
                    Action::Cancel => done = Some(None),
                    Action::Quit => return Ok(()),
                    _ => edit.typed(action),
                }
                // A filter applies on every keystroke, so the list moves
                // under you as you type -- which is what made fzf feel
                // like filtering rather than like a query box. A screen's
                // question does not exist until it is accepted.
                let narrowed = filtering && edit.text != frame.filter;
                if narrowed {
                    frame.filter.clone_from(&edit.text);
                    if frame.filter.is_empty() {
                        frame.widen(&mut rows);
                    } else {
                        frame.unfold(&mut rows);
                    }
                    vis = crate::filter::visible(&rows, &frame.filter);
                    // Land on the match, not on the heading above it.
                    frame.sel = crate::filter::first_found(&rows, &vis, &frame.filter);
                } else {
                    // Arrows move through the filtered list without leaving
                    // the field: type a bit, arrow down, enter.
                    match action {
                        Action::Down | Action::Up => {
                            let dir = if action == Action::Down { 1 } else { -1 };
                            let at = (frame.sel, frame.top);
                            let way = if dir > 0 { Way::Down } else { Way::Up };
                            (frame.sel, frame.top) = match &tiles {
                                Some(tiles) => (tiles.step(at.0, way).unwrap_or(at.0), at.1),
                                None => stride(&rows, &vis, at, list_h, dir, stepping),
                            };
                        }
                        _ => {}
                    }
                }
                if let Some(answer) = done {
                    // Abandoned: the list comes back whole and the cursor
                    // returns to the row it was on. With nothing hidden a row's
                    // index IS its position.
                    if filtering && answer.is_none() {
                        frame.filter.clear();
                        frame.sel = frame.widen(&mut rows);
                    }
                    if let Some(Asking::Screen(_)) = frame.edit.take().map(|e| e.what) {
                        let flow = frame.screen.answered(answer);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        // Whatever it answered, the screen was just told
                        // something that may have changed its rows.
                        rows = frame.screen.rows();
                    }
                    vis = crate::filter::visible(&rows, &frame.filter);
                }
                let at = frame.sel.min(vis.len().saturating_sub(1));
                frame.sel = first_selectable(&rows, &vis, at, -1);
                pane_dirty = true;
            } else if let Focus::Dock(column, At::Typing) = frame.focus {
                // A dock that is being typed in has every key, as the box over
                // the screen does. The screen is told what the text became.
                let i = column as usize;
                let wrap = berths[i].map_or(0, |berth| berth.wrap());
                let typed = frame.docks[i].as_mut().map(|d| d.typed(action, wrap));
                match typed {
                    Some(Typed::Nothing) => {}
                    Some(Typed::Quit) => return Ok(()),
                    Some(Typed::Stop) | None => frame.focus = Focus::Dock(column, At::Text),
                    Some(Typed::Tell(event)) => {
                        let flow = frame.screen.on_dock(column, event);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    }
                }
            } else {
                // `<` and `>` are about a column, and a header goes with its
                // own: from above it they do what they do from inside it. So
                // does a dock, from under it.
                if let (
                    Action::Narrower | Action::Wider,
                    Focus::Header(column) | Focus::Dock(column, _),
                ) = (action, frame.focus)
                {
                    frame.focus = Focus::under(column);
                }
                let topped = std::mem::take(&mut frame.topped);
                match action {
                    // `ctrl-c` exits the entire app cleanly from any depth.
                    Action::Quit => return Ok(()),
                    // A pane with the window to itself looks like a screen on
                    // top of the list, so the keys that leave a screen go back
                    // to the list and not past it.
                    //
                    // From the box under such a pane `-` is the same. `esc`
                    // there has the box to leave first.
                    Action::Back | Action::Cancel
                        if (frame.focus == Focus::Pane
                            || (action == Action::Back
                                && matches!(frame.focus, Focus::Dock(Column::Pane, _))))
                            && !three_pane
                            && !columns.left()
                            && (action == Action::Back || frame.filter.is_empty()) =>
                    {
                        frame.focus = Focus::List;
                    }
                    // ── < and >: the left column(s), put away and back. A screen
                    // with one region has nothing to divide ──
                    Action::Narrower | Action::Wider if !sided && !paned => {}
                    Action::Wider => {
                        if three_pane {
                            frame.room().widen();
                        } else {
                            frame.room().show_all();
                            // With room for one, the column there is, is the one
                            // with the keys.
                            if crowded {
                                frame.focus = if sided { Focus::Sidebar } else { Focus::List };
                            }
                        }
                    }
                    // Put away, its keys go to the region that is left. With no
                    // row there is no pane to go to, so it stays.
                    Action::Narrower => {
                        if three_pane {
                            frame.room().narrow(2);
                            if frame.room().collapse == 1 && frame.focus == Focus::Sidebar {
                                frame.focus = Focus::List;
                            } else if frame.room().collapse >= 2 {
                                frame.focus = Focus::Pane;
                            }
                        } else if sided || cur.is_some() {
                            frame.room().hide();
                            frame.focus = if sided { Focus::List } else { Focus::Pane };
                        }
                    }
                    // From every region, because the box is there in every one.
                    // Goes out with the next frame.
                    Action::Key('y') if bar.key().is_some() => {
                        buf.extend(bar.copy().unwrap_or_default().bytes());
                    }
                    // `-` goes up one screen (like oil.nvim). The root has none
                    // to go up to, so there it is a key like any other.
                    Action::Back if depth > 1 => outcome = Outcome::Pop,
                    // ── In a dock the keys that move are the caret's, or go
                    // along its toolbar, and the edges of the text are its
                    // doors: up to the column, across to the one beside it,
                    // down to the toolbar ──
                    _ if matches!(frame.focus, Focus::Dock(_, at) if crate::dock::walks(at, action)) =>
                    {
                        let Focus::Dock(column, at) = frame.focus else {
                            unreachable!("the arm is guarded on it");
                        };
                        let i = column as usize;
                        let wrap = berths[i].map_or(0, |berth| berth.wrap());
                        let reach = crate::dock::stops(&tools[i]);
                        let walked = match frame.docks[i].as_mut() {
                            Some(docked) => docked.walked(at, action, wrap, &reach),
                            None => Walked::Up,
                        };
                        match walked {
                            Walked::Stayed => {}
                            Walked::Up => frame.focus = Focus::under(column),
                            Walked::Text => frame.focus = Focus::Dock(column, At::Text),
                            Walked::Typing => frame.focus = Focus::Dock(column, At::Typing),
                            Walked::Tools => frame.focus = Focus::Dock(column, At::Tools),
                            // A column that was put away comes back for
                            // these, as it does for `h` and `l` from the rows.
                            Walked::Left if column == Column::Pane => frame.focus = Focus::List,
                            Walked::Left if sided => frame.focus = Focus::Sidebar,
                            Walked::Right if column == Column::List && paned && cur.is_some() => {
                                frame.focus = Focus::Pane;
                            }
                            Walked::Left | Walked::Right => {}
                            Walked::Tell(event) => {
                                let flow = frame.screen.on_dock(column, event);
                                outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                            }
                        }
                    }
                    // `esc` on a header is `j`: it leaves the header, and nothing
                    // more, as it leaves a field.
                    Action::Cancel if matches!(frame.focus, Focus::Header(_)) => {
                        if let Focus::Header(column) = frame.focus {
                            frame.focus = Focus::under(column);
                        }
                    }
                    // `esc` clears an active filter first, lets a three-pane
                    // screen close its right drawer, and otherwise pops.
                    //
                    // The filter of the column with the keys goes first, and the
                    // sidebar's from anywhere before the screen does.
                    Action::Cancel => {
                        if in_side && !frame.side_filter.is_empty() {
                            frame.unfilter_sidebar(side_cur);
                        } else if !frame.filter.is_empty() {
                            frame.filter.clear();
                            // The cursor stays on the ROW it was on: with
                            // nothing hidden, that row's index is its position.
                            frame.sel = frame.refold(&mut rows, cur).unwrap_or(0);
                            frame.reticle = Reticle::new(frame.sel);
                            pane_dirty = true;
                        } else if three_pane {
                            let flow = frame.screen.on_pane(Action::Cancel, cur.unwrap_or(0));
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                            if matches!(outcome, Outcome::Nothing) {
                                if !frame.side_filter.is_empty() {
                                    frame.unfilter_sidebar(side_cur);
                                } else if depth > 1 {
                                    outcome = Outcome::Pop;
                                }
                            }
                        } else if !frame.side_filter.is_empty() {
                            frame.unfilter_sidebar(side_cur);
                        } else if depth > 1 {
                            outcome = Outcome::Pop;
                        } else {
                            // The root has nothing to pop, and may be showing
                            // a view of its own to step back out of.
                            let flow = on_row(frame, Action::Cancel, cur);
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                    }
                    // ── j: down, or out of the strip into the list ──
                    Action::Down => match frame.focus {
                        Focus::Tabs => {
                            // Land on the main list first; on a `Split::Sidebar`
                            // screen the filter sidebar is still one `h` away.
                            // Its header is on the way down when it has a stop.
                            frame.focus = match first_stop(&reach, Column::List) {
                                Some(stop) => {
                                    frame.stop = stop;
                                    Focus::Header(Column::List)
                                }
                                None => Focus::List,
                            };
                        }
                        Focus::Header(column) => frame.focus = Focus::under(column),
                        Focus::Sidebar => {
                            frame.side_sel = seek(&side, &svis, frame.side_sel, 1);
                            frame.side_row_id = id_at(&side, &svis, frame.side_sel);
                        }
                        // Every motion lands on a SELECTABLE row. Spacers exist
                        // to group things visually; a cursor that can rest in
                        // one turns them into potholes.
                        Focus::List => {
                            let at = (frame.sel, frame.top);
                            let next = match &tiles {
                                Some(tiles) => (tiles.step(at.0, Way::Down).unwrap_or(at.0), at.1),
                                None => stride(&rows, &vis, at, list_h, 1, stepping),
                            };
                            // Nothing further down, which is the door to the
                            // dock, as the first row is to the header. Onto
                            // its text and not into it: a `j` held down must
                            // not start typing `j`.
                            if next == at && berths[Column::List as usize].is_some() {
                                frame.focus = Focus::Dock(Column::List, At::Text);
                            } else {
                                (frame.sel, frame.top) = next;
                            }
                        }
                        Focus::Pane if canvas_at.is_some() => scroll_canvas(frame, action),
                        Focus::Pane if frame.pane_stop + 1 < pane_stops.len() => {
                            frame.pane_stop += 1;
                        }
                        // Scrolled to its end, the pane has the same door.
                        Focus::Pane
                            if frame.pane_top >= pane_room
                                && berths[Column::Pane as usize].is_some() =>
                        {
                            frame.focus = Focus::Dock(Column::Pane, At::Text);
                        }
                        Focus::Pane => frame.pane_top = (frame.pane_top + 1).min(pane_room),
                        // Its own arm has the key.
                        Focus::Dock(..) => {}
                    },
                    // ── k: up, and off the top row into the strip ──
                    Action::Up => match frame.focus {
                        Focus::Tabs => {}
                        Focus::Header(_) => {
                            if tabs.is_some() {
                                frame.focus = Focus::Tabs;
                            }
                        }
                        Focus::Sidebar => {
                            let next = seek(&side, &svis, frame.side_sel, -1);
                            if next != frame.side_sel {
                                frame.side_sel = next;
                                frame.side_row_id = id_at(&side, &svis, frame.side_sel);
                            } else if let Some(stop) = first_stop(&reach, Column::Sidebar) {
                                frame.stop = stop;
                                frame.focus = Focus::Header(Column::Sidebar);
                            } else if tabs.is_some() {
                                frame.focus = Focus::Tabs;
                            }
                        }
                        Focus::List => {
                            let at = (frame.sel, frame.top);
                            let next = match &tiles {
                                Some(tiles) => (tiles.step(at.0, Way::Up).unwrap_or(at.0), at.1),
                                None => stride(&rows, &vis, at, list_h, -1, stepping),
                            };
                            let stop = first_stop(&reach, Column::List);
                            let door = stop.is_some() || tabs.is_some();
                            // Already at the first selectable row, so `k` had
                            // nothing to do here -- that is the door: to this
                            // column's header, or past it to the strip. A `k`
                            // that only scrolled a tall block had something.
                            if next != at && !(topped && door) {
                                (frame.sel, frame.top) = next;
                            } else if let Some(stop) = stop {
                                frame.stop = stop;
                                frame.focus = Focus::Header(Column::List);
                            } else if tabs.is_some() {
                                frame.focus = Focus::Tabs;
                            }
                        }
                        Focus::Pane if canvas_at.is_some() => scroll_canvas(frame, action),
                        Focus::Pane if frame.pane_stop > 0 => frame.pane_stop -= 1,
                        Focus::Pane => match first_stop(&reach, Column::Pane) {
                            // Scrolled to its top, the pane has the same door.
                            Some(stop) if frame.pane_top == 0 => {
                                frame.stop = stop;
                                frame.focus = Focus::Header(Column::Pane);
                            }
                            _ => frame.pane_top = frame.pane_top.saturating_sub(1),
                        },
                        // Its own arm has the key.
                        Focus::Dock(..) => {}
                    },
                    // ── gg, G, ctrl-d, ctrl-u: the same four jumps in whichever
                    // region has the keys ──
                    Action::Top | Action::Bottom | Action::PageDown | Action::PageUp => {
                        let half = list_h / 2;
                        // A header is the top of its column already, so `G` is
                        // the one of these that goes anywhere from it: down
                        // into the column, and to its end.
                        if let (Action::Bottom, Focus::Header(column)) = (action, frame.focus) {
                            frame.focus = Focus::under(column);
                        }
                        // A page from a dock turns what is above it, and the
                        // keys stay in the box: what is written is often an
                        // answer to something further up.
                        let paged = match frame.focus {
                            Focus::Dock(column, _) => Focus::under(column),
                            focus => focus,
                        };
                        match paged {
                            Focus::Header(_) | Focus::Dock(..) => {}
                            Focus::Sidebar => {
                                frame.side_sel = jump(&side, &svis, frame.side_sel, action, half);
                                frame.side_row_id = id_at(&side, &svis, frame.side_sel);
                            }
                            Focus::Pane if canvas_at.is_some() => scroll_canvas(frame, action),
                            Focus::Pane => {
                                frame.pane_top = match action {
                                    Action::Top => 0,
                                    Action::Bottom => pane_room,
                                    Action::PageDown => (frame.pane_top + half).min(pane_room),
                                    _ => frame.pane_top.saturating_sub(half),
                                };
                            }
                            Focus::List | Focus::Tabs => {
                                // From the strip, `gg` and `G` go INTO the
                                // list; a page only moves the cursor in it.
                                if matches!(action, Action::Top | Action::Bottom) {
                                    frame.focus = Focus::List;
                                }
                                let at = (frame.sel, frame.top);
                                (frame.sel, frame.top) = match (&tiles, action) {
                                    (Some(tiles), Action::PageDown) => {
                                        (tiles.page(at.0, half, Way::Down), at.1)
                                    }
                                    (Some(tiles), Action::PageUp) => {
                                        (tiles.page(at.0, half, Way::Up), at.1)
                                    }
                                    (Some(_), _) => (jump(&rows, &vis, at.0, action, half), at.1),
                                    (None, _) => leap(&rows, &vis, at, list_h, action, stepping),
                                };
                                frame.topped = action == Action::Top;
                            }
                        }
                    }
                    // `/` in a sidebar that lists what there is to open narrows
                    // that, and from its header too.
                    Action::Find if in_side => {
                        let what = Asking::Sidebar {
                            was: side_cur.unwrap_or(0),
                            id: frame.side_row_id,
                            kept: !frame.side_filter.is_empty(),
                        };
                        frame.edit = Some(Edit::new(what, frame.side_filter.clone()));
                        frame.focus = Focus::Sidebar;
                    }
                    // `/` narrows the list. Framework-owned, so it works on
                    // every screen including the ones written before it
                    // existed -- and from every region, which is why it sits
                    // above the arms that hand a key to the sidebar.
                    Action::Find => {
                        let what = Asking::Filter {
                            was: cur.unwrap_or(0),
                            unfolded: !frame.filter.is_empty(),
                        };
                        frame.edit = Some(Edit::new(what, frame.filter.clone()));
                        frame.focus = Focus::List;
                        pane_dirty = true;
                    }
                    // ── On a header, left and right are its stops, and then the
                    // next column's: one line of them across the window ──
                    Action::Close | Action::Open | Action::Leftmost | Action::Rightmost
                        if matches!(frame.focus, Focus::Header(_)) =>
                    {
                        let here = reach.iter().position(|&at| {
                            Focus::Header(at.0) == frame.focus && at.1 == frame.stop
                        });
                        let to = match (action, here) {
                            (Action::Leftmost, _) => reach.first(),
                            (Action::Rightmost, _) => reach.last(),
                            (Action::Open, Some(i)) => reach.get(i + 1),
                            (Action::Close, Some(i)) => i.checked_sub(1).and_then(|i| reach.get(i)),
                            _ => None,
                        };
                        if let Some(&(column, stop)) = to {
                            frame.focus = Focus::Header(column);
                            frame.stop = stop;
                        }
                    }
                    // ── 0 and $: the column at either end. One that was put
                    // away comes back, as it does for `h` ──
                    Action::Leftmost if frame.focus != Focus::Tabs => {
                        frame.focus = if sided { Focus::Sidebar } else { Focus::List };
                    }
                    Action::Rightmost if frame.focus != Focus::Tabs => {
                        frame.focus = if paned && cur.is_some() {
                            Focus::Pane
                        } else {
                            Focus::List
                        };
                    }
                    // The strip has `h` and `l`, and its ends are not far.
                    Action::Leftmost | Action::Rightmost => {}
                    // A key on a stop is the screen's, and it is told which.
                    // One it has no use for there goes to the column under the
                    // header, so a key that works everywhere still does.
                    other if matches!(frame.focus, Focus::Header(_)) => {
                        let Focus::Header(column) = frame.focus else {
                            unreachable!("the arm is guarded on it");
                        };
                        let flow = frame.screen.on_header(column, frame.stop, other);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) && other != Action::Activate {
                            let flow = match column {
                                Column::Sidebar => on_side(frame, other, side_cur),
                                Column::List => on_row(frame, other, cur),
                                Column::Pane => frame.screen.on_pane(other, cur.unwrap_or(0)),
                            };
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                    }
                    // A key the box has no use for is the screen's, told as the
                    // dock's. One it has no use for there goes to the column
                    // the dock is under, as from a header.
                    other if matches!(frame.focus, Focus::Dock(..)) => {
                        let Focus::Dock(column, _) = frame.focus else {
                            unreachable!("the arm is guarded on it");
                        };
                        let flow = frame.screen.on_dock(column, DockEvent::Key(other));
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            let flow = match column {
                                Column::Sidebar => Flow::Continue,
                                Column::List => on_row(frame, other, cur),
                                Column::Pane => frame.screen.on_pane(other, cur.unwrap_or(0)),
                            };
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                    }
                    // ── h and l among boxes: the card on that side. Only where
                    // there is none do they mean what they do in a list ──
                    Action::Close | Action::Open if beside(frame, &tiles, action).is_some() => {
                        frame.sel = beside(frame, &tiles, action).unwrap_or(frame.sel);
                    }
                    // ── h: collapse, or leftwards out of a region ──
                    // The pane's screen has first refusal: a document goes back
                    // a link before it is left.
                    Action::Close if frame.focus == Focus::Pane => {
                        let flow = frame.screen.on_pane(Action::Close, cur.unwrap_or(0));
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            frame.focus = Focus::List;
                        }
                    }
                    // In the sidebar, `h` is the screen's -- to collapse a
                    // dropdown. There is nothing further left to go to.
                    Action::Close if frame.focus == Focus::Sidebar => {
                        let flow = on_side(frame, Action::Close, side_cur);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    }
                    // On a sidebar screen the main list's left edge IS the
                    // sidebar, and the screen gets first refusal: `h`
                    // collapses a group if there is one, and crosses if not.
                    Action::Close if sided && frame.focus == Focus::List => {
                        let flow = on_row(frame, Action::Close, cur);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            frame.focus = Focus::Sidebar;
                        }
                    }
                    Action::Open if sided && frame.focus == Focus::Sidebar => {
                        let flow = on_side(frame, Action::Open, side_cur);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            frame.focus = Focus::List;
                        }
                    }
                    // Everything else a sidebar row might do -- enter to
                    // pick, a letter key -- is the screen's other handler.
                    other if frame.focus == Focus::Sidebar => {
                        let flow = on_side(frame, other, side_cur);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    }
                    // In the strip, left and right ARE the tabs.
                    Action::Close | Action::Open if frame.focus == Focus::Tabs => {
                        let to = if action == Action::Open {
                            Action::NextTab
                        } else {
                            Action::PrevTab
                        };
                        // Not about a row, so it is sent even when none shows.
                        let flow = frame.screen.on_action(to, cur.unwrap_or(0));
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                    }
                    // A key on a line of the pane that can be picked is about
                    // that line, and `enter` there never widens the pane.
                    other if frame.focus == Focus::Pane && !pane_stops.is_empty() => {
                        let (row, stop) = (cur.unwrap_or(0), frame.pane_stop);
                        let flow = frame.screen.on_pane_stop(row, stop, other);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            let flow = frame.screen.on_pane(other, row);
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                        if matches!(outcome, Outcome::Nothing) && other != Action::Activate {
                            let flow = on_row(frame, other, cur);
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                    }
                    // Enter in the pane gives `on_pane` first refusal; when it
                    // does nothing, Enter toggles full width for the pane.
                    Action::Activate if frame.focus == Focus::Pane => {
                        let flow = frame.screen.on_pane(Action::Activate, cur.unwrap_or(0));
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            if three_pane {
                                if frame.room().collapse < 2 {
                                    frame.room().collapse = 2;
                                } else {
                                    frame.room().collapse = 1;
                                }
                            } else if columns.left() {
                                frame.room().hide();
                            } else if frame.room().hidden() {
                                frame.room().show_all();
                            }
                        }
                    }
                    // Screen-specific keys pressed while the pane has focus
                    // reach `on_pane` first, falling back to `on_action` on
                    // `Flow::Continue` for backward compatibility.
                    other if frame.focus == Focus::Pane => {
                        let flow = frame.screen.on_pane(other, cur.unwrap_or(0));
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        if matches!(outcome, Outcome::Nothing) {
                            let flow = on_row(frame, other, cur);
                            outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        }
                    }
                    // Enter on the strip commits the tab and drops into it,
                    // which is what a smart TV does and what the hand expects.
                    Action::Activate if frame.focus == Focus::Tabs => frame.focus = Focus::List,
                    other => {
                        let flow = on_row(frame, other, cur);
                        outcome = apply(flow, frame, &mut rows, term, &mut out)?;
                        // The screen did nothing with it. For `l` that is the
                        // door to the pane.
                        //
                        // Whenever a pane EXISTS, not only when it overflows.
                        // Gating on scrollability was the first attempt and it
                        // reads as a dead key: on a run whose body happens to
                        // fit, `l` silently did nothing, which is exactly the
                        // "why won't it move" the directional model is supposed
                        // to remove. The divider lights up and the footer
                        // changes, so the move is visible even when there is
                        // nothing to scroll once you are there.
                        //
                        // Among boxes `l` is mostly the next one, so `space` is
                        // that door from any of them. After the screen, which
                        // may tick a row with it.
                        let door = other == Action::Open || (boxes && other == Action::Key(' '));
                        if matches!(outcome, Outcome::Nothing) && door && paned && cur.is_some() {
                            frame.focus = Focus::Pane;
                        }
                    }
                }
            }
            // Come into from beside, the pane starts at its first stop.
            if frame.focus == Focus::Pane && was.0 != Focus::Pane {
                frame.pane_stop = 0;
            }
            stop_moved |= (frame.focus, frame.pane_stop) != (was.0, was_stop);
            if frame.focus == Focus::Pane && frame.pane_stop != was_stop {
                frame.screen.pane_at(frame.pane_stop);
                rows = frame.screen.rows();
            }
            if (frame.focus, frame.pane_top, frame.stop) != was || frame.pane_stop != was_stop {
                pane_dirty = true;
            }

            // The rows or the filter may have changed under the cursor, so
            // where it IS gets read again before the screen is told.
            let vis = crate::filter::visible(&rows, &frame.filter);
            frame.sel = frame.sel.min(vis.len().saturating_sub(1));
            let at = under_cursor(&rows, &vis, frame.sel);
            if frame.sel != before || at != cur {
                // Separate from `pane` on purpose: a row you skim past
                // still gets prefetched, which is the whole point.
                if let Some(at) = at {
                    frame.screen.focus(at);
                }
                // A scroll offset belongs to the row it was scrolled on.
                frame.pane_top = 0;
                pane_dirty = true;
            }
        }

        // Only time spent ANIMATING moves the brackets. The wait for a key is
        // not animation time: counting it spent four frames of travel on the
        // first frame after every pause, so a single keypress never showed the
        // spread it was given.
        let now = Instant::now();
        if animating {
            let dt = now.duration_since(last);
            frame.reticle.step(dt);
            frame.side_reticle.step(dt);
            if frame.glide.as_mut().is_some_and(|g| !g.step(dt)) {
                frame.glide = None;
            }
        }
        last = now;

        match outcome {
            Outcome::Nothing => {}
            Outcome::Applied => pane_dirty = true,
            Outcome::Replaced => {
                pane_dirty = true;
                canvas_at = None;
            }
            Outcome::Quit => return Ok(()),
            Outcome::Push(next) => {
                let mut pushed = Frame::new(next);
                rows = pushed.screen.rows();
                pushed.open(&rows);
                stack.push(pushed);
                pane_dirty = true;
                canvas_at = None;
            }
            // The root is never popped: a screen asking to close it is asking
            // for nothing.
            Outcome::Pop if depth > 1 => {
                stack.pop();
                let back = stack.last_mut().expect("root is never popped");
                rows = back.screen.rows();
                if !back.opened {
                    back.open(&rows);
                }
                pane_dirty = true;
                canvas_at = None;
            }
            Outcome::Pop => {}
        }
    }
}

/// The row under the cursor, in the SCREEN's numbering.
///
/// `None` when rows exist and a filter hides all of them. A list with no rows
/// at all still answers 0, which is what a screen with nothing in it has
/// always been handed.
fn under_cursor(rows: &[Row], vis: &[usize], sel: usize) -> Option<usize> {
    vis.get(sel).copied().or(rows.is_empty().then_some(0))
}

/// Put the cursor back on a row it can stop on, after a modal's answer may have
/// changed the rows.
fn vis_clamp_after_modal(frame: &mut Frame, rows: &[Row]) {
    let vis = crate::filter::visible(rows, &frame.filter);
    let at = frame.sel.min(vis.len().saturating_sub(1));
    frame.sel = first_selectable(rows, &vis, at, -1);
}

/// `on_row`, for the sidebar.
fn on_side(frame: &mut Frame, action: Action, row: Option<usize>) -> Flow {
    row.map_or(Flow::Continue, |row| frame.screen.on_sidebar(action, row))
}

/// The `Row::moves_as` of the row at position `at` of `vis`.
fn id_at(rows: &[Row], vis: &[usize], at: usize) -> Option<u64> {
    vis.get(at).and_then(|&i| rows[i].id)
}

/// Send the screen a key about the row under the cursor -- or send nothing,
/// when no row is.
fn on_row(frame: &mut Frame, action: Action, cur: Option<usize>) -> Flow {
    cur.map_or(Flow::Continue, |row| frame.screen.on_action(action, row))
}

/// A motion in the pane, when what is in it scrolls itself.
/// The position of the card `h` or `l` goes to, with the keys in a list of boxes.
fn beside(frame: &Frame, tiles: &Option<Tiles>, action: Action) -> Option<usize> {
    let way = match action {
        Action::Close => Way::Left,
        Action::Open => Way::Right,
        _ => return None,
    };
    let tiles = tiles.as_ref().filter(|_| frame.focus == Focus::List)?;
    tiles.step(frame.sel, way)
}

fn scroll_canvas(frame: &mut Frame, action: Action) {
    if let Some(canvas) = frame.screen.canvas() {
        canvas.scroll(action);
    }
}

/// Wait for a key, or for one of `also`'s poll events on its descriptor. True for a key.
///
/// crossterm can wait on the terminal and nothing else, so with a canvas the
/// sleeping is done here, on both descriptors, and crossterm is asked before
/// and after without waiting: before, because it may be holding a key it has
/// already read, and after, because the bytes have to become one.
fn wait(timeout: Duration, also: Option<(RawFd, libc::c_short)>) -> io::Result<bool> {
    let Some((also, also_events)) = also else {
        return event::poll(timeout);
    };
    let stdin = io::stdin();
    // crossterm reads `/dev/tty` when stdin is something else, and there is no
    // asking it for that descriptor. Looking every frame is the fallback.
    if !stdin.is_terminal() {
        return event::poll(timeout.min(FRAME));
    }
    if event::poll(Duration::ZERO)? {
        return Ok(true);
    }
    let on = |fd, events| libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let mut fds = [on(stdin.as_raw_fd(), libc::POLLIN), on(also, also_events)];
    // A resize arrives as a signal, which interrupts this wait when the kernel
    // gives it to this thread -- and it may give it to another. So the longest
    // sleep is a second.
    let ms = timeout.min(Duration::from_secs(1)).as_millis() as i32;
    // SAFETY: an array of two initialised pollfds, its length, and a
    // non-negative timeout. Interrupted is as good as timed out.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    event::poll(Duration::ZERO)
}

/// Where `gg`, `G`, ctrl-d and ctrl-u put a cursor: the ends, or half a
/// screen away, and always on something selectable.
fn jump(rows: &[Row], vis: &[usize], sel: usize, action: Action, half: usize) -> usize {
    let last = vis.len().saturating_sub(1);
    match action {
        Action::Top => first_selectable(rows, vis, 0, 1),
        Action::Bottom => first_selectable(rows, vis, last, -1),
        Action::PageDown => first_selectable(rows, vis, (sel + half).min(last), -1),
        Action::PageUp => first_selectable(rows, vis, sel.saturating_sub(half), 1),
        _ => sel,
    }
}

/// The scroll offset that leaves nothing out while there are lines to spare.
///
/// `scrolled` follows the cursor and knows no other row, so by itself it leaves
/// two things off the window for good. A list that got shorter, or a window that
/// got taller, was drawn from the old offset with empty lines under it. And a
/// heading over the first row that can be picked, or a note under the last, is
/// nowhere a cursor can go to bring it back.
///
/// `held` is what the cursor is on, from its first position to its last: one
/// row, or all the rows of a block.
fn filled(
    rows: &[Row],
    vis: &[usize],
    top: usize,
    (first, last): (usize, usize),
    height: usize,
) -> usize {
    let end = vis.len().saturating_sub(height);
    if last < height && scan(rows, vis, first as isize - 1, -1).is_none() {
        0
    } else if first >= end && scan(rows, vis, last as isize + 1, 1).is_none() {
        end
    } else {
        top.min(end)
    }
}

/// `scrolled`, for what the cursor is on from `first` to `last`: one row, or
/// all the rows of a block, which are kept in view together.
///
/// A block taller than the window cannot be. The window stays on it then, and
/// goes past one of its ends only where there is no row beyond for a cursor to
/// go to, since what is there could not be brought into view otherwise.
fn kept(
    rows: &[Row],
    vis: &[usize],
    top: usize,
    (first, last): (usize, usize),
    height: usize,
) -> usize {
    if last - first < height.max(1) {
        return if first < top {
            first
        } else if height > 0 && last >= top + height {
            last + 1 - height
        } else {
            top
        };
    }
    let lowest = match scan(rows, vis, first as isize - 1, -1) {
        Some(_) => first,
        None => 0,
    };
    let highest = match scan(rows, vis, last as isize + 1, 1) {
        Some(_) => last + 1 - height,
        None => vis.len().saturating_sub(height),
    };
    top.clamp(lowest, highest)
}

/// The scroll offset that keeps `sel` among the `height` rows drawn.
fn scrolled(top: usize, sel: usize, height: usize) -> usize {
    if sel < top {
        sel
    } else if height > 0 && sel >= top + height {
        sel + 1 - height
    } else {
        top
    }
}

/// Rows kept above one the screen sent the cursor to: enough to see what it
/// comes after, and to say that the list goes on that way.
const ABOVE: usize = 2;

/// The scroll offset for a cursor the screen sent to `sel`, in a list of `len`.
///
/// Where `scrolled` would do for a key, a row jumped to from above came in on
/// the last line, and what it was jumped to for was under the window. One that
/// is in view already moves nothing.
fn landed(top: usize, sel: usize, height: usize, len: usize) -> usize {
    // The jump may have closed a group, and left the window past the end.
    let end = len.saturating_sub(height);
    let top = top.min(end);
    if (top..top + height).contains(&sel) {
        return top;
    }
    // In a window of a few rows, those above must not push it out.
    let above = ABOVE.min(height.saturating_sub(1) / 2);
    sel.saturating_sub(above).min(end)
}

/// Everything about the frame that is not the screen itself.
///
/// Bundled because it reached nine arguments once focus became a thing the
/// chrome had to show -- which is a signal rather than a lint. The strip, the
/// divider and the geometry are one description of "the frame around the
/// content", so they travel as one.
struct Surround<'a> {
    tabs: Option<&'a Tabs>,
    focus: Focus,
    cols: u16,
    /// The cells at the end of the first line that are `Screen::status`'s.
    corner: u16,
    rows: u16,
    /// Where vertical dividers go (0, 1, or 2 columns).
    dividers: &'a [u16],
    geo: &'a Layout,
    /// Each column's header as it is placed, drawn on `geo.head`.
    heads: &'a [Vec<Placed>; 3],
    /// The stop the brackets are on, when `focus` is a header.
    stop: usize,
    /// Where each column on the screen is. A framed one is drawn its card.
    seats: &'a [Option<Seat>; 3],
    /// Whether the list is boxes, and so has no card around it.
    boxes: bool,
}

/// The chrome: the title or the strip, its rule, and the divider or the cards.
///
/// `keep` is a region to leave as it is: everything around it is blanked
/// instead of the whole screen being cleared.
fn draw_frame(
    out: &mut impl Write,
    screen: &mut dyn Screen,
    keep: Option<Region>,
    c: &Surround,
) -> io::Result<()> {
    let Surround {
        tabs,
        focus,
        cols,
        corner,
        rows,
        dividers,
        geo,
        heads,
        stop,
        seats,
        boxes,
    } = *c;
    let fill = geo.card.and_then(|_| surfaces()).map(|[card, _]| card);
    let surface = fill.map_or(String::new(), background);
    let tabs_focused = focus == Focus::Tabs;
    let pane_focused = focus == Focus::Pane;
    if let Some(keep) = keep {
        let beside = " ".repeat(keep.x as usize);
        for r in 0..rows {
            queue!(out, cursor::MoveTo(0, r))?;
            if (keep.y..keep.y + keep.height).contains(&r) {
                queue!(out, style::Print(&beside))?;
            } else {
                queue!(out, terminal::Clear(terminal::ClearType::CurrentLine))?;
            }
        }
    } else {
        queue!(out, terminal::Clear(terminal::ClearType::All))?;
        // The clear took every kitty placement with it.
        crate::image::cleared();
    }
    queue!(out, cursor::MoveTo(0, 0))?;
    match tabs {
        // Said column by column instead, further down.
        None if geo.head.is_some() => {}
        None => {
            let title = title_line(&screen.title(), &screen.title_end(), cols - corner);
            let title = match corner {
                0 => title,
                _ => crate::width::truncate(&title, (cols - corner).into()),
            };
            out.write_all(&crate::image::before_line(&title))?;
            queue!(out, style::Print(format!("\x1b[1m{title}\x1b[0m")))?;
        }
        Some(t) => {
            queue!(out, style::Print(tab_strip(t, cols - corner, tabs_focused)))?;
            // The rule spans the FULL width, above both columns -- the strip
            // belongs to the screen, not to the list, so the divider starts
            // under it rather than beside it.
            queue!(
                out,
                cursor::MoveTo(0, 1),
                style::Print(fg(240, "\u{2500}".repeat(cols as usize)))
            )?;
        }
    }
    if geo.card.is_some() {
        let lit = focus.column();
        for (column, seat) in COLUMNS.iter().zip(seats) {
            let Some(Seat { outer, inner }) = *seat else {
                continue;
            };
            if boxes && *column == Column::List {
                continue;
            }
            let colour = if lit == Some(*column) { 211 } else { 240 };
            draw_card(out, outer, colour, fill, keep)?;
            if let Some(y) = geo.rule {
                queue!(
                    out,
                    cursor::MoveTo(inner.x, y),
                    style::Print(on(&surface, fg(240, "\u{2500}".repeat(inner.w.into()))))
                )?;
            }
        }
    }
    // Flat headers with a line under them: from edge to edge, as under a tab
    // strip. The dividers cross it below.
    let flat_rule = geo.rule.filter(|_| geo.card.is_none());
    if let Some(y) = flat_rule {
        queue!(
            out,
            cursor::MoveTo(0, y),
            style::Print(fg(240, "\u{2500}".repeat(cols as usize)))
        )?;
    }
    for (idx, &div) in dividers.iter().enumerate() {
        // The divider beside the PANE lights up when the PANE has the keys.
        let is_pane_div = idx + 1 == dividers.len();
        let colour = if pane_focused && is_pane_div {
            211
        } else {
            240
        };
        // Beside the headers too: each is the first line of its own column.
        for r in geo.head.unwrap_or(geo.header_h)..rows.saturating_sub(geo.footer_h) {
            let line = if flat_rule == Some(r) {
                '\u{253c}'
            } else {
                '\u{2502}'
            };
            queue!(out, cursor::MoveTo(div, r), style::Print(fg(colour, line)))?;
        }
    }
    if let Some(y) = geo.head {
        for (column, items) in COLUMNS.iter().zip(heads) {
            for item in items {
                out.write_all(&crate::image::before_line(&item.text))?;
                let held = item.stop == Some(stop) && focus == Focus::Header(*column);
                if held {
                    // The same brackets a row wears, the same two cells out.
                    queue!(
                        out,
                        cursor::MoveTo(item.x.saturating_sub(2), y),
                        style::Print(on(&surface, fg(211, '['))),
                        cursor::MoveTo(item.x + item.cells + 1, y),
                        style::Print(on(&surface, fg(211, ']')))
                    )?;
                }
                let text = match held {
                    true => lit(&item.text),
                    false => format!("{}\x1b[0m", item.text),
                };
                queue!(
                    out,
                    cursor::MoveTo(item.x, y),
                    style::Print(on(&surface, text))
                )?;
            }
        }
    }
    Ok(())
}

/// A stop of a header while the cursor is on it, and the blank between it and
/// its bracket.
///
/// The blank is in the same style as the text. A terminal lets an icon that is
/// wider than its cell run on over a blank only where the two are one run, and
/// WezTerm drew a star half as wide with the cursor on it (seen 2026-12-23).
fn lit(text: &str) -> String {
    format!("\x1b[1;38;5;255m{text} \x1b[0m")
}

/// The foreground of `lit` text, to go back to after a picture in it.
const LIT: &str = "\x1b[38;5;255m";

/// The card that fills `outer`: its border in `colour` and its inside on
/// `fill`, but for the rows of `keep`, which are left as they are. One too
/// narrow or too short to have an inside is not drawn.
fn draw_card(
    out: &mut impl Write,
    outer: Rect,
    colour: u8,
    fill: Option<[u8; 3]>,
    keep: Option<Region>,
) -> io::Result<()> {
    let (Some(across), Some(last)) = (outer.w.checked_sub(CARD), outer.h.checked_sub(2)) else {
        return Ok(());
    };
    let edge = CardEdge::new(across.into(), colour, fill);
    for piece in [&edge.top, &edge.row, &edge.bottom] {
        out.write_all(&crate::image::before_line(piece))?;
    }
    let mut put = |x: u16, y: u16, text: &str| {
        queue!(
            out,
            cursor::MoveTo(x, y),
            style::Print(text),
            style::Print("\x1b[0m")
        )
    };
    put(outer.x, outer.y, &edge.top)?;
    for y in outer.y + 1..outer.y + 1 + last {
        // A canvas in another column's card leaves this one's inside alone.
        let kept = keep.is_some_and(|k| {
            (k.y..k.y + k.height).contains(&y) && (outer.x..outer.x + outer.w).contains(&k.x)
        });
        if kept || fill.is_none() {
            put(outer.x, y, &edge.sides[0])?;
            put(outer.x + outer.w - 1, y, &edge.sides[1])?;
        } else {
            put(outer.x, y, &edge.row)?;
        }
    }
    put(outer.x, outer.y + 1 + last, &edge.bottom)
}

/// One item of a header, where it is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    /// Its first cell.
    x: u16,
    /// Cleaned, and cut if it had to be.
    text: String,
    cells: u16,
    /// Its number, if the cursor stops on it.
    stop: Option<usize>,
}

/// How many stops a header has, drawn or not.
fn stops_in(header: &Header) -> usize {
    let items = header.left.iter().chain(&header.right);
    items.filter(|item| item.stop).count()
}

/// The first stop of `column` the window has room for.
fn first_stop(reach: &[(Column, usize)], column: Column) -> Option<usize> {
    reach
        .iter()
        .find(|(c, _)| *c == column)
        .map(|&(_, stop)| stop)
}

/// The cells between two items of a header: one between words, and three where
/// the cursor can be on either, which is the bracket and the space on each
/// side of the one it is on.
fn between(a: &HeaderItem, b: &HeaderItem) -> usize {
    if a.stop || b.stop {
        3
    } else {
        1
    }
}

/// Where each item of `header` goes in a column from `x0` to `x1`, its text
/// starting `margin` cells in so that a stop has room for its brackets.
///
/// `right` first, against the edge, because it is the shorter and the one a
/// screen put there to be found in the same place. `left` has what remains.
/// A stop is whole or not there: half of one is not something to press.
fn place(header: &Header, x0: u16, x1: u16, margin: u16) -> Vec<Placed> {
    let from = usize::from(x0) + usize::from(margin);
    // As far from the edge as a row's badges, and one more for a bracket.
    let until = usize::from(x1).saturating_sub(2);
    let left = numbered(&header.left, 0);
    let right = numbered(
        &header.right,
        left.iter().filter(|(_, n)| n.is_some()).count(),
    );
    let put = |x: usize, text: String, cells: usize, stop: Option<usize>| Placed {
        x: x as u16,
        text,
        cells: cells as u16,
        stop,
    };

    let mut at_right: Vec<Placed> = Vec::new();
    let mut end = until;
    let mut after: Option<&HeaderItem> = None;
    for &(item, stop) in right.iter().rev() {
        let text = crate::width::clean(&item.text).into_owned();
        let cells = crate::width::width(&text);
        if cells == 0 {
            continue;
        }
        let end_here = end.saturating_sub(after.map_or(0, |next| between(item, next)));
        if end_here < from + cells {
            break;
        }
        at_right.push(put(end_here - cells, text, cells, stop));
        end = end_here - cells;
        after = Some(item);
    }
    at_right.reverse();

    let limit = match at_right.first() {
        Some(first) => usize::from(first.x).saturating_sub(3),
        None => until,
    };
    let mut out: Vec<Placed> = Vec::new();
    let mut x = from;
    let mut before: Option<&HeaderItem> = None;
    for &(item, stop) in &left {
        let text = crate::width::clean(&item.text).into_owned();
        let cells = crate::width::width(&text);
        if cells == 0 {
            continue;
        }
        let x_here = x + before.map_or(0, |last| between(last, item));
        if x_here + cells <= limit {
            out.push(put(x_here, text, cells, stop));
            x = x_here + cells;
            before = Some(item);
            continue;
        }
        let room = limit.saturating_sub(x_here);
        if !item.stop && room >= 2 {
            let cut = crate::width::truncate(&text, room);
            let cells = crate::width::width(&cut);
            out.push(put(x_here, cut, cells, None));
        }
        break;
    }
    out.extend(at_right);
    out
}

/// Each of `items` with its number if it is a stop, counting on from `first`.
fn numbered(items: &[HeaderItem], first: usize) -> Vec<(&HeaderItem, Option<usize>)> {
    let mut next = first;
    items
        .iter()
        .map(|item| {
            let number = item.stop.then_some(next);
            next += usize::from(item.stop);
            (item, number)
        })
        .collect()
}

/// The cells of the window's first line that go to `status`: its own, a blank
/// before it and one after. 0 without one, or where it would have more than half
/// of the line, which says where you are.
fn corner(status: &str, cols: u16) -> u16 {
    if status.is_empty() {
        return 0;
    }
    let taken = crate::width::width(status) + 2;
    match u16::try_from(taken) {
        Ok(taken) if taken <= cols / 2 => taken,
        _ => 0,
    }
}

/// The title with `end` at the right, as far from the edge as a row's badges are.
/// Without an `end`, or room for it, the title alone.
fn title_line(title: &str, end: &str, cols: u16) -> String {
    const EDGE: usize = 2;
    let title = crate::width::clean(title);
    let end = crate::width::clean(end);
    let taken = crate::width::width(&end) + EDGE;
    // Two more, so that a cut title does not touch it.
    let room = usize::from(cols).saturating_sub(taken + 2);
    if end.is_empty() || room == 0 {
        return title.into_owned();
    }
    let title = crate::width::pad(&crate::width::truncate(&title, room), room);
    format!("{title}  {end}")
}

/// Render one tab's label (bracketed when active) and return `(styled, cells)`.
fn format_tab(name: &str, active: bool, focused: bool) -> (String, usize) {
    let name = crate::width::clean(name);
    let cells = crate::width::width(&name) + if active { 4 } else { 0 };
    let styled = if active {
        // The reticle's own pink when the strip HAS focus, dim when it
        // does not -- so "where am I" is answered by the same pair of
        // brackets everywhere in this program, rather than by a second
        // idiom to learn.
        let b = if focused { "211" } else { "240" };
        format!("\x1b[38;5;{b}m[\x1b[1;38;5;255m {name} \x1b[0m\x1b[38;5;{b}m]\x1b[0m")
    } else {
        fg(244, name)
    };
    (styled, cells)
}

/// `[ Repos ] · Orgs · Profile · Keys`
///
/// The active one is bracketed and bright; the rest are dim. Brackets rather
/// than a reverse-video block for the same reason the reticle uses them: a pair
/// of brackets is how this repo says "the keys are talking to this". The band
/// behind a row says something else, which row is picked, and a tab is not one.
///
/// Truncated from the RIGHT when it does not fit, so the leftmost tabs -- the
/// ones a screen puts first because they matter most -- survive a narrow
/// terminal. The exception is the tab you are on, which is always there: the
/// ones before it go instead, and then the end of the label. Trailing tabs
/// marked `pinned` sit flush against the right edge (with a 1-cell margin,
/// symmetric with the left) so a contextual tab like Settings stays in the same
/// spot across screens.
fn tab_strip(tabs: &Tabs, cols: u16, focused: bool) -> String {
    let total = cols as usize;
    let split = tabs.names.len().saturating_sub(tabs.pinned);
    let (left_names, right_names) = tabs.names.split_at(split);

    // Build the right-pinned group first so we know how many cells to reserve.
    let mut right_out = String::new();
    let mut right_w = 0usize;
    for (j, name) in right_names.iter().enumerate() {
        let i = split + j;
        let (styled, cells) = format_tab(name, i == tabs.active, focused);
        if j > 0 {
            right_out.push_str("  ");
            right_w += 2;
        }
        right_out.push_str(&styled);
        right_w += cells;
    }
    // Keep 2 cells of air between the left group and the right group, plus 1
    // cell of right margin, whenever the terminal is wide enough to hold the
    // pinned tab without starving the left side.
    let pin_right = !right_names.is_empty() && right_w + 4 < total;
    let left_limit = if pin_right {
        total.saturating_sub(right_w + 3)
    } else {
        total
    };

    let mut out = String::from(" ");
    let mut width = 1usize;
    let iter_names = if pin_right { left_names } else { &tabs.names };
    // Where the strip starts: at the first tab, unless the one you are on would
    // be cut off. A narrow window then showed no tab as picked at all.
    let cells: Vec<usize> = iter_names
        .iter()
        .enumerate()
        .map(|(i, name)| 2 + format_tab(name, i == tabs.active, focused).1)
        .collect();
    if let Some(label) = &tabs.label {
        // The label gives way before the tab you are on does: it says the same
        // on every tab, and which tab this is stands nowhere else.
        // 3 is the `…` for the tabs before, 1 the one for the tabs after.
        let before = if tabs.active > 0 { 3 } else { 0 };
        let on = cells.get(tabs.active).map_or(0, |on| before + on);
        let room = left_limit.saturating_sub(width + on + 1);
        let label = crate::width::truncate(&crate::width::clean(label), room);
        width += crate::width::width(&label);
        out.push_str(&fg(245, label));
    }
    let mut first = 0;
    if tabs.active < cells.len() {
        // The `…` that stands for the tabs before costs its two gaps' worth.
        while first < tabs.active
            && width
                + if first > 0 { 3 } else { 0 }
                + cells[first..=tabs.active].iter().sum::<usize>()
                + 1
                > left_limit
        {
            first += 1;
        }
    }
    if first > 0 {
        out.push_str("  ");
        out.push_str(&fg(240, '\u{2026}'));
        width += 3;
    }
    for (i, name) in iter_names.iter().enumerate().skip(first) {
        // Width is counted from the PLAIN text, because the SGR codes are
        // zero-width on screen and characters in the string -- the same
        // arithmetic `lib/sgr.sh` and the row renderer both have to do.
        let sep = if i == 0 && tabs.label.is_none() {
            ""
        } else {
            "  "
        };
        let (styled, cells) = format_tab(name, i == tabs.active, focused);
        let plain = sep.len() + cells;
        if width + plain + 1 > left_limit {
            out.push_str(&fg(240, '\u{2026}'));
            width += 1;
            break;
        }
        out.push_str(sep);
        out.push_str(&styled);
        width += plain;
    }

    if pin_right {
        let target = total.saturating_sub(right_w + 1);
        let gap = target.saturating_sub(width).max(2);
        for _ in 0..gap {
            out.push(' ');
        }
        out.push_str(&right_out);
    }
    out
}

/// Where the list is looking: the scroll offset, the cursor, and the reticle
/// chasing it. Bundled because they always travel together and are always the
/// same three -- `draw_rows` took eight arguments once the header origin became
/// variable, which is a signal rather than a lint.
struct View<'a> {
    /// First column of this region.
    x0: u16,
    /// The column after its last.
    left: u16,
    top: usize,
    sel: usize,
    /// `None` when another region has focus -- the list keeps its band, dimmer,
    /// but the brackets belong to whoever the keys are talking to.
    reticle: Option<&'a Reticle>,
    /// False under a text box, which a picture would be drawn over.
    pictures: bool,
    /// The cells a popup covers, where a picture would be over it too.
    popup: Option<Spot>,
    /// How the row at each position is drawn, when some are changing places.
    lifts: &'a [Option<Lift>],
    /// The position the brackets are on.
    marks: usize,
    /// Whether they stand at the region's edges (`Screen::wide_cursor`).
    wide: bool,
    /// Whether `j` and `k` go item by item here (`Screen::block_step`). The
    /// bar is then all that marks a block under the cursor: the band would
    /// pick out one row of it, and no key is about one row.
    stepping: bool,
    /// What the rows are on, as an escape sequence, or nothing for the screen's
    /// own background.
    surface: &'a str,
}

/// The bytes last written for each row of each region, by its first cell. A row
/// that has not changed is not sent again: the brackets closing on one row sent
/// every other one sixty times a second. Cleared whenever the screen is.
type Painted = HashMap<(u16, u16), Vec<u8>>;

/// What is listed at each position of the visible list.
fn places(rows: &[Row], vis: &[usize]) -> Places {
    vis.iter().map(|&r| rows[r].id).collect()
}

/// One row: reticle room, then marker, label, detail — and the badges pinned
/// to the right edge with everything before them truncated to fit.
///
/// Right-aligning is not cosmetic. Trailing the badge after a variable-length
/// family name put "GOOD" at a different column on every line and pushed the
/// longest ones straight across the divider into the pane.
fn draw_rows(
    out: &mut impl Write,
    rows: &[Row],
    vis: &[usize],
    view: &View,
    y0: u16,
    height: usize,
    painted: &mut Painted,
) -> io::Result<()> {
    let View {
        x0,
        left,
        top,
        sel,
        reticle,
        pictures,
        popup,
        lifts,
        marks,
        wide,
        stepping,
        surface,
    } = *view;
    // `x0` is where this region starts and `left` where it ends, so one
    // function draws the narrow column, the full width, or the right-hand list
    // of a sidebar screen.
    let blank = " ".repeat(left.saturating_sub(x0) as usize);
    // Pictures go where the terminal can place them by id, or nowhere.
    let pictures = pictures && crate::image::supported();
    let mut want: Vec<crate::image::Want> = Vec::new();
    let info = crate::term_info();
    let band = band(info.fg, info.bg, reticle.is_some());
    // One row's pieces, held back so the band can be put behind all of them.
    let mut line: Vec<u8> = Vec::new();
    let gone = dropped(rows, left.saturating_sub(x0));
    // The block under the cursor, which wears a bar down all its rows.
    let held = blocked(rows, vis, sel).then(|| item(rows, vis, sel));
    let bar = fg(if reticle.is_some() { BAR_KEYS } else { BAR }, '\u{2503}');

    for i in 0..height {
        let y = y0 + i as u16;
        let row = vis.get(top + i).map(|&r| &rows[r]);
        let barred = held.is_some_and(|(first, last)| (first..=last).contains(&(top + i)));
        let picked = top + i == sel && row.is_some_and(|r| r.selectable) && !(stepping && barred);
        let lift = lifts.get(top + i).copied().flatten();
        let band = match lift {
            _ if picked => Some(band.clone()),
            Some(Lift::Over(share)) => Some(tint(info.fg, info.bg, 10 * share / 100)),
            _ => None,
        };
        let mut whole: Vec<u8> = Vec::new();
        queue!(whole, cursor::MoveTo(x0, y))?;
        match &band {
            Some(band) => queue!(whole, style::Print(format!("{band}{blank}\x1b[0m")))?,
            None => queue!(whole, style::Print(&blank))?,
        }
        let Some(row) = row.filter(|r| r.selectable || !r.label.is_empty() || r.rule.is_some())
        else {
            if barred {
                queue!(whole, cursor::MoveTo(x0 + BAR_AT, y), style::Print(&bar))?;
            }
            send(out, painted, (x0, y), laid_on(whole, surface))?;
            continue;
        };
        if barred {
            // With the row's own pieces, so a band goes behind it too.
            queue!(line, cursor::MoveTo(x0 + BAR_AT, y), style::Print(&bar))?;
        }

        if let Some(color) = row.rule {
            let from = x0 + indent(row);
            // Ends as far from the right edge as a label does.
            let cells = left.saturating_sub(from + 2);
            queue!(
                whole,
                cursor::MoveTo(from, y),
                style::Print(fg(color, ruled(&row.label, cells)))
            )?;
            whole.append(&mut line);
            send(out, painted, (x0, y), laid_on(whole, surface))?;
            continue;
        }

        // The label's column never depends on the reticle -- only the brackets
        // move. See the note in reticle.rs.
        //
        // Measured from `x0`, the region's left edge. Everything downstream --
        // the detail's column, the available width, the bracket positions --
        // derives from this, so the region offset lives in exactly one place.
        // It did not, for one commit, and the main list of a sidebar screen
        // drew over the sidebar.
        let indent = x0 + indent(row);

        // Every marker plus one space of air between each and one before the
        // divider. Reserved FIRST, so the label is truncated to what is left
        // rather than pushing a badge across the divider.
        let badges: Vec<_> = row
            .badges
            .iter()
            .enumerate()
            .filter(|(i, _)| !is_dropped(row, *i, gone))
            .map(|(_, (text, colour))| (crate::width::clean(text), colour))
            .collect();
        let badge_w = badges_width(row, gone);
        // With no badge, one cell is still kept back: it is where the closing
        // bracket goes on a label long enough to be truncated. Without it
        // such a row could never wear the brackets at all.
        let kept = badge_w.max(1);
        let avail = left.saturating_sub(indent + kept + 1);

        let marker = if row.group {
            if row.expanded {
                "\u{25be} "
            } else {
                "\u{25b8} "
            }
        } else {
            ""
        };
        // The picture sits where the label began, and the label moves over
        // by its width and a space. Inside the reticle's brackets, so they
        // frame the face and the name together.
        let marker_w = crate::width::width(marker) as u16;
        let pic = row
            .picture
            .as_ref()
            .filter(|_| pictures && avail > marker_w + crate::image::ROW_CELLS + 4);
        let label = match pic {
            Some(png) => {
                // The label keeps its place either way.
                let x = indent + marker_w;
                if !popup.is_some_and(|popup| popup.covers(x, y, crate::image::ROW_CELLS)) {
                    want.push(crate::image::Want { at: (x, y), png });
                }
                format!(
                    "{marker}{}{}",
                    " ".repeat(crate::image::ROW_CELLS as usize + 1),
                    row.label
                )
            }
            None => format!("{marker}{}", row.label),
        };
        let label = truncate(&label, avail);
        // Before the row, and even if the row is not sent again.
        out.write_all(&crate::image::before_line(&label))?;
        let label_cols = crate::width::width(&label);
        // The reticle hugs the NAME, not the padding. A header padded for
        // column alignment would otherwise read `[ claude      ]`, with the
        // frame closing around whitespace.
        let name_cols = crate::width::width(label.trim_end());

        queue!(line, cursor::MoveTo(indent, y))?;
        let styled = if row.group {
            format!("\x1b[1m{label}\x1b[0m")
        } else if picked {
            format!("\x1b[1;38;5;255m{label}\x1b[0m")
        } else {
            fg(250, &label)
        };
        queue!(line, style::Print(styled))?;

        // The detail starts a full SPREAD_ROOM past the label, because that is
        // exactly where the reticle's closing bracket can reach at full
        // spread. Butting it up against the label instead meant the bracket
        // landed ON the first characters of the value — `[ nvim.editor ]etBrains…`.
        if let Some(detail) = &row.detail {
            let dx = indent + label_cols as u16 + SPREAD_ROOM;
            let room = left.saturating_sub(dx + badge_w + 1);
            if room > 2 {
                queue!(
                    line,
                    cursor::MoveTo(dx, y),
                    style::Print(fg(244, truncate(detail, room)))
                )?;
            }
        }

        // Packed against the right edge, but walked in REVERSE -- so the last
        // badge lands rightmost and a screen listing them in reading order gets
        // them in that order on screen. A table that pads each value to a fixed
        // width then comes out as columns.
        let mut bx = left;
        for (badge, color) in badges.iter().rev() {
            let w = crate::width::width(badge) as u16;
            bx = bx.saturating_sub(w + 1);
            queue!(line, cursor::MoveTo(bx, y), style::Print(fg(color, badge)))?;
        }

        // Never on a row of a block, under the cursor or passed on the way to
        // another row: a block's mark is its bar.
        let bracketed = marks == top + i && row.selectable && row.block.is_none();
        if let Some(r) = reticle.filter(|_| bracketed) {
            let spread = r.spread();
            // Wide ones have no room to close in from, and only travel. The
            // last cell is free of a label and of badges alike.
            let (open, close) = match wide {
                true => (x0, left.saturating_sub(1)),
                // Held at the last free cell rather than dropped when the
                // spread would carry it past the edge or onto a badge.
                false => (
                    indent.saturating_sub(spread + 1).max(x0),
                    (indent + name_cols as u16 + spread).min(left.saturating_sub(kept)),
                ),
            };
            if close > indent {
                queue!(
                    line,
                    cursor::MoveTo(open, y),
                    style::Print(fg(211, '[')),
                    cursor::MoveTo(close, y),
                    style::Print(fg(211, ']'))
                )?;
            }
        }

        match &band {
            Some(band) => whole.extend(on_band(&line, band)),
            None if lift == Some(Lift::Under) => whole.extend(sunk(&line)),
            None => whole.extend_from_slice(&line),
        }
        line.clear();
        send(out, painted, (x0, y), laid_on(whole, surface))?;
    }
    if crate::image::supported() {
        out.write_all(&crate::image::sync(x0, left, &want))?;
    }
    Ok(())
}

/// A line `cells` long with `label` in the middle, the odd cell after it.
fn ruled(label: &str, cells: u16) -> String {
    let cells = usize::from(cells);
    let line = |n: usize| "\u{2500}".repeat(n);
    if label.is_empty() {
        return line(cells);
    }
    let label = crate::width::truncate(label, cells);
    let over = cells - crate::width::width(&label);
    // No room for a space and a dash on each side.
    if over < 4 {
        return label;
    }
    let before = (over - 2) / 2;
    format!("{} {label} {}", line(before), line(over - 2 - before))
}

pub(crate) const SPREAD_ROOM: u16 = 5;

/// Where a block's bar is, from the left edge of its region: the cell the
/// opening bracket rests in, with a space on each side of it as that has.
const BAR_AT: u16 = 1;
/// The bar's color in the region with the keys: the brackets', which say the
/// same thing.
const BAR_KEYS: u8 = 211;
/// The bar's color in a region without the keys: the divider's grey.
const BAR: u8 = 240;

/// The cells before a label: the opening bracket, a space on each side of it.
///
/// It was seven, so that the bracket could start as far out as the closing one
/// does. That was four empty columns on every screen, all the time, for a tenth
/// of a second of motion; now it starts at the edge.
const MARGIN: u16 = 3;
/// Where the text of a pane's stop starts: the bracket and a space before it, as
/// `Screen::pane_stops` asks of the line.
const STOP_TEXT: u16 = 2;

/// Where a row's label starts, from the left edge of its region.
pub(crate) fn indent(row: &Row) -> u16 {
    MARGIN + row.depth * 2
}

/// The background behind the row under the cursor: the terminal's own
/// background, part of the way to its foreground, so it reads as lifted in a
/// light theme and a dark one. Half as far in a region without the keys.
///
/// The bright one is the colour theme-tui's contact sheet puts behind the font
/// that is picked (`theme::selection`), because the two share a screen.
fn band(fg: [u8; 3], bg: [u8; 3], focused: bool) -> String {
    tint(fg, bg, if focused { 18 } else { 9 })
}

/// How far a raised surface (`Dock::raised`) is from the background toward the
/// foreground, in percent. Half of the unfocused cursor's band: it is there
/// all the time, and has to be seen as a surface without being taken for
/// something picked.
const RAISED: u32 = 7;

/// The same for a card on the background, under what is raised in it. About half
/// of `RAISED`, so that the two steps look alike: from rose-pine's base, 3 and
/// 2.5 of OKLab's hundred of lightness, which is where its own `surface` and
/// `overlay` are.
const CARDED: u32 = 4;

/// How far to the foreground the line inside a raised box is: seen on the
/// surface, and quieter than the box's own line (`BAR`).
const FAINT: u32 = 20;

/// `bg`, `pct` of the way to `fg`.
fn toward(fg: [u8; 3], bg: [u8; 3], pct: u32) -> [u8; 3] {
    std::array::from_fn(|i| ((u32::from(fg[i]) * pct + u32::from(bg[i]) * (100 - pct)) / 100) as u8)
}

/// The colors a box is drawn in, with the keys `at` a place in it, or `None`
/// where it is not a dock with the keys. `raised` puts it on its own surface.
fn look_of(at: Option<At>, raised: bool) -> Look {
    let info = crate::term_info();
    Look {
        at,
        lit: BAR_KEYS,
        dim: BAR,
        surface: match raised {
            true => tint(info.fg, info.bg, RAISED),
            false => String::new(),
        },
        faint: ink(info.fg, info.bg, FAINT),
        corners: (raised && crate::image::placeholders_supported()).then(|| crate::edge::Paint {
            lit: info.color(BAR_KEYS, xterm(BAR_KEYS)),
            dim: info.color(BAR, xterm(BAR)),
            fill: toward(info.fg, info.bg, RAISED),
        }),
    }
}

/// `tint`, as a color to write in.
fn ink(fg: [u8; 3], bg: [u8; 3], pct: u32) -> String {
    let [r, g, b] = toward(fg, bg, pct);
    format!("\x1b[38;2;{r};{g};{b}m")
}

/// The background, `pct` of the way to the foreground.
fn tint(fg: [u8; 3], bg: [u8; 3], pct: u32) -> String {
    let [r, g, b] = toward(fg, bg, pct);
    format!("\x1b[48;2;{r};{g};{b}m")
}

/// What xterm draws color `index` of the 256 as, for a terminal that was not
/// asked or did not say. The first sixteen are a theme's own and come back
/// as a middle grey.
pub(crate) fn xterm(index: u8) -> [u8; 3] {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => [128; 3],
        16..=231 => {
            let n = usize::from(index - 16);
            [STEPS[n / 36], STEPS[n / 6 % 6], STEPS[n % 6]]
        }
        _ => [8 + 10 * (index - 232); 3],
    }
}

/// The surface of what is around the content and not part of it, such as a
/// footer that names its keys one by one: black in a dark theme, and the
/// background a little greyer in a light one.
///
/// `tint` cannot make it. It mixes in the foreground, which in a dark theme is
/// the lighter of the two, so what it makes is lifted off the screen and never
/// sunk under it.
///
/// A black background has nothing darker and comes back as it is.
pub(crate) fn shade(fg: [u8; 3], bg: [u8; 3]) -> [u8; 3] {
    /// Percent of the way to black in a dark theme: all of it (Riley,
    /// 2026-12-23). Part of the way, `#1a1b26` came out `#0b0c11`, a third
    /// near-black beside the theme's two that was read as neither.
    const DARK: u32 = 100;
    /// The same in a light theme, where a little grey on white is seen at once
    /// and more would make the strip the heaviest thing on the screen.
    const LIGHT: u32 = 6;
    let lit = |c: [u8; 3]| c.iter().map(|&v| u32::from(v)).sum::<u32>();
    let pct = if lit(bg) > lit(fg) { LIGHT } else { DARK };
    bg.map(|v| (u32::from(v) * (100 - pct) / 100) as u8)
}

/// The surfaces of a framed screen (`Chrome::Framed`): that of a card, and that
/// of a card in a card. Each is nearer to the reader than what it is on, and so
/// further from the background.
///
/// The cells between two cards are the background itself, which is also what a
/// terminal draws around its grid. Painted black they were the strongest shape
/// on the screen and stood in front of the cards.
///
/// `None` where the terminal did not say its colors: the cards are then
/// outlines on whatever it has.
fn surfaces() -> Option<[[u8; 3]; 2]> {
    let info = crate::term_info();
    info.colors
        .then(|| [CARDED, RAISED].map(|pct| toward(info.fg, info.bg, pct)))
}

/// Write a row, unless it is what is there.
fn send(
    out: &mut impl Write,
    painted: &mut Painted,
    at: (u16, u16),
    row: Vec<u8>,
) -> io::Result<()> {
    if painted.get(&at) != Some(&row) {
        out.write_all(&row)?;
        painted.insert(at, row);
    }
    Ok(())
}

/// `line` in one dim grey, for a row others are passing over. Every colour and
/// every weight in it becomes that one; where it is drawn stays. A picture in the
/// line keeps its color, which is not one: it says which picture.
fn sunk(line: &[u8]) -> Vec<u8> {
    const GREY: &[u8] = b"\x1b[0;38;5;239m";
    let mut out = Vec::from(GREY);
    let mut rest = line;
    while let Some(at) = rest.windows(2).position(|w| w == b"\x1b[") {
        let params = &rest[at + 2..];
        let Some(len) = params.iter().position(|b| (0x40..=0x7e).contains(b)) else {
            break;
        };
        let (seen, after) = rest.split_at(at + 2 + len + 1);
        let mut tile = [0; 4];
        let tile = crate::image::PLACEHOLDER.encode_utf8(&mut tile).as_bytes();
        if params[len] == b'm' && !after.starts_with(tile) {
            out.extend_from_slice(&rest[..at]);
            out.extend_from_slice(GREY);
        } else {
            out.extend_from_slice(seen);
        }
        rest = after;
    }
    out.extend_from_slice(rest);
    out.extend_from_slice(b"\x1b[0m");
    out
}

/// `line` drawn on `band`, and everything reset after.
///
/// Every piece of a row ends in a reset, and a screen's own text can hold more
/// of them, so the band is put back after each. After resets ALONE: a colour
/// leaves the background as it was.
///
/// Greys come out six steps brighter. The band eats their contrast, and the
/// dimmest, a pull request's number, was all but gone from the picked row.
fn on_band(line: &[u8], band: &str) -> Vec<u8> {
    laid(line, band, 6)
}

/// `line` on `surface`, or as it is without one. A band in it stays.
fn laid_on(line: Vec<u8>, surface: &str) -> Vec<u8> {
    match surface.is_empty() {
        true => line,
        false => laid(&line, surface, 0),
    }
}

/// `line` on the background `band`, put back after every reset in it, with its
/// greys `lift` steps brighter.
pub(crate) fn laid(line: &[u8], band: &str, lift: u8) -> Vec<u8> {
    let mut out = Vec::from(band);
    let mut rest = line;
    while let Some(at) = rest.windows(2).position(|w| w == b"\x1b[") {
        let params = &rest[at + 2..];
        let Some(len) = params.iter().position(|b| (0x40..=0x7e).contains(b)) else {
            break;
        };
        let (seen, after) = rest.split_at(at + 2 + len + 1);
        let grey = std::str::from_utf8(&params[..len])
            .ok()
            .and_then(|p| p.strip_prefix("38;5;")?.parse::<u8>().ok())
            .filter(|n| params[len] == b'm' && (232..=249).contains(n));
        match grey {
            Some(n) => {
                out.extend_from_slice(&rest[..at]);
                out.extend_from_slice(format!("\x1b[38;5;{}m", n + lift).as_bytes());
            }
            None => out.extend_from_slice(seen),
        }
        // `ESC [ m`, `ESC [ 0 m`, `ESC [ 0 ; 1 m`.
        let first = params[..len].split(|&b| b == b';').next().unwrap_or(&[]);
        if params[len] == b'm' && first.iter().all(|&b| b == b'0') {
            out.extend_from_slice(band.as_bytes());
        }
        rest = after;
    }
    out.extend_from_slice(rest);
    out.extend_from_slice(b"\x1b[0m");
    out
}

/// The cells a plain row's label has on a `Split::Full` screen `cols` wide: the
/// indent on its left, and on its right the cell kept for the closing bracket
/// and the one that is never written. A row is cut at this, so a screen whose
/// rows are prose wraps them to it.
pub fn full_label_cells(cols: u16) -> u16 {
    cols.saturating_sub(MARGIN + 2)
}

/// `text` in one of the 256 colours, reset after.
fn fg(colour: impl std::fmt::Display, text: impl std::fmt::Display) -> String {
    format!("\x1b[38;5;{colour}m{text}\x1b[0m")
}

/// Where the four regions sit, given what this screen asked for.
///
/// Both halves are variable now and both used to be assumed. A screen with a
/// `Tabs` strip needs TWO header rows (the strip and the rule under it) where a
/// plain title needs one; and a footer may be several lines, because a screen
/// with eight keys cannot name them on one 80-column row.
///
/// The footer one was a bug, not a feature request. `draw_footer` printed the
/// footer string at `rows - 1`, so a `\n` in it moved the cursor off the bottom
/// of the screen and SCROLLED the alternate screen by a line — every frame.
/// Absolute `MoveTo` on the next frame papered over most of it, which is why it
/// showed up as the pane's divider column appearing on the title row rather
/// than as anything that looked like scrolling.
///
/// A plain screen with a one-line footer gets exactly the geometry it had
/// before, which is what keeps `font` and `dots` pixel-identical.
struct Layout {
    header_h: u16,
    footer_h: u16,
    list_h: usize,
    /// The row the columns' headers are on, on a screen that has them.
    head: Option<u16>,
    /// The rows the cards' top and bottom borders are on, on a framed screen.
    card: Option<(u16, u16)>,
    /// The row of the line under the headers: of a header inside its card, or
    /// of flat ones that asked for it.
    rule: Option<u16>,
}

impl Layout {
    /// The same window with a header to each column.
    ///
    /// Without tabs they are where the title was, and nothing moves. Under a
    /// tab strip they are a row of their own, which the list gives up.
    fn headed(self, screen_rows: u16, tabbed: bool) -> Self {
        let header_h = if tabbed { 3 } else { 1 };
        Self {
            header_h,
            list_h: screen_rows
                .saturating_sub(header_h + self.footer_h + 1)
                .max(1) as usize,
            head: Some(header_h - 1),
            ..self
        }
    }

    /// A headed window with a line under the headers, which every column
    /// gives up a row for.
    fn ruled(self) -> Self {
        let Some(head) = self.head else {
            return self;
        };
        Self {
            header_h: self.header_h + 1,
            list_h: self.list_h.saturating_sub(1).max(1),
            rule: Some(head + 1),
            ..self
        }
    }

    /// The same window with each column in a card.
    ///
    /// The cards start on the first row, or under a tab strip's rule, and end
    /// on the row above the footer, which a flat list leaves blank. The header
    /// and the line under it are the card's first two rows.
    fn framed(self, screen_rows: u16, tabbed: bool) -> Self {
        let top = if tabbed { 2 } else { 0 };
        let bottom = screen_rows.saturating_sub(self.footer_h + 1);
        let header_h = top + 3;
        Self {
            header_h,
            list_h: bottom.saturating_sub(header_h).max(1) as usize,
            head: Some(top + 1),
            card: Some((top, bottom)),
            rule: Some(top + 2),
            ..self
        }
    }
}

/// A box of cells: its first column and row, and how many of each it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
}

/// Where one column is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seat {
    /// All of it. On a framed screen that is its card, border and all; on a
    /// flat one it is `inner`.
    outer: Rect,
    /// What is the column's own: where its rows, or a pane's lines, picture
    /// and canvas, are drawn. Nothing of the column is drawn outside it but
    /// its header.
    inner: Rect,
}

impl Seat {
    /// The same column with nothing around what is its own.
    fn bare(self) -> Self {
        Self {
            inner: self.outer,
            ..self
        }
    }
}

/// The cells of the window's width each column on the screen has, in the
/// order of `COLUMNS`.
///
/// A flat pane with the window to itself keeps a cell clear of the edge. A
/// framed one starts at the edge: the card's border is that cell.
fn spans(columns: Columns, split: &Split, cols: u16, framed: bool) -> [Option<(u16, u16)>; 3] {
    let pane = columns.pane_span(split, cols);
    [
        columns.sidebar_span(split, cols),
        columns.list_span(split, cols),
        match columns {
            Columns::Right if framed => pane.map(|(_, x1)| (0, x1)),
            _ => pane,
        },
    ]
}

/// The cells a column's header is placed in: from the first that is the
/// column's own to the one after the last.
///
/// A card's is one cell short on the right, where a row leaves one too.
fn head_span(seat: Seat, framed: bool) -> (u16, u16) {
    let Rect { x, w, .. } = seat.inner;
    (x, x + if framed { w.saturating_sub(1) } else { w })
}

/// Where the column that has `span` of the window's width is, in `geo`.
///
/// The one place that knows a card has a border. Rows, a pane, a canvas and a
/// header are all given their cells from this, so none of them can be drawn on
/// a border and none has to know there is one.
fn seat(column: Column, span: (u16, u16), geo: &Layout, screen_rows: u16) -> Seat {
    let (x0, x1) = span;
    let w = x1.saturating_sub(x0);
    let rows = u16::try_from(geo.list_h).unwrap_or(u16::MAX);
    match geo.card {
        None => {
            // A pane has the row a list leaves blank above the footer.
            let h = match column {
                Column::Pane => screen_rows.saturating_sub(geo.header_h + geo.footer_h),
                Column::Sidebar | Column::List => rows,
            };
            let all = Rect {
                x: x0,
                y: geo.header_h,
                w,
                h,
            };
            Seat {
                outer: all,
                inner: all,
            }
        }
        Some((top, bottom)) => Seat {
            outer: Rect {
                x: x0,
                y: top,
                w,
                h: (bottom + 1).saturating_sub(top),
            },
            inner: Rect {
                x: x0 + CARD / 2,
                y: geo.header_h,
                w: w.saturating_sub(CARD),
                h: rows,
            },
        },
    }
}

fn layout(screen_rows: u16, tabbed: bool, footer_lines: u16) -> Layout {
    let header_h = if tabbed { 2 } else { 1 };
    let footer_h = footer_lines.max(1);
    Layout {
        header_h,
        footer_h,
        // The spare row is the blank line between the last row and the footer,
        // which the original `rows - 3` also left.
        list_h: screen_rows.saturating_sub(header_h + footer_h + 1).max(1) as usize,
        head: None,
        card: None,
        rule: None,
    }
}

/// The bottom of the window: the footer, and the command's box in the corner.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Foot {
    /// Rows of the window the two take together.
    height: u16,
    /// The footer's own rows, and how wide they are.
    lines: u16,
    cols: u16,
    /// Rows of the box.
    down: u16,
}

impl Foot {
    /// Beside each other, the box as high as the footer; or in a narrow window
    /// the footer above it. Answers the footer as it is broken there too.
    fn beside(footer: &str, keys: &[&str], size: (u16, u16), cols: u16) -> (Self, String) {
        let cells = Self::text_cells(Self::room(size, cols));
        let text = crate::command::flow(footer, keys, cells);
        (Self::by_the_box(footer_lines(&text), size, cols), text)
    }

    /// The footer alone.
    fn alone(footer: &str, cols: u16) -> Self {
        Self::of(footer_lines(footer), cols)
    }

    /// A footer of `lines` rows alone.
    fn of(lines: u16, cols: u16) -> Self {
        Self {
            height: lines,
            lines,
            cols,
            down: 0,
        }
    }

    /// A footer of `lines` rows and a box of `size`, in a window `cols` wide.
    fn by_the_box(lines: u16, size: (u16, u16), cols: u16) -> Self {
        let down = size.1;
        let beside = crate::command::beside(cols);
        let height = if beside {
            lines.max(down)
        } else {
            lines + down
        };
        Self {
            height,
            lines,
            cols: Self::room(size, cols),
            down: if beside { height } else { down },
        }
    }

    /// This one with at least the rows of `was`, in a window as wide.
    fn as_tall_as(self, was: Foot) -> Self {
        let more = was.height.saturating_sub(self.height);
        if was.cols != self.cols || more == 0 {
            return self;
        }
        let height = was.height;
        match self.down == self.height {
            // Beside each other, the box is as high as the two.
            true => Self {
                height,
                down: height,
                ..self
            },
            false => Self {
                height,
                lines: self.lines + more,
                ..self
            },
        }
    }

    /// The columns the footer has with a box of `size` there: what the box
    /// leaves, less the line between them, or the window where it is above.
    fn room(size: (u16, u16), cols: u16) -> u16 {
        match crate::command::beside(cols) {
            true => cols - size.0 - 1,
            false => cols,
        }
    }

    /// The cells of text on a footer row `cols` wide: one is kept clear on
    /// each side.
    fn text_cells(cols: u16) -> usize {
        cols.saturating_sub(2).max(1).into()
    }

    /// The rows that are the footer's from edge to edge of its columns: all of
    /// them beside the box, which can be the higher, and its own above it.
    fn own_rows(&self) -> u16 {
        match self.down == self.height {
            true => self.height,
            false => self.height - self.down,
        }
    }
}

/// What the footer says, before it is fitted to the window.
enum Said {
    /// One string, lines and all.
    Text(String),
    /// Lines of items, for a screen that names its keys (`Screen::footer_items`).
    Items(Vec<Vec<FooterItem>>),
}

/// What the footer shows, fitted.
enum Shown {
    /// The string, and the framework's keys to add to its last line.
    Text(String, Vec<String>),
    /// A line of items a row.
    Items(Vec<Vec<FooterItem>>),
}

/// Rows for `lines` of items.
fn rows_of(lines: &[Vec<FooterItem>]) -> u16 {
    lines.len().clamp(1, u16::MAX.into()) as u16
}

/// Lines a footer string occupies.
fn footer_lines(footer: &str) -> u16 {
    footer.lines().count().max(1) as u16
}

/// How long to wait for the next keystroke. Three clocks, most urgent first.
///
/// `frame` covers both the reticle animating and work in flight: each wants to
/// be looked at again as soon as possible. A `Tick::Wake` is the slow clock —
/// honoured as asked, floored at one frame so a screen cannot ask for a busy
/// loop by requesting zero. With neither, the poll blocks for an hour, which is
/// what keeps an idle TUI off the CPU entirely.
fn poll_timeout(frame: bool, wake: Option<Duration>) -> Duration {
    if frame {
        FRAME
    } else if let Some(d) = wake {
        d.max(FRAME)
    } else {
        Duration::from_secs(3600)
    }
}

/// Where a screen opens, as a POSITION in the visible list: what it asked for,
/// clamped to what it drew.
///
/// The screen answers in its own row indices -- it knows nothing about a
/// filter -- so the answer is translated here. A row the filter has hidden
/// falls to the nearest visible one rather than nowhere.
///
/// Both guards are load-bearing. A screen computes its answer from its own row
/// walk, so an out-of-range one is a bug in that walk rather than a reason to
/// put the cursor past the end; and a spacer is a legal index that navigation
/// otherwise never lands on, so landing there once at startup would be the one
/// place a blank row can hold the cursor.
fn start_sel(screen: &dyn Screen, rows: &[Row], vis: &[usize]) -> usize {
    if vis.is_empty() {
        return 0;
    }
    let want_row = screen.initial_sel();
    let at = vis
        .iter()
        .position(|&r| r >= want_row)
        .unwrap_or(vis.len() - 1);
    first_selectable(rows, vis, at, 1)
}

/// The nearest selectable POSITION at or after `from`, searching in `dir`.
///
/// Falls back to `from` so a list that is entirely spacers -- or entirely
/// group headings, which a filter can produce -- cannot hang the caller.
fn first_selectable(rows: &[Row], vis: &[usize], from: usize, dir: isize) -> usize {
    scan(rows, vis, from as isize, dir).unwrap_or(from.min(vis.len().saturating_sub(1)))
}

/// Where a cursor at `sel` comes to rest: on the list, and on something
/// selectable -- the nearest above, or failing that the nearest below.
fn settled(rows: &[Row], vis: &[usize], sel: usize) -> usize {
    let at = sel.min(vis.len().saturating_sub(1)) as isize;
    scan(rows, vis, at, -1)
        .or_else(|| scan(rows, vis, at, 1))
        .unwrap_or(at as usize)
}

/// The row under the cursor, by `Row::moves_as`, if nothing after it can be
/// picked but the rest of its own block.
fn tail(rows: &[Row], vis: &[usize], sel: usize) -> Option<u64> {
    let (_, last) = item(rows, vis, sel);
    match scan(rows, vis, last as isize + 1, 1) {
        Some(_) => None,
        None => rows[*vis.get(sel)?].id,
    }
}

/// Where the cursor of a list goes while the keys are in the box under it:
/// on to the end, if it was on the last item and more came after that.
///
/// The cursor is what a list scrolls for. Left where it was, an answer to what
/// was just sent came in below the window, behind the box it was sent from.
/// Only while the keys are in the box: in the list, the next key is about the
/// row under the cursor, and that must not become another one.
///
/// `tail` is the row it was on when the list was last drawn. On any other, the
/// screen has put it there, and it stays.
fn followed(rows: &[Row], vis: &[usize], sel: usize, tail: Option<u64>) -> usize {
    let on = vis.get(sel).and_then(|&r| rows[r].id);
    if tail.is_none() || on != tail {
        return sel;
    }
    first_selectable(rows, vis, vis.len().saturating_sub(1), -1)
}

/// The first selectable position from `start`, walking in `dir`.
fn scan(rows: &[Row], vis: &[usize], start: isize, dir: isize) -> Option<usize> {
    let mut i = start;
    while i >= 0 && (i as usize) < vis.len() {
        if rows[vis[i as usize]].selectable {
            return Some(i as usize);
        }
        i += dir;
    }
    None
}

/// One step in `dir` through the VISIBLE list, skipping spacers, staying put
/// at the ends.
fn seek(rows: &[Row], vis: &[usize], from: usize, dir: isize) -> usize {
    scan(rows, vis, from as isize + dir, dir).unwrap_or(from)
}

/// Whether the row at position `at` is one of a block's (`Row::block`).
fn blocked(rows: &[Row], vis: &[usize], at: usize) -> bool {
    vis.get(at).is_some_and(|&r| rows[r].block.is_some())
}

/// The positions of the item at `at`, first and last: all the rows of its
/// block that are next to each other, or `at` alone.
fn item(rows: &[Row], vis: &[usize], at: usize) -> (usize, usize) {
    let Some(id) = vis.get(at).and_then(|&r| rows[r].block) else {
        return (at, at);
    };
    let same = |r: &&usize| rows[**r].block == Some(id);
    let before = vis[..at].iter().rev().take_while(same).count();
    let after = vis[at + 1..].iter().take_while(same).count();
    (at - before, at + after)
}

/// Where a cursor at `at` rests while `j` and `k` go item by item: on the
/// first row of its block that can be picked. That is the row the screen is
/// handed, so every key about a message is about the same row of it.
fn rest(rows: &[Row], vis: &[usize], at: usize) -> usize {
    let (first, last) = item(rows, vis, at);
    (first..=last)
        .find(|&p| vis.get(p).is_some_and(|&r| rows[r].selectable))
        .unwrap_or(at)
}

/// The cursor and the scroll offset after `j` (`dir` 1) or `k` (-1), from the
/// two at `from`, in a window of `height` rows.
///
/// Row by row, and the offset as it was, unless the screen is `stepping`
/// (`Screen::block_step`) and a block is in the way. Then the cursor goes to
/// the next item, and a block taller than the window is scrolled a row at a
/// time first, until the end it is being left by is in view: going straight
/// on would leave the rest of a long message unread, with no key to show it.
/// The same at the ends of the list, where there is no item to go on to but
/// there may be rows.
///
/// Answers `from` when there is nothing that way.
fn stride(
    rows: &[Row],
    vis: &[usize],
    from: (usize, usize),
    height: usize,
    dir: isize,
    stepping: bool,
) -> (usize, usize) {
    let (sel, top) = from;
    if !stepping {
        return (seek(rows, vis, sel, dir), top);
    }
    let (first, last) = item(rows, vis, sel);
    if blocked(rows, vis, sel) {
        if dir > 0 && last >= top + height {
            return (sel, top + 1);
        }
        if dir < 0 && first < top {
            return (sel, top - 1);
        }
    }
    let edge = if dir > 0 { last } else { first } as isize;
    let Some(next) = scan(rows, vis, edge + dir, dir) else {
        // Only past a block too tall for the window. Past any other, `filled`
        // has brought in what there is.
        if !blocked(rows, vis, sel) || last - first < height {
            return from;
        }
        let end = vis.len().saturating_sub(height);
        return if dir > 0 {
            (sel, (top + 1).min(end))
        } else {
            (sel, top.saturating_sub(1))
        };
    };
    let next = rest(rows, vis, next);
    let (first, last) = item(rows, vis, next);
    // One too tall to be shown whole is shown from the end it was come in at.
    let top = if last - first < height {
        top
    } else if dir > 0 {
        first
    } else {
        last + 1 - height
    };
    (next, top)
}

/// `jump`, with the scroll offset, from the two at `from`.
///
/// While the screen is `stepping`, a jump comes to rest where `j` and `k` do.
/// In a block taller than the window a page scrolls it, as far as the end it
/// is going toward, and `gg` and `G` show the end of the list they went to:
/// such a block would otherwise be shown from wherever the window had been.
fn leap(
    rows: &[Row],
    vis: &[usize],
    from: (usize, usize),
    height: usize,
    action: Action,
    stepping: bool,
) -> (usize, usize) {
    let (sel, top) = from;
    let half = height / 2;
    let to = jump(rows, vis, sel, action, half);
    if !stepping {
        return (to, top);
    }
    let to = rest(rows, vis, to);
    let (first, last) = item(rows, vis, sel);
    let here = blocked(rows, vis, sel);
    match action {
        Action::Top if blocked(rows, vis, to) => (to, 0),
        Action::Bottom if blocked(rows, vis, to) => (to, vis.len().saturating_sub(height)),
        Action::PageDown if here && last >= top + height => {
            (sel, (top + half.max(1)).min(last + 1 - height))
        }
        Action::PageUp if here && first < top => (sel, top.saturating_sub(half.max(1)).max(first)),
        // Half a window away is still this block: on to the next item.
        Action::PageDown if here && to == sel => stride(rows, vis, from, height, 1, true),
        Action::PageUp if here && to == sel => stride(rows, vis, from, height, -1, true),
        _ => (to, top),
    }
}

/// Two regions with a rule between them: the picture on top, the numbers below.
///
/// The picture is placed in a box of cells worked out from its own pixel size
/// (`image::pane_box`), so it takes exactly the rows reserved for it. Under
/// iTerm2's protocol the terminal chose the size, and the first contact sheet
/// came back more than twice as tall as its rows and painted over every
/// metric; the text region is still cleared after the picture is placed.
fn draw_pane(
    out: &mut impl Write,
    pane: &Pane,
    at: Rect,
    // First text line to draw, for a pane with focus and more than fits.
    scroll: usize,
    // What the pane is on, as `View::surface`.
    surface: &str,
) -> io::Result<()> {
    let Rect {
        x,
        y,
        w: width,
        h: height,
    } = at;
    let text_h = (pane.lines.len() + 1).min(height as usize) as u16;
    // No picture, no picture region. Reserving it regardless pushed every
    // TEXT-ONLY pane to the bottom of the screen, under a rule that separated
    // nothing from nothing -- invisible while the only screen here had an
    // image to put up there, and wrong for every screen since.
    //
    // And no more than the picture asked for. Given everything the text left
    // over, a six-row avatar sat at the top of the pane with its name at the
    // bottom, thirty rows below it.
    //
    // The box comes back shorter than that when the picture is wider than the
    // pane, and the text starts under the box rather than under a gap.
    let shown = pane
        .image
        .as_ref()
        .filter(|_| crate::image::supported())
        .and_then(|img| {
            let rows = height.saturating_sub(text_h).min(img.rows);
            let cells = crate::image::pane_box(&img.png, width, rows)?;
            (cells.1 >= 3).then_some((img.png.as_slice(), cells))
        });
    let img_h = shown.map_or(0, |(_, (_, r))| r);
    // Always called: with no picture it frees the last one.
    out.write_all(&crate::image::pane((x, y), shown))?;

    // The rule is a SEPARATOR: it exists to divide the picture from the numbers
    // under it, so it appears only when there is a picture.
    let ruled = img_h >= 3;
    let text_y = if ruled { y + img_h + 1 } else { y + img_h };

    let blank = on(surface, " ".repeat(width as usize));
    for r in text_y..(y + height) {
        queue!(out, cursor::MoveTo(x, r), style::Print(&blank))?;
    }
    if ruled {
        queue!(
            out,
            cursor::MoveTo(x, y + img_h),
            style::Print(on(surface, fg(240, "\u{2500}".repeat(width as usize))))
        )?;
    }
    for (i, line) in pane.lines.iter().skip(scroll).enumerate() {
        let row = text_y + i as u16;
        if row >= y + height {
            break;
        }
        let line = truncate(line, width);
        out.write_all(&crate::image::before_line(&line))?;
        queue!(out, cursor::MoveTo(x, row), style::Print(on(surface, line)))?;
    }
    Ok(())
}

/// A pane's line with the brackets round its text, two cells out as a row's
/// are, and the text in the colour of the row under a cursor. A picture on it
/// keeps its own, which names it.
fn bracketed(line: &str, width: u16) -> String {
    let text = crate::width::unstyled_but_pictures(line, LIT);
    let label = text.trim();
    let indent = text.chars().take_while(|c| *c == ' ').count();
    let label = truncate(label, width.saturating_sub(indent as u16 + 2));
    format!(
        "{}{}{}{}",
        " ".repeat(indent.saturating_sub(2)),
        fg(211, '['),
        if indent > 1 { " " } else { "" },
        format_args!("{}{}", lit(&label), fg(211, ']')),
    )
}

/// The footer, one terminal row per line of it.
///
/// Each line is positioned with its own absolute `MoveTo` and the newlines are
/// never written. Printing the string as-is at `rows - 1` let a `\n` walk the
/// cursor off the bottom and scroll the whole alternate screen, once per frame.
fn draw_footer(
    out: &mut impl Write,
    footer: &str,
    cols: u16,
    rows: u16,
    footer_h: u16,
    keys: &[String],
) -> io::Result<()> {
    let lines: Vec<&str> = footer.lines().collect();
    let top = rows.saturating_sub(footer_h);
    for i in 0..footer_h {
        let y = top + i;
        let mut text = lines.get(i as usize).copied().unwrap_or("").to_string();
        if i + 1 == footer_h {
            // Whole or not at all: half of `ctrl-c` is not a key. The last is
            // the first to go, being the one that is tried unasked.
            for key in keys {
                let dot = if text.is_empty() {
                    ""
                } else {
                    crate::command::DOT
                };
                let longer = format!("{text}{dot}{key}");
                if crate::width::width(&longer) > cols.saturating_sub(2) as usize {
                    break;
                }
                text = longer;
            }
        }
        queue!(
            out,
            cursor::MoveTo(0, y),
            style::Print(" ".repeat(cols as usize)),
            cursor::MoveTo(1, y),
            style::Print(fg(244, truncate(&text, cols.saturating_sub(2))))
        )?;
    }
    Ok(())
}

/// What the keys do in a region the framework speaks for, or `None` in the
/// list, where the screen does.
///
/// `widens` says whether `enter` in the pane gives it the window, and `at` the
/// line the pane is scrolled to and how many it has.
fn region_keys(focus: Focus, widens: bool, at: Option<(usize, usize)>) -> Option<Vec<FooterItem>> {
    let key = FooterItem::new;
    match focus {
        Focus::List => None,
        Focus::Sidebar => Some(vec![
            key("j/k", "move"),
            key("enter", "pick"),
            key("l", "to the list"),
            key("k", "for the tabs"),
        ]),
        Focus::Tabs => Some(vec![
            key("h/l", "pick a tab"),
            key("j", "into it"),
            key("enter", "takes you there"),
        ]),
        Focus::Header(_) => Some(vec![
            key("h/l", "along the header"),
            key("enter", "picks"),
            key("j", "back down"),
        ]),
        Focus::Pane => {
            let mut keys = vec![
                key("j/k", "scroll"),
                key("ctrl-d/u", "page"),
                key("h", "back to the list"),
            ];
            keys.extend(widens.then(|| key("enter", "full width")));
            keys.extend(at.map(|(line, of)| FooterItem::note(format!("line {line} of {of}"))));
            Some(keys)
        }
        Focus::Dock(_, At::Text) => Some(vec![
            key("h/j/k/l", "move, and leave at an edge"),
            key("i", "type"),
            key("esc", "back up"),
        ]),
        Focus::Dock(_, At::Typing) => {
            Some(vec![key("enter", "new line"), key("esc", "stop typing")])
        }
        Focus::Dock(_, At::Tools) => Some(vec![
            key("h/l", "along the tools"),
            key("enter", "picks"),
            key("k", "back to the text"),
        ]),
    }
}

/// What the footer says of the stop the cursor is on: `None` for a cursor that
/// is on none, and `Some(None)` where the screen leaves the words to `stop_keys`.
fn stop_said(frame: &Frame, stops: &[usize]) -> Option<Option<Vec<FooterItem>>> {
    (frame.focus == Focus::Pane && !stops.is_empty())
        .then(|| frame.screen.pane_stop_keys(frame.pane_stop))
}

/// What the keys do on `Screen::pane_stops`, in the words of `brief_keys` if
/// `short` and of `region_keys` if not.
fn stop_keys(short: bool) -> Vec<FooterItem> {
    let key = FooterItem::new;
    if short {
        return vec![key("hjkl", "navigate"), key("enter", "pick")];
    }
    vec![
        key("j/k", "move"),
        key("enter", "picks"),
        key("h", "back to the list"),
    ]
}

/// `region_keys` in as few words, for a footer of items: one `hjkl navigate`
/// for the four that move, wherever they go from here, and after it only the
/// keys that do something else.
///
/// Where each of the four leads is not said. It is the same everywhere, to
/// what is next on that side, and a footer that spelled it out for every
/// region was mostly the same sentence again.
fn brief_keys(focus: Focus, widens: bool, at: Option<(usize, usize)>) -> Option<Vec<FooterItem>> {
    let key = FooterItem::new;
    let moves = || key("hjkl", "navigate");
    match focus {
        Focus::List => None,
        Focus::Sidebar | Focus::Header(_) | Focus::Dock(_, At::Tools) => {
            Some(vec![moves(), key("enter", "pick")])
        }
        Focus::Tabs => Some(vec![moves(), key("enter", "open")]),
        Focus::Pane => {
            let mut keys = vec![moves(), key("ctrl-d/u", "page")];
            keys.extend(widens.then(|| key("enter", "widen")));
            keys.extend(at.map(|(line, of)| FooterItem::note(format!("line {line} of {of}"))));
            Some(keys)
        }
        Focus::Dock(_, At::Text) => Some(vec![moves(), key("i", "type"), key("esc", "back")]),
        Focus::Dock(_, At::Typing) => Some(vec![key("enter", "new line"), key("esc", "stop")]),
    }
}

/// The rows of a column that are its own: the `rows` it has from the row
/// `top` down, or those of them above its dock.
///
/// The one place a dock changes where a column ends. The list's rows and the
/// pane's lines are counted, scrolled and drawn from what this answers.
fn above(dock: Option<&Berth>, top: u16, rows: u16) -> u16 {
    dock.map_or(rows, |berth| berth.y.saturating_sub(top))
}

/// The keys that are the framework's: the screen says what its own do, and
/// cannot know what these would.
///
/// They go on the footer's LAST line, so they are in the same place whether it
/// is one line or three. While a filter or text field has focus, `-` types `-`
/// rather than going back, so none of them is named then.
///
/// `/` is named until a filter is on, when the footer says how to change it.
///
/// `copy` is what `y` does, where the screen names a command.
///
/// Each one answered is a group that is named whole or not at all: `resize`
/// can be both of its keys.
fn framework_keys(
    whole: bool,
    copy: Option<FooterItem>,
    resize: Option<Vec<FooterItem>>,
    depth: usize,
) -> Vec<Vec<FooterItem>> {
    let key = |key, label| vec![FooterItem::new(key, label)];
    let find = whole.then(|| key("/", "filter"));
    let back = (depth > 1).then(|| key("-", "back"));
    find.into_iter()
        .chain(copy.map(|copy| vec![copy]))
        .chain(resize)
        .chain(back)
        .chain([key("ctrl-c", "quit")])
        .collect()
}

/// Shorten to fit, measured in CELLS.
///
/// Delegates to `width::truncate`, which knows an emoji is two cells and an
/// ANSI escape is none. The character-counting version this replaces was the
/// reason emoji had to be kept out of every fixed-width column: one `char`
/// that draws two cells shifted everything after it by one.
///
/// And cleaned first. Every label, detail, pane line and footer a screen
/// supplies comes through here on its way to the terminal, which makes it the
/// place to take out anything that would drive it -- see `width::clean`.
pub(crate) fn truncate(s: &str, width: u16) -> String {
    crate::width::truncate(&crate::width::clean(s), width as usize)
}

#[cfg(test)]
mod tests {
    use super::{
        band, draw_rows, fg, filled, first_selectable, footer_lines, full_label_cells, item, jump,
        kept, landed, layout, leap, on_band, poll_timeout, rest, ruled, scrolled, seek, settled,
        shade, stride, title_line, under_cursor, Duration, Focus, View, BAR, BAR_KEYS, FRAME,
    };
    use super::{draw_card, head_span, seat, spans, toward, Rect, Region, Seat, CARDED, RAISED};
    use super::{followed, tail};
    use super::{place, Placed, COLUMNS, MARGIN};
    use crate::columns::{Columns, CARD, GAP};
    use crate::nav::Action;
    use crate::reticle::Reticle;
    use crate::screen::FooterItem;
    use crate::screen::Row;
    use crate::screen::{Column, Split};
    use crate::screen::{Header, HeaderItem};

    #[test]
    fn a_picture_on_a_stop_keeps_the_color_that_names_it() {
        let picture = crate::image::placeholder_row(7, 0, 2);
        let line = format!("  {picture} \x1b[1mAlex\x1b[0m");
        let drawn = super::bracketed(&line, 40);
        // The id's color, the two cells, then the lit color for the name.
        let kept = picture.replace("\x1b[39m", super::LIT);
        assert!(drawn.contains(&format!("{kept} Alex")), "{drawn:?}");
    }

    #[test]
    fn a_lit_stop_and_the_blank_after_it_are_one_run() {
        let drawn = super::lit("\u{f41e}");
        let (_, run) = drawn.split_once('m').unwrap();
        assert_eq!(run, "\u{f41e} \x1b[0m");
    }

    /// The list, the pane and the divider are all measured from here.
    #[test]
    fn a_column_ends_where_its_dock_begins() {
        use super::above;
        use crate::dock::Berth;
        let berth = Berth {
            x: 0,
            y: 20,
            width: 40,
            lines: 1,
            tools_row: true,
            ruled: false,
            shown: 0,
        };
        assert_eq!(above(None, 1, 22), 22);
        assert_eq!(above(Some(&berth), 1, 22), 19);
        // Under a header that is lower than the box, it has no rows.
        assert_eq!(above(Some(&berth), 21, 3), 0);
    }

    /// In few words every region that is walked says so the same way, and
    /// typing still names no key that would be typed.
    #[test]
    fn the_brief_keys_say_the_four_that_move_once() {
        use crate::dock::At;
        use crate::screen::Column;
        let said =
            |focus| crate::footer::said(&super::brief_keys(focus, true, Some((1, 6))).unwrap());
        for focus in [
            Focus::Sidebar,
            Focus::Tabs,
            Focus::Header(Column::List),
            Focus::Pane,
            Focus::Dock(Column::List, At::Text),
            Focus::Dock(Column::Pane, At::Tools),
        ] {
            assert!(said(focus).starts_with("hjkl navigate"), "{}", said(focus));
        }
        assert!(
            said(Focus::Pane).ends_with("line 1 of 6"),
            "{}",
            said(Focus::Pane)
        );
        assert!(super::brief_keys(Focus::List, true, None).is_none());
        let typing = super::brief_keys(Focus::Dock(Column::List, At::Typing), false, None);
        for item in typing.unwrap() {
            assert!(
                item.key.chars().count() > 1,
                "{:?} would be typed",
                item.key
            );
        }
    }

    /// Typing, a letter is text: none of the keys named may be one.
    #[test]
    fn a_dock_names_the_keys_of_the_place_they_are_in() {
        use crate::dock::At;
        use crate::screen::Column;
        let said = |at| {
            let keys = super::region_keys(Focus::Dock(Column::List, at), false, None);
            crate::footer::said(&keys.unwrap())
        };
        assert!(said(At::Text).contains("i type"), "{}", said(At::Text));
        assert!(said(At::Tools).contains("enter picks"));
        let typing = super::region_keys(Focus::Dock(Column::Pane, At::Typing), false, None);
        for item in typing.unwrap() {
            assert!(
                item.key.chars().count() > 1,
                "{:?} would be typed",
                item.key
            );
        }
        assert_eq!(
            Focus::Dock(Column::Pane, At::Tools).column(),
            Some(Column::Pane)
        );
    }

    /// A hole in the band wherever a piece of the row ended is what it looks
    /// like to get this wrong.
    #[test]
    fn the_band_survives_every_reset_in_the_row() {
        let drawn = |s: &str| String::from_utf8(on_band(s.as_bytes(), "<B>")).unwrap();
        for reset in ["\x1b[0m", "\x1b[m", "\x1b[0;1;4m"] {
            assert_eq!(
                drawn(&format!("a{reset}b")),
                format!("<B>a{reset}<B>b\x1b[0m")
            );
        }
        for other in ["\x1b[38;5;211m", "\x1b[1m", "\x1b[10;20H", "\x1b[H"] {
            assert_eq!(drawn(&format!("a{other}b")), format!("<B>a{other}b\x1b[0m"));
        }
    }

    #[test]
    fn a_title_gives_way_to_what_is_at_its_end() {
        assert_eq!(title_line("Sam", "", 20), "Sam");
        for (title, cols) in [
            ("Sam", 20),
            ("\x1b[1mSam\x1b[22m", 33),
            ("A longer one", 14),
        ] {
            let line = title_line(title, "\u{1f514}", cols);
            assert_eq!(
                crate::width::width(&line),
                usize::from(cols) - 2,
                "{line:?}"
            );
            assert!(line.ends_with("  \u{1f514}"), "{line:?}");
        }
        assert!(title_line("A longer one", "\u{1f514}", 14).starts_with("A longe\u{2026}"));
        assert_eq!(title_line("Sam", "\u{1f514}", 5), "Sam", "no room");
    }

    /// Only greys, and not the ones already bright.
    #[test]
    fn greys_are_brighter_on_the_band() {
        let drawn = |n: u8| on_band(format!("a\x1b[38;5;{n}mb").as_bytes(), "");
        for (n, want) in [(240, 246), (244, 250), (249, 255), (250, 250), (211, 211)] {
            assert_eq!(drawn(n), format!("a\x1b[38;5;{want}mb\x1b[0m").as_bytes());
        }
    }

    /// Between the two colours the terminal has, whichever is the lighter.
    #[test]
    fn the_band_is_lifted_off_the_background() {
        let (white, black) = ([255; 3], [0; 3]);
        assert_eq!(band(white, black, true), "\x1b[48;2;45;45;45m");
        assert_eq!(band(white, black, false), "\x1b[48;2;22;22;22m");
        assert_eq!(band(black, white, true), "\x1b[48;2;209;209;209m");
    }

    /// What a screen wraps to has to be what a row is cut at.
    #[test]
    fn a_label_as_wide_as_it_is_told_is_not_cut() {
        for (over, cut) in [(0, false), (1, true)] {
            let label = "x".repeat(full_label_cells(80) as usize + over);
            let view = View {
                x0: 0,
                left: 80,
                top: 0,
                sel: 1,
                reticle: None,
                pictures: false,
                popup: None,
                lifts: &[],
                marks: 0,
                wide: false,
                stepping: false,
                surface: "",
            };
            let mut out = Vec::new();
            let mut painted = super::Painted::new();
            let rows = [Row::leaf(label)];
            draw_rows(&mut out, &rows, &[0], &view, 0, 1, &mut painted).unwrap();
            // Nothing about it changed, so it is not sent again.
            let mut again = Vec::new();
            draw_rows(&mut again, &rows, &[0], &view, 0, 1, &mut painted).unwrap();
            assert!(again.is_empty());
            assert_eq!(String::from_utf8(out).unwrap().contains('\u{2026}'), cut);
        }
    }

    #[test]
    fn a_rule_is_as_wide_as_the_list_with_its_label_in_the_middle() {
        assert_eq!(
            ruled("ab", 10),
            "\u{2500}\u{2500}\u{2500} ab \u{2500}\u{2500}\u{2500}"
        );
        assert_eq!(ruled("ab", 11).chars().count(), 11);
        assert_eq!(ruled("", 4), "\u{2500}".repeat(4));
        assert_eq!(ruled("Today", 8), "Today");
        assert_eq!(ruled("Yesterday", 4), "Yes\u{2026}");
        assert_eq!(ruled("Today", 0), "");

        // As drawn, in the right-hand list of a sidebar screen.
        for left in [60, 97] {
            let view = View {
                x0: 21,
                left,
                top: 0,
                sel: 0,
                reticle: None,
                pictures: false,
                popup: None,
                lifts: &[],
                marks: 0,
                wide: false,
                stepping: false,
                surface: "",
            };
            let mut out = Vec::new();
            let mut painted = super::Painted::new();
            let rows = [Row::rule("", 240)];
            draw_rows(&mut out, &rows, &[0], &view, 0, 1, &mut painted).unwrap();
            let dashes = String::from_utf8(out).unwrap().matches('\u{2500}').count();
            assert_eq!(dashes, usize::from(full_label_cells(left - 21)));
        }
    }

    /// The difference between "no rows" and "no rows SHOWING". A screen with
    /// nothing in it has always been handed row 0 and copes; a screen whose
    /// rows are all filtered away must be handed nothing, or a key lands on a
    /// row that is not on screen.
    #[test]
    fn a_list_at_its_end_goes_on_to_what_came_after() {
        let ids = |ids: &[u64]| -> Vec<Row> {
            let row = |&id: &u64| {
                let mut row = Row::leaf("m").moves_as(id);
                row.block = Some(id / 10);
                row
            };
            ids.iter().map(row).collect()
        };
        let all = |rows: &[Row]| (0..rows.len()).collect::<Vec<_>>();
        // Two messages of two rows, the cursor on the first row of the second.
        let rows = ids(&[10, 11, 20, 21]);
        let vis = all(&rows);
        assert_eq!(tail(&rows, &vis, 2), Some(20));
        assert_eq!(tail(&rows, &vis, 0), None, "not the last");
        assert_eq!(followed(&rows, &vis, 2, Some(20)), 3);
        assert_eq!(rest(&rows, &vis, 3), 2, "nothing new, and it stays");

        let more = ids(&[10, 11, 20, 21, 30, 31]);
        let vis = all(&more);
        assert_eq!(rest(&more, &vis, followed(&more, &vis, 2, Some(20))), 4);
        // The screen has put it somewhere else, or it was not at the end.
        assert_eq!(followed(&more, &vis, 0, Some(20)), 0);
        assert_eq!(followed(&more, &vis, 2, None), 2);
        assert_eq!(followed(&[], &[], 0, None), 0);
    }

    #[test]
    fn a_filter_hiding_everything_leaves_no_row_under_the_cursor() {
        let rows = list();
        assert_eq!(under_cursor(&rows, &[0, 2, 4], 1), Some(2));
        assert_eq!(under_cursor(&rows, &[], 0), None);
        assert_eq!(under_cursor(&[], &[], 0), Some(0));
    }

    /// One set of four jumps for the list and the sidebar alike, each landing
    /// on something selectable.
    #[test]
    fn the_four_jumps_land_on_selectable_rows() {
        let mut rows = list();
        rows.push(Row::spacer());
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(jump(&rows, &all, 2, Action::Top, 2), 0);
        assert_eq!(jump(&rows, &all, 0, Action::Bottom, 2), 4);
        assert_eq!(jump(&rows, &all, 0, Action::PageDown, 2), 2);
        assert_eq!(jump(&rows, &all, 4, Action::PageUp, 2), 2);
        // Past either end is the end.
        assert_eq!(jump(&rows, &all, 4, Action::PageDown, 40), 4);
        assert_eq!(jump(&rows, &all, 2, Action::PageUp, 40), 0);
    }

    /// The offset goes no further than the last windowful, and to either end
    /// once no row that can be picked is left on that side.
    #[test]
    fn no_line_is_empty_while_rows_are_hidden() {
        let mut rows: Vec<Row> = (0..40).map(|i| Row::leaf(format!("row-{i}"))).collect();
        rows[0].selectable = false;
        rows[39].selectable = false;
        let all: Vec<usize> = (0..40).collect();
        // In the middle, the offset is left alone.
        assert_eq!(filled(&rows, &all, 12, (15, 15), 10), 12);
        // Taller than what is left under the offset.
        assert_eq!(filled(&rows, &all, 25, (30, 30), 20), 20);
        // On the first row that can be picked, and on the last.
        assert_eq!(filled(&rows, &all, 1, (1, 1), 10), 0);
        assert_eq!(filled(&rows, &all, 29, (38, 38), 10), 30);
        // The cursor comes first where a window has no room for both.
        assert_eq!(filled(&rows, &all, 1, (1, 1), 1), 1);
        assert_eq!(filled(&rows, &all, 38, (38, 38), 1), 38);
        // Fewer than fit, and none.
        assert_eq!(filled(&rows, &all[..5], 3, (4, 4), 10), 0);
        assert_eq!(filled(&rows, &[], 3, (0, 0), 10), 0);
    }

    /// The offset only moves when the cursor would otherwise leave the rows
    /// drawn -- for the sidebar now, as well as for the list.
    #[test]
    fn scrolling_follows_the_cursor_and_no_further() {
        assert_eq!(scrolled(0, 3, 10), 0);
        assert_eq!(scrolled(0, 10, 10), 1);
        assert_eq!(scrolled(5, 2, 10), 2);
        assert_eq!(scrolled(5, 9, 0), 5);
    }

    /// Sent somewhere, the cursor is drawn with rows after it, in every window
    /// and wherever the list was scrolled to.
    #[test]
    fn a_jump_leaves_room_under_the_row() {
        assert_eq!(landed(0, 30, 21, 100), 28);
        assert_eq!(landed(60, 30, 21, 100), 28);
        // In view, so nothing moves.
        assert_eq!(landed(20, 40, 21, 100), 20);
        // No rows are left empty at the end, nor after the list got shorter.
        assert_eq!(landed(0, 97, 21, 100), 79);
        assert_eq!(landed(50, 45, 21, 55), 34);
        assert_eq!(landed(50, 0, 21, 0), 0);
        for height in 1..6 {
            for len in 1..12 {
                for (top, sel) in (0..12).flat_map(|t| (0..len).map(move |s| (t, s))) {
                    let at = landed(top, sel, height, len);
                    let seen = (at..at + height).contains(&sel);
                    assert!(seen, "row {sel} of {len} from {at}, {height} high");
                }
            }
        }
    }

    /// A plain screen with a one-line footer must get the geometry it had
    /// before any of this was variable -- `font` and `dots` are that screen,
    /// and the numbers here are the ones the loop used to hard-code.
    #[test]
    fn a_plain_screen_keeps_the_layout_it_always_had() {
        let g = layout(48, false, 1);
        assert_eq!(g.header_h, 1);
        assert_eq!(g.footer_h, 1);
        assert_eq!(g.list_h, 45); // the old `rows - 3`
    }

    /// A strip costs one row, and only a screen that has one pays for it.
    #[test]
    fn a_tab_strip_costs_exactly_one_row() {
        assert_eq!(layout(48, true, 1).header_h, 2);
        assert_eq!(layout(48, true, 1).list_h, 44);
    }

    /// The bug this helper exists for. A multi-line footer used to be printed
    /// as one string at `rows - 1`, so its newlines scrolled the alternate
    /// screen once per frame; the visible symptom was the pane's divider
    /// column turning up on the title row. Now the rows are RESERVED.
    #[test]
    fn a_multi_line_footer_takes_rows_from_the_list_instead_of_scrolling() {
        assert_eq!(footer_lines("one line"), 1);
        assert_eq!(footer_lines("first\nsecond"), 2);
        // An empty footer is still one row, not zero.
        assert_eq!(footer_lines(""), 1);
        let g = layout(48, false, 2);
        assert_eq!(g.footer_h, 2);
        assert_eq!(g.list_h, 44);
        // Header, list, slack and footer account for every row.
        assert_eq!(g.header_h as usize + g.list_h + 1 + g.footer_h as usize, 48);
    }

    /// A terminal too short for the chrome must still leave a usable row
    /// rather than wrapping to zero and drawing nothing.
    /// Where the title was, a header to each column costs nothing. Under a tab
    /// strip there is no such line, and the list gives one up.
    #[test]
    fn headers_take_a_row_only_under_tabs() {
        let plain = layout(48, false, 1).headed(48, false);
        assert_eq!((plain.header_h, plain.list_h, plain.head), (1, 45, Some(0)));
        let tabbed = layout(48, true, 1).headed(48, true);
        assert_eq!(
            (tabbed.header_h, tabbed.list_h, tabbed.head),
            (3, 43, Some(2))
        );
        assert_eq!(layout(48, true, 1).head, None);
    }

    /// A line under flat headers is one row of every column, and only where
    /// there are headers for it to be under.
    #[test]
    fn a_line_under_the_headers_costs_a_row() {
        let ruled = layout(48, false, 1).headed(48, false).ruled();
        assert_eq!(
            (ruled.header_h, ruled.list_h, ruled.head, ruled.rule),
            (2, 44, Some(0), Some(1))
        );
        assert_eq!(ruled.card, None);
        let list = seat(Column::List, (0, 80), &ruled, 48);
        assert_eq!((list.inner.y, list.inner.h), (2, 44));
        let bare = layout(48, false, 1).ruled();
        assert_eq!((bare.header_h, bare.list_h, bare.rule), (1, 45, None));
    }

    /// Every column that a three-column screen 24 cells wide on its left has
    /// room for in the window, where it is, on a flat screen with headers or a
    /// `framed` one.
    fn seated(cols: u16, rows: u16, tabbed: bool, framed: bool) -> Vec<(Column, Seat)> {
        let split = Split::SidebarListPane;
        let card = if framed { CARD } else { 0 };
        let columns = Columns::of(&split, cols, 24, 0, false, false, card);
        let geo = layout(rows, tabbed, 1);
        let geo = match framed {
            true => geo.framed(rows, tabbed),
            false => geo.headed(rows, tabbed),
        };
        let spans = spans(columns, &split, cols, framed);
        let seats = COLUMNS.iter().zip(spans);
        seats
            .filter_map(|(&column, span)| Some((column, seat(column, span?, &geo, rows))))
            .collect()
    }

    /// Everything drawn in a column is given its cells by `seat`, so this is
    /// all that keeps a row or a pane's picture off a border.
    #[test]
    fn a_card_is_its_column_with_the_border_inside_it() {
        let cards = seated(140, 40, false, true);
        assert_eq!(cards.len(), 3);
        // Side by side across the whole window, a cell between two.
        assert_eq!(cards[0].1.outer.x, 0);
        for pair in cards.windows(2) {
            let (left, right) = (pair[0].1.outer, pair[1].1.outer);
            assert_eq!(left.x + left.w + GAP, right.x);
        }
        let last = cards[2].1.outer;
        assert_eq!(last.x + last.w, 140);
        for (column, Seat { outer, inner }) in &cards {
            // From the first row to the one over the footer.
            assert_eq!((outer.y, outer.h), (0, 39), "{column:?}");
            assert_eq!((inner.x, inner.w), (outer.x + 1, outer.w - 2));
            // Under the border the header is a row, and its line another.
            assert_eq!((inner.y, inner.h), (3, 35));
        }
        // Under a strip the cards start below its rule.
        for (_, Seat { outer, inner }) in seated(140, 40, true, true) {
            assert_eq!((outer.y, outer.h), (2, 37));
            assert_eq!((inner.y, inner.h), (5, 33));
        }
    }

    /// A flat column is all its own, and a pane has the row a list leaves
    /// blank over the footer.
    #[test]
    fn a_flat_column_has_no_border_to_keep_off() {
        let flat = seated(140, 40, false, false);
        assert_eq!(flat.len(), 3);
        for (column, Seat { outer, inner }) in &flat {
            assert_eq!(outer, inner);
            let rows = if *column == Column::Pane { 38 } else { 37 };
            assert_eq!((inner.y, inner.h), (1, rows), "{column:?}");
        }
        let tabbed = seated(140, 40, true, false);
        assert_eq!((tabbed[1].1.inner.y, tabbed[1].1.inner.h), (3, 35));
        // The only pane on the screen keeps off the window's edge, and a card
        // is at it.
        let split = Split::ListPane;
        let alone = |framed| spans(Columns::Right, &split, 60, framed)[2];
        assert_eq!((alone(false), alone(true)), (Some((1, 60)), Some((0, 60))));
    }

    /// What the cards cost, measured: the cells and rows that are a column's
    /// own in three windows, flat and framed.
    #[test]
    fn what_a_card_costs() {
        use Column::{List, Pane, Sidebar};
        let own = |cols, rows, framed| -> Vec<(Column, u16, u16)> {
            let seats = seated(cols, rows, false, framed);
            let own = seats.iter().map(|(c, s)| (*c, s.inner.w, s.inner.h));
            own.collect()
        };
        // Three cards in a wide window: three cells of the list and of the
        // pane, and two rows for the header and its line.
        assert_eq!(
            own(140, 40, false),
            [(Sidebar, 24, 37), (List, 71, 37), (Pane, 43, 38)]
        );
        assert_eq!(
            own(140, 40, true),
            [(Sidebar, 24, 35), (List, 68, 35), (Pane, 40, 35)]
        );
        // A window that holds three flat columns and not three cards gives up
        // the sidebar.
        assert_eq!(
            own(100, 30, false),
            [(Sidebar, 24, 27), (List, 42, 27), (Pane, 32, 28)]
        );
        assert_eq!(own(100, 30, true), [(List, 59, 25), (Pane, 36, 25)]);
        // And one that holds two flat columns has one card across it.
        assert_eq!(own(80, 24, false), [(List, 47, 21), (Pane, 32, 22)]);
        assert_eq!(own(80, 24, true), [(List, 78, 19)]);
    }

    /// A window with no room for a card is not one anybody reads, and it must
    /// not be one that stops the program.
    #[test]
    fn a_card_with_no_room_is_not_drawn() {
        for (rows, cols) in [(1, 1), (2, 2), (3, 40), (24, 1)] {
            let geo = layout(rows, true, 1).framed(rows, true);
            let Seat { outer, inner } = seat(Column::List, (0, cols), &geo, rows);
            assert!(inner.w <= outer.w && inner.h >= 1);
            let mut out = Vec::new();
            draw_card(&mut out, outer, 240, None, None).unwrap();
            assert_eq!(out.is_empty(), outer.w < 2 || outer.h < 2, "{rows}x{cols}");
        }
    }

    #[test]
    fn a_card_is_drawn_corner_to_corner() {
        let outer = Rect {
            x: 2,
            y: 1,
            w: 4,
            h: 4,
        };
        let drawn = |fill, keep| {
            let mut out = Vec::new();
            draw_card(&mut out, outer, 211, fill, keep).unwrap();
            String::from_utf8(out).unwrap()
        };
        let plain = |s: &str| crate::width::unstyled(s).into_owned();
        let outline = drawn(None, None);
        for (at, text) in [
            ("2;3", "\u{256d}\u{2500}\u{2500}\u{256e}"),
            ("3;3", "\u{2502}"),
            ("3;6", "\u{2502}"),
            ("5;3", "\u{2570}\u{2500}\u{2500}\u{256f}"),
        ] {
            let put = format!("\x1b[{at}H");
            let (_, after) = outline.split_once(&put).expect(at);
            assert!(plain(after).starts_with(text), "{at}: {after:?}");
        }
        assert!(!outline.contains("\x1b[48;"), "an outline has no surface");

        // Filled, every row but the ones of a canvas in it.
        let row = "\x1b[48;2;1;2;3m  ";
        let fill = Some([1, 2, 3]);
        assert_eq!(drawn(fill, None).matches(row).count(), 2);
        let canvas = |x| Region {
            x,
            y: 3,
            width: 2,
            height: 1,
        };
        assert_eq!(drawn(fill, Some(canvas(3))).matches(row).count(), 1);
        // One beside the card is no concern of it.
        assert_eq!(drawn(fill, Some(canvas(9))).matches(row).count(), 2);
    }

    /// `│ [ Acme ]` at one end and `[ new ] │` at the other: a stop in a card
    /// has its brackets two cells out like any other, and neither is on a side.
    #[test]
    fn a_header_in_a_card_keeps_off_its_sides() {
        let h = header(&[("Acme", true)], &[("new", true)]);
        // A card 26 cells wide at the window's edge: sides in cells 0 and 25.
        let geo = layout(24, false, 1).framed(24, false);
        let card = seat(Column::Sidebar, (0, 26), &geo, 24);
        let (x0, x1) = head_span(card, true);
        let placed = place(&h, x0, x1, MARGIN);
        let (first, last) = (&placed[0], &placed[1]);
        assert_eq!(first.x - 2, 2, "a cell clear left of the bracket");
        assert_eq!(last.x + last.cells + 1, 23, "and one right of the other");
        // Where a row's label starts, so the name is over the names.
        assert_eq!(first.x, card.inner.x + MARGIN);
        // Under the border, and a line under it.
        assert_eq!((geo.head, geo.rule), (Some(1), Some(2)));
        // A flat header has every cell of its column.
        let flat = seat(Column::Sidebar, (0, 26), &layout(24, false, 1), 24);
        assert_eq!(head_span(flat, false), (0, 26));
    }

    /// A card is lifted off the background and a card in it off the card, in a
    /// dark theme and a light one, and neither as far as a row that is picked.
    #[test]
    fn each_card_is_nearer_than_what_it_is_on() {
        let apart = |a: [u8; 3], b: [u8; 3]| -> u32 {
            let each = a.iter().zip(b);
            each.map(|(&a, b)| u32::from(a.abs_diff(b))).sum()
        };
        let (night, day) = ([0x19, 0x17, 0x24], [0xe0, 0xde, 0xf4]);
        for (fg, bg) in [(day, night), (night, day)] {
            let [card, inner, picked] = [CARDED, RAISED, 9].map(|pct| toward(fg, bg, pct));
            assert!(0 < apart(card, bg) && apart(card, bg) < apart(inner, bg));
            assert!(apart(inner, bg) < apart(picked, bg));
        }
    }

    /// Text that resets its colors in the middle of a row does not open a hole
    /// in the card, and a band in the row is not painted over.
    #[test]
    fn a_reset_in_a_card_goes_back_to_the_card() {
        let row = b"\x1b[1mOne\x1b[0m Two \x1b[mThree\x1b[48;2;9;9;9mpicked\x1b[0m".to_vec();
        assert_eq!(super::laid_on(row.clone(), ""), row);
        assert_eq!(
            String::from_utf8(super::laid_on(row, "<S>")).unwrap(),
            "<S>\x1b[1mOne\x1b[0m<S> Two \x1b[m<S>Three\x1b[48;2;9;9;9mpicked\x1b[0m<S>\x1b[0m"
        );
    }

    fn header(left: &[(&str, bool)], right: &[(&str, bool)]) -> Header {
        let items = |of: &[(&str, bool)]| {
            let item = |&(text, stop): &(&str, bool)| HeaderItem {
                text: text.into(),
                stop,
            };
            of.iter().map(item).collect()
        };
        Header {
            left: items(left),
            right: items(right),
        }
    }

    /// The cells each item is on, and its number if it is a stop.
    fn seats(placed: &[Placed]) -> Vec<(&str, u16, Option<usize>)> {
        placed
            .iter()
            .map(|p| (p.text.as_str(), p.x, p.stop))
            .collect()
    }

    /// A header reads as its column's first row: the text starts where a label
    /// does, and what is at its right ends where a badge does, less the cell a
    /// bracket needs.
    #[test]
    fn a_header_is_laid_out_from_both_edges_of_its_column() {
        let h = header(
            &[("Acme", true), ("12 here", false)],
            &[("find", true), ("new", true)],
        );
        // A column from 10 to 60.
        assert_eq!(
            seats(&place(&h, 10, 60, MARGIN)),
            [
                ("Acme", 13, Some(0)),
                // Three cells from a stop: its bracket, and a space each side.
                ("12 here", 20, None),
                ("find", 48, Some(1)),
                ("new", 55, Some(2)),
            ]
        );
    }

    /// Words are cut to make room and a stop is not: half of one is nothing to
    /// press. What is at the right is kept before what is at the left, and a
    /// stop keeps the number it has in a window with room for them all.
    #[test]
    fn a_narrow_column_keeps_whole_stops_and_cuts_words() {
        let h = header(
            &[("#general", false), ("star", true)],
            &[("find", true), ("close", true)],
        );
        let narrow = place(&h, 0, 24, MARGIN);
        assert_eq!(
            seats(&narrow),
            [
                ("#ge\u{2026}", 3, None),
                ("find", 10, Some(1)),
                ("close", 17, Some(2))
            ]
        );
        // No room for both at the right: the first of them goes.
        let tight = place(&h, 0, 13, MARGIN);
        assert_eq!(seats(&tight), [("close", 6, Some(2))]);
        // With none at all for a stop there is no piece of one: the words
        // have what room there is.
        assert_eq!(seats(&place(&h, 0, 9, MARGIN)), [("#ge\u{2026}", 3, None)]);
    }

    /// `heads[column as usize]` is that column's, which holds while the two
    /// are in one order.
    #[test]
    fn the_columns_are_numbered_as_they_stand() {
        for (i, column) in COLUMNS.into_iter().enumerate() {
            assert_eq!(column as usize, i);
        }
    }

    #[test]
    fn a_tiny_terminal_still_gets_one_row() {
        assert_eq!(layout(3, true, 2).list_h, 1);
        assert_eq!(layout(1, true, 3).list_h, 1);
    }

    /// The three clocks, and which one outranks which. A screen polling a
    /// workflow run asks for seconds; the reticle asks for a frame; an idle
    /// screen asks for nothing and must not be woken for free.
    ///
    /// The third case is the one that matters: `Tick::Wake` is a floor on how
    /// long we may SLEEP, never a ceiling on how often we may draw, or a live
    /// run would make the reticle stutter every time it refreshed.
    #[test]
    fn a_slow_clock_does_not_become_a_frame_loop() {
        assert_eq!(poll_timeout(false, None), Duration::from_secs(3600));
        assert_eq!(
            poll_timeout(false, Some(Duration::from_secs(5))),
            Duration::from_secs(5)
        );
        assert_eq!(poll_timeout(true, Some(Duration::from_secs(5))), FRAME);
        // Asking for zero gets a frame, not a spin.
        assert_eq!(poll_timeout(false, Some(Duration::ZERO)), FRAME);
    }

    fn list() -> Vec<Row> {
        vec![
            Row::leaf("shell"),
            Row::spacer(),
            Row::leaf("nvim.ui"),
            Row::spacer(),
            Row::leaf("claude"),
        ]
    }

    /// The invariant spacers depend on. A cursor that can rest in a blank row
    /// turns a grouping device into a pothole: j would appear to do nothing.
    #[test]
    fn motion_never_lands_on_a_spacer() {
        let rows = list();
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(seek(&rows, &all, 0, 1), 2);
        assert_eq!(seek(&rows, &all, 2, 1), 4);
        assert_eq!(seek(&rows, &all, 4, -1), 2);
        assert_eq!(seek(&rows, &all, 2, -1), 0);
    }

    /// A cursor is never left on a blank row, whoever moved the rows. Up to
    /// the nearest selectable one, which after a group closes is its heading;
    /// down only when there is nothing above.
    #[test]
    fn a_cursor_comes_to_rest_on_something_selectable() {
        let rows = list();
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(settled(&rows, &all, 2), 2);
        assert_eq!(settled(&rows, &all, 1), 0);
        assert_eq!(settled(&rows, &all, 9), 4, "past the end is the end");
        let led = vec![Row::spacer(), Row::leaf("only")];
        assert_eq!(settled(&led, &[0, 1], 0), 1);
        assert_eq!(settled(&[], &[], 3), 0);
    }

    /// At the ends, staying put beats wrapping or landing on a blank.
    #[test]
    fn motion_stops_at_the_ends() {
        let rows = list();
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(seek(&rows, &all, 0, -1), 0);
        assert_eq!(seek(&rows, &all, 4, 1), 4);
    }

    /// A conversation: a day, two messages, a draft, a message of twenty rows,
    /// a row after it and a note no cursor stops on.
    ///
    /// ```text
    ///  0 rule            4 ravi    (2)      8 draft
    ///  1 mika    (1)     5 photo   (2) -    9..=28 long (3)
    ///  2 text    (1)     6 text    (2)     29 after
    ///  3 spacer          7 spacer          30 note -
    /// ```
    fn talk() -> (Vec<Row>, Vec<usize>) {
        let fixed = |label: &str| {
            let mut r = Row::leaf(label);
            r.selectable = false;
            r
        };
        let mut rows = vec![
            Row::rule("Today", 240),
            Row::leaf("mika").block(1),
            Row::leaf("the tide is in").block(1),
            Row::spacer(),
            Row::leaf("ravi").block(2),
            fixed("photo").block(2),
            Row::leaf("low water at six").block(2),
            Row::spacer(),
            Row::leaf("draft"),
        ];
        rows.extend((0..20).map(|i| Row::leaf(format!("long-{i}")).block(3)));
        rows.push(Row::leaf("after"));
        rows.push(fixed("note"));
        let all = (0..rows.len()).collect();
        (rows, all)
    }

    #[test]
    fn a_block_is_the_rows_next_to_each_other_with_its_id() {
        let (rows, all) = talk();
        assert_eq!(item(&rows, &all, 2), (1, 2));
        assert_eq!(item(&rows, &all, 5), (4, 6));
        assert_eq!(item(&rows, &all, 8), (8, 8));
        assert_eq!(item(&rows, &all, 20), (9, 28));
        // The cursor rests on the first row of it that can be picked.
        assert_eq!(rest(&rows, &all, 6), 4);
        assert_eq!(rest(&rows, &all, 28), 9);
        assert_eq!(rest(&rows, &all, 8), 8);
        // A filter can leave the pieces of two blocks side by side.
        assert_eq!(item(&rows, &[2, 4, 6], 1), (1, 2));
        // Nothing listed.
        assert_eq!(item(&rows, &[], 0), (0, 0));
        assert_eq!(rest(&rows, &[], 0), 0);
    }

    #[test]
    fn j_and_k_go_from_item_to_item() {
        let (rows, all) = talk();
        let go = |from, dir| stride(&rows, &all, (from, 0), 30, dir, true).0;
        assert_eq!([go(1, 1), go(4, 1), go(8, 1), go(9, 1)], [4, 8, 9, 29]);
        assert_eq!([go(29, -1), go(9, -1), go(8, -1), go(4, -1)], [9, 8, 4, 1]);
        // Nothing that way.
        assert_eq!(go(1, -1), 1);
        assert_eq!(go(29, 1), 29);
        // Row by row for a screen that asked for that: the picture and the
        // spacers are passed over, as they always were.
        let go = |from, dir| stride(&rows, &all, (from, 0), 30, dir, false).0;
        assert_eq!([go(1, 1), go(2, 1), go(4, 1), go(6, -1)], [2, 4, 6, 4]);
    }

    #[test]
    fn a_block_taller_than_the_window_is_read_before_it_is_left() {
        let (rows, all) = talk();
        let step = |from, dir| stride(&rows, &all, from, 10, dir, true);
        // Come in at from above, it is shown from its first row.
        assert_eq!(step((8, 0), 1), (9, 9));
        // A row at a key, until its last row is the last in the window.
        let mut at = (9, 9);
        for top in 10..=19 {
            at = step(at, 1);
            assert_eq!(at, (9, top));
        }
        assert_eq!(step(at, 1), (29, 19));
        // From below it is shown from its last row, and read upward.
        assert_eq!(step((29, 21), -1), (9, 19));
        let mut at = (9, 19);
        for top in (9..=18).rev() {
            at = step(at, -1);
            assert_eq!(at, (9, top));
        }
        assert_eq!(step(at, -1), (8, 9));
        // Row by row, nothing scrolls but for the cursor.
        assert_eq!(stride(&rows, &all, (9, 9), 10, 1, false), (10, 9));
    }

    /// With no item to go on to there may still be rows: a day's name over the
    /// first message, a note under the last.
    #[test]
    fn a_tall_block_at_an_end_scrolls_to_the_end_of_the_list() {
        let (mut rows, _) = talk();
        rows.truncate(29);
        rows.push(Row::spacer());
        rows.push(Row::spacer());
        let all: Vec<usize> = (0..rows.len()).collect();
        // The last of it is in view at 19, and the list ends at 21.
        assert_eq!(stride(&rows, &all, (9, 19), 10, 1, true), (9, 20));
        assert_eq!(stride(&rows, &all, (9, 20), 10, 1, true), (9, 21));
        assert_eq!(stride(&rows, &all, (9, 21), 10, 1, true), (9, 21));
        assert_eq!(kept(&rows, &all, 21, (9, 28), 10), 21);
        // And the first: a rule and then one long message.
        let mut rows = vec![Row::rule("Today", 240)];
        rows.extend((0..20).map(|i| Row::leaf(format!("long-{i}")).block(3)));
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(stride(&rows, &all, (1, 1), 10, -1, true), (1, 0));
        // Which is what `k` reads as the door to the tabs.
        assert_eq!(stride(&rows, &all, (1, 0), 10, -1, true), (1, 0));
        assert_eq!(kept(&rows, &all, 0, (1, 20), 10), 0);
    }

    #[test]
    fn a_block_is_kept_in_view_whole() {
        let (rows, all) = talk();
        // Its last row comes in from under the window, its first from over it.
        assert_eq!(kept(&rows, &all, 0, (4, 6), 5), 2);
        assert_eq!(kept(&rows, &all, 6, (4, 6), 5), 4);
        assert_eq!(kept(&rows, &all, 3, (4, 6), 5), 3);
        // Too tall for that, the window stays on it.
        assert_eq!(kept(&rows, &all, 0, (9, 28), 10), 9);
        assert_eq!(kept(&rows, &all, 14, (9, 28), 10), 14);
        assert_eq!(kept(&rows, &all, 21, (9, 28), 10), 19);
        // One row is followed as it always was.
        for (top, sel, height) in [(0, 3, 10), (0, 10, 10), (5, 2, 10), (4, 30, 1), (3, 1, 0)] {
            assert_eq!(
                kept(&rows, &all, top, (sel, sel), height),
                scrolled(top, sel, height)
            );
        }
        // A note under the last message is shown with it.
        let last = &all[..8];
        assert_eq!(filled(&rows, last, 0, (4, 6), 5), 3);
        assert_eq!(kept(&rows, last, 3, (4, 6), 5), 3);
    }

    #[test]
    fn the_four_jumps_rest_where_a_step_does() {
        let (rows, all) = talk();
        let go = |from, action| leap(&rows, &all, from, 10, action, true);
        // Half a window on is the middle of the second message.
        assert_eq!(go((1, 0), Action::PageDown), (4, 0));
        assert_eq!(go((8, 0), Action::PageUp), (4, 0));
        // In a window of four it is still the second message from its first
        // row, and a page that went nowhere would be a dead key.
        assert_eq!(leap(&rows, &all, (4, 4), 4, Action::PageDown, true), (8, 4));
        // A page scrolls a block too tall for the window, as far as its end.
        assert_eq!(go((9, 9), Action::PageDown), (9, 14));
        assert_eq!(go((9, 14), Action::PageDown), (9, 19));
        assert_eq!(go((9, 19), Action::PageDown), (29, 19));
        assert_eq!(go((9, 12), Action::PageUp), (9, 9));
        // The ends of the list, where the cursor's own row is not enough to
        // say which end of a block to show.
        assert_eq!(go((29, 21), Action::Top), (1, 0));
        let short = &all[..29];
        assert_eq!(
            leap(&rows, short, (1, 0), 10, Action::Bottom, true),
            (9, 19)
        );
        // Unasked for, a jump is the old jump.
        for action in [
            Action::Top,
            Action::Bottom,
            Action::PageDown,
            Action::PageUp,
        ] {
            assert_eq!(
                leap(&rows, &all, (9, 9), 10, action, false),
                (jump(&rows, &all, 9, action, 5), 9)
            );
        }
    }

    /// A screen that marks no block gets what it always got, whatever
    /// `block_step` answers: that is the default, and every screen has it.
    #[test]
    fn a_list_without_blocks_moves_as_it_always_did() {
        let mut rows: Vec<Row> = (0..40).map(|i| Row::leaf(format!("row-{i}"))).collect();
        for i in [0, 7, 8, 39] {
            rows[i].selectable = false;
        }
        let all: Vec<usize> = (0..40).collect();
        for sel in 0..40 {
            for top in [0, 5, 30] {
                for dir in [1, -1] {
                    assert_eq!(
                        stride(&rows, &all, (sel, top), 10, dir, true),
                        (seek(&rows, &all, sel, dir), top)
                    );
                }
                for action in [
                    Action::Top,
                    Action::Bottom,
                    Action::PageDown,
                    Action::PageUp,
                ] {
                    assert_eq!(
                        leap(&rows, &all, (sel, top), 10, action, true),
                        (jump(&rows, &all, sel, action, 5), top)
                    );
                }
                assert_eq!(rest(&rows, &all, sel), sel);
                assert_eq!(item(&rows, &all, sel), (sel, sel));
            }
        }
    }

    /// The bar is on every row of the block under the cursor, the picture
    /// included, and the brackets on none of them.
    #[test]
    fn a_block_under_the_cursor_wears_a_bar_and_no_brackets() {
        let (rows, all) = talk();
        let reticle = Reticle::new(4);
        let draw = |keys: bool, stepping: bool, sel: usize| {
            let view = View {
                x0: 0,
                left: 60,
                top: 0,
                sel,
                reticle: keys.then_some(&reticle),
                pictures: false,
                popup: None,
                lifts: &[],
                marks: 4,
                wide: false,
                stepping,
                surface: "",
            };
            let mut out = Vec::new();
            let mut painted = super::Painted::new();
            draw_rows(&mut out, &rows, &all, &view, 0, 9, &mut painted).unwrap();
            String::from_utf8(out).unwrap()
        };
        // Where each bar was put: the row, counted from one as the escape does.
        let bars = |drawn: &str, color: u8| -> Vec<usize> {
            let bar = fg(color, '\u{2503}');
            (1..=9)
                .filter(|y| drawn.contains(&format!("\x1b[{y};2H{bar}")))
                .collect()
        };
        let banded = |drawn: &str| drawn.contains("\x1b[48;2;");

        let drawn = draw(true, true, 4);
        assert_eq!(bars(&drawn, BAR_KEYS), [5, 6, 7]);
        assert!(!drawn.contains(&fg(211, '[')), "brackets on a block");
        assert!(!banded(&drawn), "the bar is the mark, not a band");

        // Without the keys it is still marked, in grey.
        let drawn = draw(false, true, 4);
        assert_eq!(bars(&drawn, BAR), [5, 6, 7]);
        assert!(bars(&drawn, BAR_KEYS).is_empty());

        // Row by row, the cursor's own row keeps its band under the bar.
        let drawn = draw(true, false, 6);
        assert_eq!(bars(&drawn, BAR_KEYS), [5, 6, 7]);
        assert!(banded(&drawn));
        assert!(!drawn.contains(&fg(211, '[')));

        // A row that is no block's is drawn as it always was.
        let drawn = draw(true, true, 8);
        assert!(bars(&drawn, BAR_KEYS).is_empty() && bars(&drawn, BAR).is_empty());
        assert!(banded(&drawn));
    }

    /// G aims at the last row, which is not necessarily a selectable one.
    #[test]
    fn ends_seek_backwards_to_something_selectable() {
        let mut rows = list();
        rows.push(Row::spacer());
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(first_selectable(&rows, &all, rows.len() - 1, -1), 4);
        assert_eq!(first_selectable(&rows, &all, 1, 1), 2);
    }

    /// While `/` filter or a text field is open, `-` types `-` rather than
    /// going back — so the footer must omit the back/quit hint while editing.
    #[test]
    fn editing_footer_omits_q_quit_and_q_back() {
        let mut out = Vec::new();
        super::draw_footer(&mut out, "filter: em\u{2588}  enter keep", 80, 24, 1, &[]).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("filter: em"));
        assert!(!s.contains("ctrl-c quit"), "unexpected quit hint: {s:?}");
        assert!(!s.contains("- back"), "unexpected back hint: {s:?}");

        let mut out = Vec::new();
        let keys = |depth| -> Vec<String> {
            let resize = Some(vec![FooterItem::new("<", "collapse")]);
            let keys = super::framework_keys(depth > 1, None, resize, depth);
            keys.iter().map(|k| crate::footer::said(k)).collect()
        };
        super::draw_footer(&mut out, "enter open", 80, 24, 1, &keys(1)).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("ctrl-c quit"), "missing quit hint: {s:?}");
        assert!(!s.contains("- back"), "root should not say back: {s:?}");
        assert!(!s.contains("/ filter"), "a filter is on already: {s:?}");

        let mut out = Vec::new();
        super::draw_footer(&mut out, "enter open", 80, 24, 1, &keys(2)).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("- back"), "missing back hint: {s:?}");
        assert!(s.contains("/ filter"), "missing filter hint: {s:?}");
        assert!(s.contains("< collapse"), "missing resize hint: {s:?}");
        assert!(s.contains("ctrl-c quit"), "missing quit hint: {s:?}");

        // One that does not fit is left out, and not cut in two.
        let mut out = Vec::new();
        super::draw_footer(&mut out, "enter open", 48, 24, 1, &keys(2)).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("- back") && !s.contains("ctrl"), "{s:?}");
        assert!(!s.contains('\u{2026}'), "{s:?}");
    }

    /// A screen that names no items has the footer it always had, to the byte:
    /// the framework's keys are items now, and are said as the strings they were.
    #[test]
    fn a_footer_of_one_string_is_drawn_as_it_was() {
        let said = |focus, widens, at| {
            crate::footer::said(&super::region_keys(focus, widens, at).unwrap())
        };
        assert_eq!(
            said(Focus::Sidebar, false, None),
            "j/k move \u{b7} enter pick \u{b7} l to the list \u{b7} k for the tabs"
        );
        assert_eq!(
            said(Focus::Tabs, false, None),
            "h/l pick a tab \u{b7} j into it \u{b7} enter takes you there"
        );
        assert_eq!(
            said(Focus::Pane, true, Some((3, 40))),
            "j/k scroll \u{b7} ctrl-d/u page \u{b7} h back to the list \u{b7} enter full width \u{b7} line 3 of 40"
        );
        assert_eq!(
            said(Focus::Pane, false, None),
            "j/k scroll \u{b7} ctrl-d/u page \u{b7} h back to the list"
        );
        assert!(super::region_keys(Focus::List, true, None).is_none());

        let copy = Some(FooterItem::new("y", "copy"));
        let resize = Some(vec![
            FooterItem::new("<", "collapse"),
            FooterItem::new(">", "expand"),
        ]);
        let keys: Vec<String> = super::framework_keys(true, copy, resize, 2)
            .iter()
            .map(|k| crate::footer::said(k))
            .collect();
        assert_eq!(
            keys,
            [
                "/ filter",
                "y copy",
                "< collapse \u{b7} > expand",
                "- back",
                "ctrl-c quit"
            ]
        );

        let mut out = Vec::new();
        super::draw_footer(&mut out, "enter open", 80, 24, 1, &keys[3..]).unwrap();
        let drawn = format!(
            "\x1b[24;1H{}\x1b[24;2H\x1b[38;5;244menter open \u{b7} - back \u{b7} ctrl-c quit\x1b[0m",
            " ".repeat(80)
        );
        assert_eq!(String::from_utf8(out).unwrap(), drawn);
    }

    /// A key of the framework's is told from its label as a key of the screen's
    /// is, on a screen that names its keys.
    #[test]
    fn the_frameworks_keys_are_drawn_as_the_screens_are() {
        let lines = [vec![FooterItem::new("enter", "open")]];
        let keys = super::framework_keys(false, None, None, 1);
        let lines = crate::footer::alone(&lines, &keys, 78, super::FooterKeys::Cut);
        let mut out = Vec::new();
        crate::footer::draw(&mut out, &lines, 23, 80, 1, true).unwrap();
        let drawn = String::from_utf8(out).unwrap();
        // The escapes a word is drawn with: every piece starts from a reset.
        let style = |word: &str| -> String {
            let (before, _) = drawn.split_once(word).expect(word);
            before[before.rfind("\x1b[0m").expect("a reset")..].to_string()
        };
        assert_eq!(style("enter"), style("ctrl-c"), "{drawn:?}");
        assert_eq!(style("open"), style("quit"), "{drawn:?}");
        assert_ne!(style("enter"), style("open"), "{drawn:?}");
    }

    /// Black where the screen is dark, and a little darker than the screen
    /// where it is light.
    #[test]
    fn the_sunk_surface_is_under_the_background() {
        let lit = |c: [u8; 3]| c.iter().map(|&v| u32::from(v)).sum::<u32>();
        let (night, day) = ([0x1a, 0x1b, 0x26], [0xe0, 0xde, 0xf4]);
        assert_eq!(shade(day, night), [0; 3]);
        let light = shade(night, day);
        assert!(
            lit(light) < lit(day) && lit(day) - lit(light) < 60,
            "{light:?}"
        );
        assert_eq!(shade([255; 3], [0; 3]), [0; 3], "nothing is under black");
    }

    /// A label as long as a repository's took the whole strip at 60 columns, and
    /// what was left was `……`.
    #[test]
    fn a_long_label_is_cut_before_the_tab_you_are_on() {
        let names = ["About", "Branches", "Pull Requests", "Actions", "Settings"];
        for pinned in [0, 1] {
            for active in 0..names.len() {
                let tabs = crate::screen::Tabs {
                    label: Some("sam-dev/lighthouse-keeper".into()),
                    names: names.map(String::from).to_vec(),
                    active,
                    pinned,
                };
                for cols in 40..=120 {
                    let strip = super::tab_strip(&tabs, cols, false);
                    let at = format!("{active} of {pinned} pinned at {cols}: {strip:?}");
                    assert!(strip.contains(&format!(" {} ", names[active])), "{at}");
                    assert!(crate::width::width(&strip) <= cols as usize, "{at}");
                }
                let wide = super::tab_strip(&tabs, 120, false);
                assert!(wide.contains("sam-dev/lighthouse-keeper"), "{wide:?}");
            }
        }
    }

    /// A right-pinned tab lands flush against the right edge (1-cell margin)
    /// regardless of how many tabs sit on the left, and survives narrow
    /// truncation of the left group.
    #[test]
    fn pinned_tab_aligns_to_right_edge_and_survives_narrow_width() {
        let tabs = crate::screen::Tabs {
            label: Some("repo".into()),
            names: vec![
                "About".into(),
                "Branches".into(),
                "Pull Requests".into(),
                "Actions".into(),
                "Settings".into(),
            ],
            active: 1,
            pinned: 1,
        };
        let wide = super::tab_strip(&tabs, 100, false);
        assert_eq!(crate::width::width(&wide), 99, "1-cell right margin");
        assert!(wide.ends_with("Settings\x1b[0m"), "{wide:?}");

        // Whichever tab is active is on the strip, at any width with room for
        // it beside the pinned one.
        for active in 0..tabs.names.len() {
            let tabs = crate::screen::Tabs {
                label: tabs.label.clone(),
                names: tabs.names.clone(),
                active,
                pinned: 1,
            };
            for cols in 42..=100 {
                let strip = super::tab_strip(&tabs, cols, false);
                assert!(
                    strip.contains(&format!(" {} ", tabs.names[active])),
                    "{active} at {cols}: {strip:?}"
                );
                assert!(crate::width::width(&strip) <= cols as usize, "{strip:?}");
            }
        }

        // Narrow: left side truncates with `…`, pinned Settings still fits.
        let narrow = super::tab_strip(&tabs, 48, false);
        assert!(narrow.contains('\u{2026}'), "expected ellipsis: {narrow:?}");
        assert!(
            narrow.contains("Settings"),
            "pinned tab dropped: {narrow:?}"
        );
        assert!(
            crate::width::width(&narrow) <= 48,
            "overflowed 48 cols: {}",
            crate::width::width(&narrow)
        );
    }
}
