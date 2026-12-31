//! A screen that is several screens: the tab strip's other half.
//!
//! `Tabs` says what to DRAW. This is what makes the tabs work, and it is a
//! composition rather than a feature: a `Host` owns one `Screen` per tab and
//! forwards every call to the active one. So a screen does not have to know it
//! has become a tab -- `github`'s Actions screen was written before tabs
//! existed and is a tab now with no change to it at all.
//!
//! ## Why peers and not a stack
//!
//! Six things about one repo are not six levels deep. Modelling them as a stack
//! means popping to a hub to get from Issues to PRs, which is two keystrokes to
//! express "sideways" -- and the hub exists only to be passed through. Tabs are
//! the honest shape for siblings: `k` off the top row reaches the strip and
//! `h`/`l` move along it.
//!
//! The stack is still there and still means what it did: `Flow::Push` from
//! inside a tab opens a screen over the WHOLE host, and `q` comes back to the
//! tab you left. Depth is for drilling in; tabs are for moving along.
//!
//! ## What it has to remember
//!
//! Each tab's cursor. Switching tabs replaces every row, so `app` cannot carry
//! the selection across -- clamping a 40-row position into a 3-row tab would
//! land somewhere arbitrary. The host records where you were in each tab as you
//! leave it and answers `initial_sel` with it on the way back, which is the
//! mechanism `Flow::Retarget` exists to trigger. `app` never learns what a tab
//! is.

use crate::canvas::Canvas;
use crate::command::CommandLine;
use crate::nav::Action;
use crate::screen::{
    Chrome, Column, Dock, DockEdit, DockEvent, Flow, FooterItem, Header, Offers, Pane, Row, Screen,
    Split, Tabs, Tick,
};

pub struct Host {
    label: Option<String>,
    names: Vec<String>,
    screens: Vec<Box<dyn Screen>>,
    active: usize,
    /// Where the cursor was in each tab, by tab index. `None` until the tab
    /// has been looked at -- which is not the same as "row 0": a tab left on
    /// its first row must come back to its first row, not to wherever it
    /// would have opened.
    marks: Vec<Option<usize>>,
    /// Number of trailing tabs pinned to the far right edge of the tab strip.
    pinned: usize,
    /// The keys start on the strip (`Screen::opens_on_tabs`).
    on_strip: bool,
}

impl Host {
    /// `tabs` is (name, screen) in display order; at least one is required.
    pub fn new(label: Option<String>, tabs: Vec<(String, Box<dyn Screen>)>) -> Self {
        let (names, screens): (Vec<String>, Vec<Box<dyn Screen>>) = tabs.into_iter().unzip();
        let marks = vec![None; screens.len()];
        Self {
            label,
            names,
            screens,
            active: 0,
            marks,
            pinned: 0,
            on_strip: false,
        }
    }

    /// Pin the last tab flush against the right edge of the strip.
    ///
    /// Keeps a contextual tab like Settings in the same physical spot across
    /// screens with different numbers of tabs, while still participating in
    /// `h`/`l` navigation on the strip.
    pub fn pin_last(mut self) -> Self {
        if self.screens.len() >= 2 {
            self.pinned = 1;
        }
        self
    }

    /// Open on a particular tab rather than the first.
    ///
    /// How `github` inside a repo arrives: the user level opens showing its
    /// repo list with that repo selected, not showing the account page.
    pub fn opening_on(mut self, tab: usize) -> Self {
        if tab < self.screens.len() {
            self.active = tab;
        }
        self
    }

    /// Open with the keys on the strip rather than in the tab's list.
    ///
    /// For a level somebody comes to for one of its tabs, and not always the
    /// same one: the first key is then the tab, with no `k` to get to it.
    pub fn opening_on_strip(mut self) -> Self {
        self.on_strip = true;
        self
    }

    /// The index of a tab by name, for callers that would rather not count.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    fn current(&mut self) -> &mut dyn Screen {
        self.screens[self.active].as_mut()
    }

    /// `current`, for the methods that only read.
    fn active(&self) -> &dyn Screen {
        self.screens[self.active].as_ref()
    }

    /// Pass on what the active tab answered.
    ///
    /// A tab that answers `Flow::Retarget` is saying where ITS cursor belongs
    /// now -- a group it just closed, a row it just moved. The mark kept for it
    /// is where the cursor WAS, and `initial_sel` prefers a mark, so without
    /// dropping it here a hosted screen asked `app` to move the cursor and got
    /// the old position handed straight back. The same screen pushed rather
    /// than hosted worked, which is how it went unnoticed.
    fn answer_of_tab(&mut self, flow: Flow) -> Flow {
        if matches!(flow, Flow::Retarget) {
            self.marks[self.active] = None;
        }
        flow
    }

    fn step(&mut self, by: isize) -> Flow {
        if self.screens.len() < 2 {
            return Flow::Continue;
        }
        let n = self.screens.len() as isize;
        // Wraps. A strip is a ring in every other tabbed thing on the machine,
        // and stopping at the ends makes the last tab awkward to reach.
        self.active = (self.active as isize + by).rem_euclid(n) as usize;
        Flow::Retarget
    }
}

impl Screen for Host {
    fn title(&self) -> String {
        // Only reached if something draws a host without its strip; the strip
        // carries the label otherwise.
        self.label.clone().unwrap_or_default()
    }
    fn title_end(&self) -> String {
        self.active().title_end()
    }
    fn status(&self, cols: u16) -> String {
        self.active().status(cols)
    }

    fn tabs(&self) -> Option<Tabs> {
        Some(Tabs {
            label: self.label.clone(),
            names: self.names.clone(),
            active: self.active,
            pinned: self.pinned,
        })
    }

    fn rows(&mut self) -> Vec<Row> {
        self.current().rows()
    }

    /// Forwarded, because the LAYOUT belongs to the tab rather than to the
    /// strip above it -- a repo's Branches table wants the full width and its
    /// Actions list wants a pane, and they are siblings. Forgetting this made
    /// `Split::Full` silently do nothing: the host answered for the default and
    /// the table's badges, packed into a 52-column sidebar, truncated every
    /// branch name to nothing.
    fn split(&self) -> Split {
        self.active().split()
    }

    /// Forwarded for the same reason `split` is, and forgotten for the same
    /// reason too: a host answering the default made `Split::Sidebar` draw an
    /// empty left column. Anything a screen can say about ITSELF has to come
    /// from the active tab -- `host::tests::everything_comes_from_the_active_tab`
    /// is the test that now covers all of them at once.
    fn sidebar(&mut self) -> Vec<Row> {
        self.current().sidebar()
    }

    fn folds(&mut self) -> Vec<&mut bool> {
        self.current().folds()
    }

    fn searched(&mut self, on: bool, keep: Option<usize>) -> bool {
        self.current().searched(on, keep)
    }

    fn narrowed(&mut self, left: Option<&[usize]>) -> bool {
        self.current().narrowed(left)
    }

    fn sidebar_filter(&self) -> bool {
        self.active().sidebar_filter()
    }

    fn sidebar_searched(&mut self, on: bool, keep: Option<usize>) {
        self.current().sidebar_searched(on, keep);
    }

    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        let flow = self.current().on_sidebar(action, sel);
        self.answer_of_tab(flow)
    }

    fn on_pane(&mut self, action: Action, sel: usize) -> Flow {
        let flow = self.current().on_pane(action, sel);
        self.answer_of_tab(flow)
    }

    /// The THIRD forward forgotten here, and the one that proved the pattern
    /// is the trait's rather than anyone's memory: a hosted screen returning
    /// `Flow::Ask` got its field, the field took the text, and the answer went
    /// to this default and vanished. It presented as a question that silently
    /// did nothing -- `github`'s Secrets tab asking for a name and never
    /// setting a secret.
    ///
    /// So the rule is in `Screen`'s own documentation now: a method with a
    /// default body is a method `Host` has to forward, and the test below
    /// covers every one of them rather than the one that just broke.
    fn answered(&mut self, text: Option<String>) -> Flow {
        let flow = self.current().answered(text);
        self.answer_of_tab(flow)
    }

    fn chosen(&mut self, item: Option<usize>) -> Flow {
        let flow = self.current().chosen(item);
        self.answer_of_tab(flow)
    }

    fn tile(&self, item: usize) -> String {
        self.active().tile(item)
    }

    fn footer(&self) -> String {
        let child = self.active().footer();
        if self.screens.len() < 2 {
            return child;
        }
        // How to REACH the strip, since there is no key that jumps to it --
        // `k` off the top row is the whole mechanism, and a screen whose first
        // row is where you start needs telling once.
        if child.is_empty() {
            "k for the tabs".into()
        } else {
            format!("{child}\nk at the top row reaches the tabs")
        }
    }

    /// The tab's own, with the way to the strip said after them as `footer`
    /// says it. A tab that names no items is left to `footer`.
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        let mut items = self.active().footer_items()?;
        if self.screens.len() >= 2 {
            let label = match items.is_empty() {
                true => "for the tabs",
                false => "at the top row reaches the tabs",
            };
            items.push(FooterItem::new("k", label));
        }
        Some(items)
    }

    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.current().pane(sel, cols, rows)
    }

    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.current().canvas()
    }

    fn tick(&mut self) -> Tick {
        // Only the ACTIVE tab ticks. A background tab polling a workflow run
        // you are not looking at is exactly the cost the two-clock design went
        // to trouble to avoid.
        let tick = self.current().tick();
        // The same as `answer_of_tab`, for a tab that moved itself.
        if matches!(tick, Tick::Retarget) {
            self.marks[self.active] = None;
        }
        tick
    }

    fn focus(&mut self, sel: usize) {
        self.marks[self.active] = Some(sel);
        self.current().focus(sel);
    }

    fn initial_sel(&self) -> usize {
        // The remembered position if there is one, else let the tab answer for
        // itself -- which is how a freshly built tab still opens on the row it
        // wants (github's repo list on the repo you are standing in).
        self.marks[self.active].unwrap_or_else(|| self.active().initial_sel())
    }

    fn initial_side_sel(&self) -> Option<usize> {
        self.active().initial_side_sel()
    }

    /// The one answer that is not the active tab's: the strip is the host's.
    fn opens_on_tabs(&self) -> bool {
        self.on_strip
    }

    fn command(&self) -> Option<CommandLine> {
        self.active().command()
    }

    fn header(&self, column: Column) -> Option<Header> {
        self.active().header(column)
    }

    fn on_header(&mut self, column: Column, stop: usize, action: Action) -> Flow {
        let flow = self.current().on_header(column, stop, action);
        self.answer_of_tab(flow)
    }

    fn dock(&self, column: Column) -> Option<Dock> {
        self.active().dock(column)
    }

    fn on_dock(&mut self, column: Column, event: DockEvent) -> Flow {
        let flow = self.current().on_dock(column, event);
        self.answer_of_tab(flow)
    }

    fn footer_strip(&self) -> bool {
        self.active().footer_strip()
    }

    fn dock_edit(&mut self, column: Column) -> Option<DockEdit> {
        self.current().dock_edit(column)
    }

    fn offers(&self, column: Column, before: &str) -> Option<Offers> {
        self.active().offers(column, before)
    }

    fn name(&self) -> &'static str {
        self.active().name()
    }

    fn block_step(&self) -> bool {
        self.active().block_step()
    }

    fn boxes(&self) -> bool {
        self.active().boxes()
    }

    fn pane_stops(&self) -> Vec<usize> {
        self.active().pane_stops()
    }

    fn pane_stop_keys(&self, stop: usize) -> Option<Vec<FooterItem>> {
        self.active().pane_stop_keys(stop)
    }

    fn keys_in(&mut self, column: Option<Column>) {
        self.current().keys_in(column);
    }

    fn pane_bar(&self, stop: usize) -> Option<usize> {
        self.active().pane_bar(stop)
    }

    fn pane_at(&mut self, stop: usize) {
        self.current().pane_at(stop);
    }

    fn menu_at_end(&self) -> Option<u16> {
        self.active().menu_at_end()
    }

    fn wide_cursor(&self) -> bool {
        self.active().wide_cursor()
    }

    fn cursor_drawn(&self) -> bool {
        self.active().cursor_drawn()
    }

    fn on_pane_stop(&mut self, sel: usize, stop: usize, action: Action) -> Flow {
        let flow = self.current().on_pane_stop(sel, stop, action);
        self.answer_of_tab(flow)
    }

    fn chrome(&self) -> Chrome {
        self.active().chrome()
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::NextTab | Action::PrevTab => {
                self.marks[self.active] = Some(sel);
                self.step(if action == Action::NextTab { 1 } else { -1 })
            }
            other => {
                let flow = self.current().on_action(other, sel);
                self.answer_of_tab(flow)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(&'static str, usize);
    impl Screen for Fake {
        fn title(&self) -> String {
            self.0.into()
        }
        fn rows(&mut self) -> Vec<Row> {
            (0..self.1)
                .map(|i| Row::leaf(format!("{}{i}", self.0)))
                .collect()
        }
        fn footer(&self) -> String {
            format!("{} keys", self.0)
        }
        fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
            Pane::default()
        }
        fn on_action(&mut self, _: Action, _: usize) -> Flow {
            Flow::Continue
        }
    }

    fn host() -> Host {
        Host::new(
            Some("roest1".into()),
            vec![
                ("Repos".into(), Box::new(Fake("r", 40)) as Box<dyn Screen>),
                ("Orgs".into(), Box::new(Fake("o", 5))),
                ("Keys".into(), Box::new(Fake("k", 2))),
            ],
        )
    }

    #[test]
    fn it_delegates_to_the_active_tab() {
        let mut h = host();
        assert_eq!(h.rows().len(), 40);
        h.on_action(Action::NextTab, 0);
        assert_eq!(h.rows().len(), 5);
        assert!(h.footer().starts_with("o keys"));
    }

    /// A tab can move its own cursor with no key to answer, and the place the
    /// host remembers for it is where the cursor was before that.
    #[test]
    fn a_tab_that_retargets_from_tick_is_asked_where_to_go() {
        struct Moves;
        impl Screen for Moves {
            fn title(&self) -> String {
                String::new()
            }
            fn rows(&mut self) -> Vec<Row> {
                (0..9).map(|i| Row::leaf(i.to_string())).collect()
            }
            fn footer(&self) -> String {
                String::new()
            }
            fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
                Pane::default()
            }
            fn initial_sel(&self) -> usize {
                7
            }
            fn tick(&mut self) -> Tick {
                Tick::Retarget
            }
            fn on_action(&mut self, _: Action, _: usize) -> Flow {
                Flow::Continue
            }
        }
        let mut h = Host::new(None, vec![("M".into(), Box::new(Moves) as Box<dyn Screen>)]);
        h.focus(2);
        assert_eq!(h.initial_sel(), 2);
        assert!(matches!(h.tick(), Tick::Retarget));
        assert_eq!(h.initial_sel(), 7);
    }

    /// The strip is a ring. Stopping at the ends makes the last tab the
    /// awkward one, and every other tabbed thing on this machine wraps.
    #[test]
    fn the_strip_wraps_in_both_directions() {
        let mut h = host();
        h.on_action(Action::PrevTab, 0);
        assert_eq!(h.tabs().unwrap().active, 2);
        h.on_action(Action::NextTab, 0);
        assert_eq!(h.tabs().unwrap().active, 0);
    }

    /// The thing `app` cannot do for us. Leaving a 40-row tab at row 37 and
    /// coming back to it must land on row 37, not on row 1 and not on a
    /// clamped position borrowed from the 2-row tab in between.
    #[test]
    fn each_tab_keeps_its_own_cursor() {
        let mut h = host();
        h.focus(37);
        h.on_action(Action::NextTab, 37);
        assert_eq!(h.initial_sel(), 0, "a fresh tab opens at its own choice");
        h.focus(3);
        h.on_action(Action::PrevTab, 3);
        assert_eq!(h.initial_sel(), 37, "came back to the wrong row");
        h.on_action(Action::NextTab, 37);
        assert_eq!(h.initial_sel(), 3);
    }

    /// Row 0 is a place like any other. A tab that opens itself somewhere
    /// else -- github's repo list, on the repo you are standing in -- and is
    /// then left on its FIRST row must come back to the first row. Zero used
    /// to double as "never visited", so it came back to where it opened.
    #[test]
    fn a_tab_left_on_its_first_row_comes_back_to_it() {
        struct OpensLow;
        impl Screen for OpensLow {
            fn title(&self) -> String {
                "low".into()
            }
            fn rows(&mut self) -> Vec<Row> {
                (0..9).map(|i| Row::leaf(format!("l{i}"))).collect()
            }
            fn footer(&self) -> String {
                String::new()
            }
            fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
                Pane::default()
            }
            fn on_action(&mut self, _: Action, _: usize) -> Flow {
                Flow::Continue
            }
            fn initial_sel(&self) -> usize {
                7
            }
        }
        let mut h = Host::new(
            None,
            vec![
                ("Low".into(), Box::new(OpensLow) as Box<dyn Screen>),
                ("Other".into(), Box::new(Fake("o", 5))),
            ],
        );
        assert_eq!(h.initial_sel(), 7, "a fresh tab opens where it asks to");
        h.focus(0);
        h.on_action(Action::NextTab, 0);
        h.on_action(Action::PrevTab, 0);
        assert_eq!(h.initial_sel(), 0, "row 0 was forgotten");
    }

    /// A tab can move its own cursor. `Flow::Retarget` means "ask me where",
    /// and a host that answers with the position it remembered instead is
    /// answering for the tab.
    #[test]
    fn a_tab_that_retargets_is_asked_where() {
        struct Jumps;
        impl Screen for Jumps {
            fn title(&self) -> String {
                "jumps".into()
            }
            fn rows(&mut self) -> Vec<Row> {
                (0..9).map(|i| Row::leaf(format!("j{i}"))).collect()
            }
            fn footer(&self) -> String {
                String::new()
            }
            fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
                Pane::default()
            }
            fn on_action(&mut self, _: Action, _: usize) -> Flow {
                Flow::Retarget
            }
            fn initial_sel(&self) -> usize {
                6
            }
        }
        let mut h = Host::new(
            None,
            vec![
                ("Jumps".into(), Box::new(Jumps) as Box<dyn Screen>),
                ("Other".into(), Box::new(Fake("o", 5))),
            ],
        );
        h.focus(2);
        assert_eq!(h.initial_sel(), 2, "the mark, while nothing has moved");
        assert!(matches!(h.on_action(Action::Activate, 2), Flow::Retarget));
        assert_eq!(h.initial_sel(), 6, "the host answered for the tab");
    }

    /// A one-tab host is not a tab bar: no switching, and no footer line
    /// advertising a way to reach something that is not there.
    #[test]
    fn a_lone_tab_advertises_no_switch() {
        let mut h = Host::new(
            None,
            vec![("Only".into(), Box::new(Fake("x", 3)) as Box<dyn Screen>)],
        );
        assert_eq!(h.footer(), "x keys");
        assert!(matches!(h.on_action(Action::NextTab, 0), Flow::Continue));
        assert_eq!(h.tabs().unwrap().active, 0);
    }

    /// Everything a screen says about ITSELF has to come from the active tab.
    ///
    /// This has now been got wrong THREE times, in the same way, for three
    /// different methods: a host answering the trait default made
    /// `Split::Full` a no-op (a table with no names in it), then made
    /// `Split::Sidebar` draw an empty left column, then swallowed the answer
    /// to a hosted screen's `Flow::Ask`. None of them looked like a
    /// forwarding bug from the symptom. So this tests the whole set rather
    /// than the one that broke, and `Screen`'s own documentation says which
    /// set that is: every method with a default body.
    #[test]
    fn everything_comes_from_the_active_tab() {
        struct Blank;
        impl Canvas for Blank {
            fn paint(&mut self, _: bool) -> Vec<crate::Paint> {
                Vec::new()
            }
            fn scroll(&mut self, _: Action) {}
        }
        struct Wide(Blank, bool);
        impl Screen for Wide {
            fn canvas(&mut self) -> Option<&mut dyn Canvas> {
                Some(&mut self.0)
            }
            fn title(&self) -> String {
                "wide".into()
            }
            fn title_end(&self) -> String {
                "end".into()
            }
            fn status(&self, cols: u16) -> String {
                cols.to_string()
            }
            fn rows(&mut self) -> Vec<Row> {
                vec![Row::leaf("w")]
            }
            fn footer(&self) -> String {
                String::new()
            }
            fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
                Pane::default()
            }
            fn on_action(&mut self, _: Action, _: usize) -> Flow {
                Flow::Continue
            }
            fn split(&self) -> Split {
                Split::Full
            }
            fn wide_cursor(&self) -> bool {
                true
            }
            fn pane_stop_keys(&self, stop: usize) -> Option<Vec<FooterItem>> {
                Some(vec![FooterItem::new("space", format!("sets {stop}"))])
            }
            fn folds(&mut self) -> Vec<&mut bool> {
                vec![&mut self.1]
            }
            fn searched(&mut self, on: bool, _: Option<usize>) -> bool {
                on
            }
            fn narrowed(&mut self, left: Option<&[usize]>) -> bool {
                left.is_some()
            }
            fn sidebar(&mut self) -> Vec<Row> {
                vec![Row::leaf("filter")]
            }
            fn sidebar_filter(&self) -> bool {
                true
            }
            fn sidebar_searched(&mut self, on: bool, _: Option<usize>) {
                self.1 = on;
            }
            fn on_sidebar(&mut self, _: Action, _: usize) -> Flow {
                Flow::Retarget
            }
            fn on_pane(&mut self, _: Action, _: usize) -> Flow {
                Flow::Dirty
            }
            fn answered(&mut self, text: Option<String>) -> Flow {
                match text {
                    Some(t) => Flow::Detach(vec![t]),
                    None => Flow::Pop,
                }
            }
            fn chosen(&mut self, item: Option<usize>) -> Flow {
                match item {
                    Some(_) => Flow::Quit,
                    None => Flow::Pop,
                }
            }
            fn tile(&self, item: usize) -> String {
                format!("t{item}")
            }
            fn tick(&mut self) -> Tick {
                Tick::Busy
            }
            fn initial_sel(&self) -> usize {
                4
            }
            fn initial_side_sel(&self) -> Option<usize> {
                Some(1)
            }
            fn command(&self) -> Option<CommandLine> {
                Some(CommandLine::new(["ls"]))
            }
            fn header(&self, column: Column) -> Option<Header> {
                (column == Column::List).then(Header::default)
            }
            fn on_header(&mut self, _: Column, _: usize, _: Action) -> Flow {
                Flow::Quit
            }
            fn block_step(&self) -> bool {
                false
            }
            fn boxes(&self) -> bool {
                true
            }
            fn pane_stops(&self) -> Vec<usize> {
                vec![7]
            }
            fn chrome(&self) -> Chrome {
                Chrome::Framed
            }
            fn footer_items(&self) -> Option<Vec<FooterItem>> {
                Some(vec![FooterItem::new("enter", "open")])
            }
            fn footer_strip(&self) -> bool {
                false
            }
            fn dock(&self, column: Column) -> Option<Dock> {
                (column == Column::List).then(Dock::default)
            }
            fn on_dock(&mut self, _: Column, _: DockEvent) -> Flow {
                Flow::Quit
            }
            fn dock_edit(&mut self, _: Column) -> Option<DockEdit> {
                Some(DockEdit::Replace("typed".into()))
            }
            fn offers(&self, _: Column, _: &str) -> Option<Offers> {
                Some(Offers::default())
            }
        }
        let mut h = Host::new(
            None,
            vec![
                ("Narrow".into(), Box::new(Fake("n", 2)) as Box<dyn Screen>),
                ("Wide".into(), Box::new(Wide(Blank, false))),
            ],
        );
        // The plain tab answers with the defaults.
        assert!(matches!(h.split(), Split::ListPane));
        assert!(h.sidebar().is_empty());
        assert!(!h.sidebar_filter());
        assert!(matches!(h.on_sidebar(Action::Open, 0), Flow::Continue));
        assert!(matches!(h.on_pane(Action::Open, 0), Flow::Continue));
        assert!(matches!(h.answered(Some("x".into())), Flow::Continue));
        assert!(matches!(h.chosen(Some(0)), Flow::Continue));
        assert_eq!(h.tile(3), "");
        assert!(matches!(h.tick(), Tick::Idle));
        assert_eq!(h.initial_side_sel(), None);
        assert!(h.canvas().is_none());
        assert!(h.command().is_none());
        assert!(h.folds().is_empty());
        assert!(!h.narrowed(Some(&[])));
        assert!(!h.searched(true, None));
        assert_eq!(h.title_end(), "");
        assert_eq!(h.status(80), "");
        assert!(h.footer_items().is_none());
        assert!(h.footer_strip());
        assert!(h.name().ends_with("Fake"), "{}", h.name());
        assert!(h.header(Column::List).is_none());
        let on_stop = h.on_header(Column::List, 0, Action::Activate);
        assert!(matches!(on_stop, Flow::Continue));
        assert!(h.block_step());
        assert_eq!(h.chrome(), Chrome::Flat);
        assert!(h.dock(Column::List).is_none());
        let in_dock = h.on_dock(Column::List, DockEvent::Tool(0));
        assert!(matches!(in_dock, Flow::Continue));
        assert!(h.dock_edit(Column::List).is_none());
        assert!(h.offers(Column::List, "@").is_none());
        assert!(!h.wide_cursor());
        assert!(h.pane_stop_keys(0).is_none());

        h.on_action(Action::NextTab, 0);

        // The wide tab answers with its own.
        assert!(matches!(h.split(), Split::Full));
        assert!(h.wide_cursor());
        assert_eq!(
            h.pane_stop_keys(3),
            Some(vec![FooterItem::new("space", "sets 3")])
        );
        assert_eq!(h.sidebar().len(), 1, "the sidebar came from the host");
        assert!(h.sidebar_filter());
        h.sidebar_searched(true, None);
        assert_eq!(h.folds(), [&true]);
        h.sidebar_searched(false, None);
        assert!(matches!(h.on_sidebar(Action::Open, 0), Flow::Retarget));
        assert!(matches!(h.on_pane(Action::Open, 0), Flow::Dirty));
        assert!(
            h.header(Column::List).is_some(),
            "the header came from the host"
        );
        assert!(h.header(Column::Pane).is_none());
        let on_stop = h.on_header(Column::List, 0, Action::Activate);
        assert!(matches!(on_stop, Flow::Quit));
        assert!(
            h.dock(Column::List).is_some(),
            "the dock came from the host"
        );
        assert!(h.dock(Column::Pane).is_none());
        let in_dock = h.on_dock(Column::List, DockEvent::Tool(0));
        assert!(matches!(in_dock, Flow::Quit));
        assert_eq!(
            h.dock_edit(Column::List),
            Some(DockEdit::Replace("typed".into()))
        );
        assert_eq!(h.offers(Column::List, "@"), Some(Offers::default()));
        match h.answered(Some("typed".into())) {
            Flow::Detach(argv) => assert_eq!(argv, vec!["typed"]),
            _ => panic!("the answer went to the host's default rather than the tab"),
        }
        assert!(matches!(h.chosen(Some(0)), Flow::Quit));
        assert_eq!(h.tile(3), "t3");
        assert!(matches!(h.tick(), Tick::Busy));
        assert_eq!(
            h.initial_sel(),
            4,
            "a tab not yet visited answers for itself"
        );
        assert_eq!(h.initial_side_sel(), Some(1));
        assert!(h.canvas().is_some());
        assert!(h.command().is_some());
        assert_eq!(h.folds().len(), 1);
        assert!(h.narrowed(Some(&[])));
        assert!(h.searched(true, None));
        assert_eq!(h.title_end(), "end");
        assert_eq!(h.status(80), "80");
        assert!(!h.footer_strip());
        assert_eq!(
            h.footer_items(),
            Some(vec![
                FooterItem::new("enter", "open"),
                FooterItem::new("k", "at the top row reaches the tabs"),
            ])
        );
        assert!(h.name().ends_with("Wide"), "{}", h.name());
        assert!(!h.block_step());
        assert_eq!(h.chrome(), Chrome::Framed, "the cards came from the host");
    }

    #[test]
    fn it_can_open_on_a_named_tab() {
        let h = host();
        let i = h.index_of("Keys").expect("named tab");
        assert_eq!(h.opening_on(i).tabs().unwrap().active, 2);
    }

    #[test]
    fn pin_last_pins_trailing_tab_and_keeps_ring_navigation() {
        let mut h = host().pin_last();
        assert_eq!(h.tabs().unwrap().pinned, 1);
        // `h` from tab 0 still wraps straight to the right-pinned tab.
        h.on_action(Action::PrevTab, 0);
        assert_eq!(h.tabs().unwrap().active, 2);
        h.on_action(Action::NextTab, 0);
        assert_eq!(h.tabs().unwrap().active, 0);
    }
}
