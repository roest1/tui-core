//! What a screen has to provide, and nothing more.
//!
//! Kept deliberately small so the next two screens are cheap. `make it` is a
//! tree of Makefile groups with a help page on the right; `github` is a list of
//! runs or PRs with a live preview on the right. Both are this shape: rows on
//! the left, a pane on the right, single-key actions on the rows.
//!
//! `rows()` is rebuilt per draw rather than mutated in place. That is a real
//! cost at very large N and it is the right trade here: a screen whose model is
//! "derive the visible rows from state" cannot desynchronise its display from
//! its state, which is the bug class that made the old fzf screens stale.

use crate::canvas::Canvas;
use crate::command::CommandLine;
use crate::nav::Action;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Row {
    /// Drawn first, and BOLD when `group` is set — a header should read as one
    /// without needing a glyph to say so.
    pub label: String,
    /// Dim text after the label: the second column of a two-column row. A
    /// lane's current value, a PR's author. Kept apart from `label` so the
    /// label can be bold and column-aligned while this is neither.
    pub detail: Option<String>,
    /// Indent level. The reticle needs room to sit OUTSIDE the label at full
    /// spread, so a screen that renders at depth 0 still gets a left margin.
    pub depth: u16,
    pub group: bool,
    pub expanded: bool,
    /// Short markers — a status word, a fit verdict, a column of a table —
    /// each with its ANSI colour.
    ///
    /// RIGHT-ALIGNED to the list's right edge and drawn in the order given,
    /// so the LAST one is rightmost, with the text before them truncated to
    /// make room — so a long family name can never shove a badge across the
    /// divider.
    ///
    /// SEVERAL, because a full-width table is a row with six facts on the
    /// right of it and one badge could only hold the last. They do not
    /// self-align: `app` packs them against the edge, so a screen that wants a
    /// COLUMN pads each value to a fixed width itself. It knows its own data
    /// and `rows()` does not know the terminal width, which is the trade that
    /// keeps the width out of this trait.
    pub badges: Vec<(String, u8)>,
    /// False for spacers. Navigation skips them, so blank rows can group
    /// things without the cursor ever landing in one.
    pub selectable: bool,
    /// See `Row::pictured`.
    pub picture: Option<Arc<Vec<u8>>>,
    /// See `Row::part_of`.
    pub whole: Option<Arc<str>>,
    /// See `Row::rule`.
    pub rule: Option<u8>,
    /// See `Row::spare`.
    pub spare: &'static [&'static [usize]],
    /// See `Row::moves_as`.
    pub id: Option<u64>,
    /// See `Row::field`.
    pub fields: Vec<(&'static str, String)>,
    /// See `Row::block`.
    pub block: Option<u64>,
    /// See `Row::carded`.
    pub card: Option<Card>,
}

impl Row {
    /// A picture before the label: a PNG drawn `image::ROW_CELLS` cells wide
    /// and one row tall, so draw it at `image::row_pixels()` or it stretches.
    ///
    /// Shown only where the terminal speaks kitty's protocol, and costs
    /// nothing where it does not: the label stays where it always was.
    pub fn pictured(mut self, png: Arc<Vec<u8>>) -> Self {
        self.picture = Some(png);
        self
    }

    pub fn leaf(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: None,
            depth: 0,
            group: false,
            expanded: false,
            badges: Vec::new(),
            selectable: true,
            picture: None,
            whole: None,
            rule: None,
            spare: &[],
            id: None,
            fields: Vec::new(),
            block: None,
            card: None,
        }
    }

    /// This row is one of the rows of the item `id`: a message's name, its
    /// lines, its picture and its reactions.
    ///
    /// Give every row of the item the same `id`, one after another, and no
    /// other row of the list that one. The item under the cursor then has a
    /// bar down its left edge, on the rows a cursor cannot stop on too, and
    /// none of its rows wears the brackets. `j` and `k` go from item to item
    /// unless the screen says otherwise (`Screen::block_step`), and `/` lists
    /// all of an item if it finds any row of it.
    ///
    /// For the list. A sidebar's rows get the bar and are stepped one by one.
    pub fn block(mut self, id: u64) -> Self {
        self.block = Some(id);
        self
    }

    /// Something this row is, by name, for `/` to be asked for: `author:mika`.
    ///
    /// Not drawn, so it is where what there is no room for can still be found.
    /// The same name again is another value of it, as a pull request has labels.
    /// Name them as github.com does, in lower case, and give every row of a list
    /// the ones it has, because they are what `tab` offers.
    ///
    /// A value that starts with `@` is another name for one (`@me`): found by
    /// its field and not by a bare word.
    ///
    /// One field on one row makes what is typed a query (see `filter`). A list
    /// of lines, a diff or a log, has none and is searched for the very text.
    pub fn field(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.fields.push((name, value.into()));
        self
    }

    /// This row is a piece of `whole`, which is what `/` looks in.
    ///
    /// For a line too long for the screen that goes on in the next row. A word
    /// the cut went through is in neither piece, and one that was found brought
    /// back the piece it was in and not the rest of the line. Give every piece
    /// the same `whole` and they are found together.
    pub fn part_of(mut self, whole: Arc<str>) -> Self {
        self.whole = Some(whole);
        self
    }

    /// A blank, unselectable row. Grouping four lanes visually beats saying
    /// out loud that they are categories.
    pub fn spacer() -> Self {
        let mut r = Self::leaf("");
        r.selectable = false;
        r
    }

    /// A card with the row's label as its name, on a screen whose list is
    /// `Screen::boxes`. Any other list draws the row as if it had none.
    pub fn carded(mut self, card: Card) -> Self {
        self.card = Some(card);
        self
    }

    /// A line across the whole list with `label` in the middle of it, in this
    /// 256-color, or an unbroken one if `label` is empty. Navigation skips it.
    ///
    /// For what divides a list, such as the day in a log. A row of dashes in a
    /// label is too short in one window and cut in another, because `rows()` does
    /// not know how wide the list is.
    pub fn rule(label: impl Into<String>, color: u8) -> Self {
        let mut r = Self::leaf(label);
        r.rule = Some(color);
        r.selectable = false;
        r
    }

    /// Add one marker, to the right of any already added.
    pub fn badged(mut self, text: impl Into<String>, color: u8) -> Self {
        self.badges.push((text.into(), color));
        self
    }

    /// The badges a table can do without, the first to go first. Each entry is
    /// one column of it: the badges, by their place in `badges`, that go
    /// together.
    ///
    /// In a window too narrow for all of them and the label, `app` leaves out
    /// as many as it takes, on every row alike. Without this the badges are
    /// kept and the label is cut, which is right for one status word and left a
    /// table of branches with no names in it.
    pub fn spare(mut self, columns: &'static [&'static [usize]]) -> Self {
        self.spare = columns;
        self
    }

    /// What this row is, whatever it says and wherever it is listed.
    ///
    /// With it, a `tick` that answers `Changed` or `Retarget` with the rows in
    /// another order is shown as rows passing each other, and a `Retarget`
    /// leaves the list scrolled where it was. Give each row of a list that
    /// sorts itself its own, and of one over a dock (`Screen::dock`), which
    /// goes on to a row that comes after its last while the keys are in the
    /// box. Give the others none.
    pub fn moves_as(mut self, id: u64) -> Self {
        self.id = Some(id);
        self
    }

    pub fn detail(mut self, text: impl Into<String>) -> Self {
        self.detail = Some(text.into());
        self
    }
}

/// What is in a card, under its name. See `Row::carded`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Card {
    /// Each line's left end, and what is at its right end. The left one is cut
    /// where both do not fit. They are drawn as given, colours and all.
    pub lines: Vec<(String, String)>,
    /// The 256-color of its edge, for a card that is to be seen from the others.
    /// The one under the cursor has the cursor's.
    pub edge: Option<u8>,
}

/// How a screen wants the body divided.
///
/// Per screen rather than per program, because the shapes genuinely differ: a
/// workflow run is a short list with a long story beside it, where a branch
/// list is a TABLE -- six columns of fact per row and nothing worth a pane.
/// Forcing the table into a 52-column sidebar would have meant dropping
/// columns to fit a pane that had nothing to say.
pub enum Split {
    /// List on the left, detail pane on the right. The default, and what
    /// `font`, `dots`, Actions and the account screens all want.
    ListPane,
    /// The list spans the full width. No pane, no divider -- and `pane()` is
    /// never called, so a screen using this need not implement one usefully.
    Full,
    /// A narrow column of controls on the left, the list on the right.
    ///
    /// The shape of Riley's Issues and PRs mocks, and the inverse of
    /// `ListPane`: the left column holds the FILTERS and the content is on the
    /// right. So there are two row regions, both navigable, with `h` and `l`
    /// crossing between them -- which is why this needed `Screen::sidebar` and
    /// `Screen::on_sidebar` rather than being a width setting.
    ///
    /// No pane. The mocks put everything a row needs on the row and the
    /// actions behind a menu, so there is nothing a third column would hold.
    Sidebar,
    /// Three columns: a navigable sidebar on the left (`sidebar()`), the main
    /// list in the middle (`rows()`), and a detail/drawer pane on the right
    /// (`pane()`). `<` collapses left-to-right in two stages (hiding the
    /// sidebar, then the list so the pane takes full width); `>` restores.
    SidebarListPane,
}

/// A header strip of sibling screens, drawn above BOTH columns.
///
/// Peers, not a stack: six things about one repo are not six levels deep, and
/// making them a stack meant popping to the hub to get from Issues to PRs. A
/// screen that returns this is a HOST -- it owns one child per tab and
/// delegates to the active one, so each tab stays its own `Screen` impl and
/// `Actions` did not have to know it had become a tab.
///
/// `None` (the default) keeps the plain bold title, which is what `font` and
/// `dots` draw. The strip costs one extra header row, so a screen that has no
/// siblings does not pay for it.
pub struct Tabs {
    /// Dim text before the strip: whose tabs these are. The strip replaces the
    /// title row, so without it a screen loses the one place it said which
    /// repo or org you are looking at.
    pub label: Option<String>,
    pub names: Vec<String>,
    pub active: usize,
    /// Number of trailing tabs pinned flush against the right edge of the
    /// strip (for a tab like Settings that stays in the same spot across
    /// levels regardless of how many sibling tabs sit on the left).
    pub pinned: usize,
}

/// One of the columns between the header and the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    /// The left column of `Split::Sidebar` and `Split::SidebarListPane`.
    Sidebar,
    /// The column `rows()` is drawn in.
    List,
    /// The right-hand pane.
    Pane,
}

/// How the columns are set off from each other and from what is around them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Chrome {
    /// A line between two columns, and the title or the headers on the first
    /// row. Costs one cell a divider and nothing else.
    #[default]
    Flat,
    /// `Flat`, with a line under the columns' headers (`Screen::header`), as
    /// a tab strip has one. A header is then a thing of its own and not the
    /// first of the rows under it. Costs every column one row, and is `Flat`
    /// on a screen with no headers.
    Ruled,
    /// Each column in a card of its own, `╭─╮ │ ╰─╯`, and the card of the
    /// column with the keys lit.
    ///
    /// It takes two cells of every column's width, and a window has to be that
    /// much wider before two or three stand side by side: three cards need
    /// 104 cells where three flat columns need 98. `pane` is told the width
    /// inside the card. `full_label_cells` is not: a framed screen that wraps
    /// its rows with it passes the window less those two cells.
    ///
    /// A card is a little nearer the foreground than the screen, and a card in
    /// it (`Screen::boxes`) nearer again. What is between the cards, and a tab
    /// strip over them, is on the screen's own background. Where the terminal
    /// does not say its colors the cards are outlines.
    ///
    /// The column's header, or for a list without one the title, is the card's
    /// first row with a line under it: two rows the list does not have.
    Framed,
}

/// The line above one column: what the column is showing, and the things that
/// can be done to it.
///
/// A title is one line above every column, so a screen with three of them had
/// one place to name all three, and no way to line a word up with a column
/// whose width it is not told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    /// Drawn from the column's left edge, in order. The last one that does not
    /// fit is cut, and what follows it is left out.
    pub left: Vec<HeaderItem>,
    /// Drawn against the column's right edge, in order, and kept before
    /// `left` is: the first ones go when there is no room for all.
    pub right: Vec<HeaderItem>,
}

/// One thing in a `Header`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderItem {
    /// What is drawn. Colors are kept, as in a row's label.
    pub text: String,
    /// Whether the cursor stops on it: see `HeaderItem::stop`.
    pub stop: bool,
}

impl HeaderItem {
    /// Words to read. The cursor passes over them.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            stop: false,
        }
    }

    /// Something `enter` acts on, reached with `h` and `l` along the header.
    ///
    /// `Screen::on_header` is told which by its number: a column's stops are
    /// counted from 0, those of `left` first and then those of `right`, whether
    /// or not the window has room to draw them.
    pub fn stop(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            stop: true,
        }
    }
}

/// A box to write in, across the bottom of a column: a message under the
/// conversation it is for.
///
/// The text and the caret are the framework's. A screen that kept its own copy
/// and handed it back each frame would have no way to say where the caret is,
/// and one of the two copies would be the wrong one after every key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dock {
    /// Which piece of writing this is: a channel's, a thread's. `text` is
    /// taken when the key is one the box does not hold, and not looked at
    /// while it stays the same.
    pub key: u64,
    /// What the box opens on for `key`: a draft kept from before, or nothing.
    pub text: String,
    /// Shown, dim, in an empty box nobody is typing in.
    pub placeholder: String,
    /// The most lines of text shown at once. The box is as tall as its text up
    /// to this, and scrolls past it. 0 is read as 1.
    pub max_lines: u16,
    /// What can be done with the text, under it: words to read, and stops that
    /// `enter` acts on, walked with `h` and `l` like a header's. `j` from the
    /// last line of the text lands on the LAST stop, so that is the one for
    /// what is done most.
    pub tools: Header,
    /// Lines under the text and over the toolbar, which the caret is never on:
    /// what goes with the text, such as the pictures to be sent with it. Cut to
    /// the box, and as many of the first as it has rows for.
    pub shown: Vec<String>,
    /// Fill the box with a tone of the screen's background that is nearer the
    /// foreground: lighter in a dark theme. It then reads as standing over
    /// the messages, where a border alone is an outline drawn on them. Its
    /// line is thicker than a border's and the fill ends at it. Where the
    /// terminal draws pictures in text the line is pictures, with rounded
    /// corners; elsewhere it is glyphs, with square ones.
    pub raised: bool,
    /// What is read in the box's place while it is another column's box that
    /// is written in, so that one box is on the screen and not two. `None`,
    /// the default, always draws the box.
    ///
    /// Of the list's box and the pane's, the one drawn is that of the column
    /// the keys are in, or were in last. The other column has this line, dim,
    /// where the first line of the text was, and nothing else: no toolbar and
    /// no border. The rows are kept, so nothing moves when the keys do. With
    /// no other box on the screen this is not looked at.
    ///
    /// Asked for on every frame like the rest, so it can say what the box
    /// holds: text nobody sent is easily forgotten once its box is gone. It is
    /// cut to the column, and may have colors of its own.
    pub quiet: Option<String>,
    /// Pieces of the text drawn as something else: each as it is in the text,
    /// and what is seen in its place, which may have colors of its own.
    ///
    /// For what has a form of its own in the text that nobody can read, such
    /// as a person's ID between brackets. The caret passes over one as over a
    /// letter and `backspace` takes the whole of it, while everything told to
    /// the screen has the text as it is. A piece with a line break in it is
    /// not looked for.
    pub stands: Vec<(String, String)>,
}

/// What could be written where the caret is, for `Screen::offers`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offers {
    /// Where the piece one of them would replace begins, in bytes of the text
    /// `Screen::offers` was given. It ends at the caret.
    pub from: usize,
    /// Best first: that is the one `enter` picks when nothing else is pressed.
    pub items: Vec<Offer>,
}

/// One of `Offers`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    /// What is read in the menu.
    pub label: String,
    /// What is written if it is picked.
    pub text: String,
}

/// What happened in a `Dock`, for `Screen::on_dock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockEvent {
    /// The text is now this. Told after every change to it, a `DockEdit`
    /// included, so a draft can be kept as it is written.
    Changed(String),
    /// `enter` on a stop of `Dock::tools`, by its number as `HeaderItem::stop`
    /// counts them. Doing what the text is for is one of these and has no key
    /// of its own. The box keeps the text until told otherwise
    /// (`DockEdit::Replace`), since only the screen knows whether it went.
    Tool(usize),
    /// A key pressed in the box while nobody is typing, that the box has no
    /// use for. Answered with `Flow::Continue` it goes on to the column's own
    /// handler, so a key that works everywhere needs no arm.
    ///
    /// Also a chord pressed while typing, which is not text there: any with
    /// `alt`, and one with `ctrl` that the box has no use for, such as
    /// `ctrl-v`. That one goes no further than this, whatever is
    /// answered: the column's handler acts on the row under the cursor, which
    /// is not what somebody writing is looking at.
    Key(Action),
}

/// A change to a `Dock`'s text that is the screen's doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockEdit {
    /// Put this in at the caret, which only the box knows the place of.
    Insert(String),
    /// Have this and nothing else, the caret after it. Empty, after a send.
    Replace(String),
}

/// The right-hand pane. An image is a first-class member because the font
/// browser's whole point is showing type, and a picture of type is not
/// expressible as lines — see the note on redraw cost in `app`.
#[derive(Default)]
pub struct Pane {
    pub image: Option<Image>,
    pub lines: Vec<String>,
}

pub struct Image {
    pub png: Vec<u8>,
    /// Height in terminal ROWS. The pane reserves exactly this much and clears
    /// everything below it, so an image that scales differently than expected
    /// cannot eat the text.
    pub rows: u16,
}

/// What a screen wants from the next moment, for work happening off the main
/// thread. `github` will need exactly this for its `gh` calls; the font browser
/// needs it for HTTP.
///
/// The states exist because "keep waking me", "wake me later" and "something
/// changed" are different questions, and collapsing them re-renders an image on
/// every frame of a download.
pub enum Tick {
    /// Nothing outstanding — block on input and cost nothing.
    Idle,
    /// Work in flight, but nothing new to show. Wake again on the NEXT FRAME;
    /// do not redraw. For work measured in milliseconds, where polling at 60fps
    /// for its duration is the price of noticing the moment it lands.
    Busy,
    /// Nothing in flight, but ask again after this long.
    ///
    /// For a screen watching something that changes on ITS own clock rather
    /// than on ours — `github` re-asking a live workflow run every five
    /// seconds. `Busy` is the wrong answer there and not by a little: it sets
    /// the poll timeout to one frame, so a run that takes nine minutes would
    /// spin this process at 60fps for nine minutes to notice an event that can
    /// only arrive on a five-second boundary. That is the laptop fan this
    /// loop's blocking poll exists to avoid, reintroduced by the one kind of
    /// screen that most needs to stay quiet while it waits.
    ///
    /// It does NOT keep the reticle moving and does not mark the pane dirty —
    /// it only shortens the wait for the next input poll. So a screen that asks
    /// for a wake and then has nothing to say costs one timeout and one row
    /// redraw, not a frame loop.
    Wake(Duration),
    /// New state arrived. Wake and redraw the pane.
    Changed,
    /// `Changed`, and the rows are other rows: ask `initial_sel` where the
    /// cursor belongs, as `Flow::Retarget` does for a key.
    ///
    /// For a screen that moves itself with no key of its own to answer, such as
    /// a tab switched to from a menu that has just closed. Without it the cursor
    /// stayed at the old list's position, on a row nobody chose.
    Retarget,
}

pub enum Flow {
    Continue,
    /// Redraw the right-hand pane too, image included. Returned only when the
    /// pane's CONTENT changed, never for reticle motion.
    Dirty,
    /// Open a screen on top of this one, keeping this one's cursor exactly
    /// where it was. `github` wants this for drilling into a run's logs; the
    /// font picker wants it for browsing fonts it has not installed.
    Push(Box<dyn Screen>),
    /// Close this screen and go back. `q` does it for you at any depth below
    /// the root, so a screen rarely needs to return this itself.
    Pop,
    /// Ask the user for one line of text, then call `Screen::answered`.
    ///
    /// Screen-driven, where filtering is framework-driven, and the split is
    /// the point: narrowing a list means the same thing on every screen, so
    /// `app` does it and no screen is told. A VALUE only the screen knows what
    /// to do with has to come back to the screen.
    ///
    /// One line, deliberately. These are identifiers — a secret's name, a new
    /// branch name, an environment — not bodies. Anything longer already has a
    /// better answer: `gh pr create` and `gh pr edit` prompt for a title and a
    /// body themselves, on the real terminal, via `Flow::Detach`. That is why
    /// this arrived later and smaller than expected.
    Ask {
        /// What is being asked, as a question. Shown in the field.
        label: String,
        /// Pre-filled, for a rename or an edit.
        initial: String,
    },
    /// Open a centered, bordered in-TUI textbox modal with full cursor
    /// navigation (arrows, Home/End, Ctrl-Left/Right, Delete, Ctrl-W) and soft
    /// word wrapping, then deliver the result to `Screen::answered`.
    Edit {
        title: String,
        initial: String,
        /// When true, Enter inserts a newline and Ctrl-S saves.
        /// When false, Enter saves (for single-paragraph fields like repo
        /// descriptions).
        multiline: bool,
        /// When true, characters are displayed as `•` bullets (for secrets).
        masked: bool,
        /// Optional character limit shown as a live counter (`n/max`).
        max_len: Option<usize>,
    },
    /// Put the keys on the rows or lines of this column, and ask the screen
    /// where its cursor belongs, as `Retarget` does. A filter on the list ends.
    ///
    /// For a screen that changes what its columns are, so that the keys are not
    /// left in one that is now something else, or gone.
    Focus(Column),
    /// Put the keys in this column's box (`Screen::dock`), typing. Where it has
    /// none they go to the column.
    Write(Column),
    /// Ask which of a few things is meant, in a menu beside what was pressed:
    /// under a header's stop or a row, over a dock's. `Screen::chosen` is told.
    ///
    /// For a choice that is read at a glance, such as which workspace. A list
    /// long enough to be searched is a screen to `Push`, which has `/`. While
    /// it is open it has every key: `j` and `k` move, `enter` picks, and `esc`
    /// or `k` from the first item closes it.
    Menu {
        /// One line each, colors kept.
        items: Vec<String>,
        /// The item the cursor starts on.
        at: usize,
    },
    /// Open a `Menu` whose lines are turned on and off without closing it:
    /// `space` asks `Screen::toggled`, and `enter`, `esc` or `h` close it,
    /// which `Screen::chosen` is told. `l` closes it too and moves on into the
    /// pane, so a screen that opens one on `l` leaves the pane in reach. What
    /// is on or off is the screen's, so each line says it, such as `[x] --now`.
    Checks {
        /// One line each, colors kept.
        items: Vec<String>,
        /// The line the cursor starts on.
        at: usize,
    },
    /// Ask which of many small things is meant, in a window over the middle of
    /// the screen with the things side by side. `Screen::chosen` is told, and
    /// `Screen::tile` says what each looks like.
    ///
    /// For what is told apart by sight and there are too many of for a menu,
    /// such as emoji. `h j k l` move, `/` finds by name, `enter` picks, and
    /// `esc` closes it.
    Grid {
        title: String,
        /// What each item is called, with a space between names where it has
        /// several. The first is the one shown, and it is found by any.
        names: Vec<String>,
    },
    /// Open an interactive program (e.g. `nvim` or `oil.nvim`) on its own PTY
    /// inside a centered, bordered modal overlay, then read `result_path` when
    /// it exits cleanly and deliver the text to `Screen::answered`.
    EditPty {
        title: String,
        argv: Vec<String>,
        result_path: Option<std::path::PathBuf>,
    },
    /// Like `Dirty`, but the cursor's place is no longer meaningful — ask
    /// `initial_sel` again.
    ///
    /// For a tab switch, which is the one thing that replaces every row at
    /// once. `Dirty` only clamps the selection, so switching from a 40-row tab
    /// to a 3-row one would leave the cursor at the bottom of a tab you are no
    /// longer looking at. Reusing `initial_sel` rather than inventing a
    /// "go to row N" flow is what lets a host remember each tab's own cursor
    /// and hand it back on return, without `app` learning what a tab is.
    ///
    /// Also for a jump within the list. A row that is in view already leaves it
    /// scrolled where it was; any other comes in near the top of the window,
    /// with what follows it.
    Retarget,
    /// Hand the terminal back, run this command line to completion on the
    /// user's REAL tty, then take the terminal again and redraw.
    ///
    /// The alternative was streaming a child's output into the pane, and it is
    /// worse for the case this exists to serve. A child on the real tty can
    /// prompt for a sudo password, which a pane cannot -- raw mode has already
    /// taken the keyboard -- and that single fact is what made the bash console
    /// carry sudo priming and a credential keepalive. It also means the output
    /// is exactly what you would have seen typing the command, colour and all,
    /// rather than a reimplementation of it.
    ///
    /// First element is the program; the rest are arguments, unsplit and
    /// unquoted, so nothing here goes through a shell.
    Detach(Vec<String>),
    /// `Detach`, with the child started in `dir`.
    ///
    /// For a command that acts on whatever repository it is standing in and
    /// has no flag to be told otherwise -- `gh pr checkout` is one. The
    /// program a screen belongs to may have been started anywhere, so "the
    /// current directory" has to be said. Without this the only way to say it
    /// was to wrap the command in `sh -c 'cd …'`: the shell that `Detach`
    /// promises nothing goes through.
    DetachIn {
        dir: std::path::PathBuf,
        argv: Vec<String>,
    },
    Quit,
}

/// One thing a footer says, for a screen that names its keys one by one
/// (`Screen::footer_items`).
///
/// `key` is what is pressed and `label` what it does: `enter` and `open`. An
/// item with no key is a note, a notice or an error, and is drawn as plain
/// text. Colors in either are kept and everything else that could drive the
/// terminal is taken out, as for any text a screen supplies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterItem {
    pub key: String,
    pub label: String,
}

impl FooterItem {
    /// A key and what it does.
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
        }
    }

    /// Text that names no key. One longer than the footer is wide goes on in
    /// the next line, between words.
    pub fn note(text: impl Into<String>) -> Self {
        Self::new("", text)
    }
}

/// What a screen is.
///
/// ## A default body is a `Host` forward
///
/// Every method below with a default implementation is one `Host` has to pass
/// to its active tab, and that has been forgotten three times -- `split`,
/// `sidebar`, and `answered`. Each failure looked like something else: a table
/// with no column names, an empty sidebar, a question that took text and did
/// nothing. The default is what makes them quiet, since a host that answers
/// for the default compiles and runs.
///
/// So: adding a defaulted method here means adding a forward in `host.rs` and
/// a line to `host::tests::everything_comes_from_the_active_tab` in the same
/// change. The required methods are safe -- a host that did not implement one
/// would not compile.
pub trait Screen {
    /// The first line. A picture can be in it, as `image::tiles` gives it.
    fn title(&self) -> String;
    /// What stands at the right end of the title's line, such as a state of what
    /// the title names. The title is cut before it is. Default: nothing.
    fn title_end(&self) -> String {
        String::new()
    }
    /// What the window's top right corner says, such as how old what is on the
    /// screen is. `cols` is the window's width, for a shorter one where it is
    /// narrow.
    ///
    /// It ends one cell from the edge on every screen, tabs or none, and what
    /// else is on that line is cut before it is. Not drawn where it would take
    /// more than half of the line. Drawn quiet; a color in it stays, and only
    /// stresses what the words say already: `40s` in yellow, never a yellow dot.
    ///
    /// Asked every frame, so one that counts is kept going by `Tick::Wake`. A
    /// new one as wide as the last is drawn alone, and one of another width is
    /// a whole frame: pad what counts. Default: nothing.
    fn status(&self, _cols: u16) -> String {
        String::new()
    }
    fn rows(&mut self) -> Vec<Row>;
    fn footer(&self) -> String;
    /// The footer as keys and what they do, in place of `footer`.
    ///
    /// With `Some`, each key is drawn bright and its label quiet, the keys
    /// that are the framework's own are drawn the same way after them, and the
    /// footer's rows are a strip from edge to edge, black in a dark theme. Items that do not
    /// fit one line go on in the next, each whole, and the list gives up the
    /// rows. An empty list is the strip with the framework's keys alone.
    ///
    /// Asked every frame, whichever region has the keys, because it also says
    /// how the footer of the other regions is drawn. `None`, the default, is
    /// `footer` drawn as it always was.
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        None
    }
    /// Whether `footer_items` are on the darker strip. `false` draws them on
    /// the screen's own background.
    fn footer_strip(&self) -> bool {
        true
    }
    /// Build the right-hand pane for the current selection.
    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane;
    /// The rest of the pane, when another program draws it.
    ///
    /// Asked after `pane`, about the same row, so this answers for the row
    /// `pane` was last asked about. With one, `pane`'s lines are a heading
    /// above it and the canvas has everything under them. `None`, the default,
    /// is a pane that is only its lines.
    ///
    /// A screen has ONE canvas: it may come and go, but a different one in the
    /// same place would be asked only for what changed.
    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        None
    }

    /// Screen-specific keys. Navigation is handled for you.
    fn on_action(&mut self, action: Action, sel: usize) -> Flow;

    /// Called once per frame while anything is moving. Default: nothing is.
    fn tick(&mut self) -> Tick {
        Tick::Idle
    }

    /// Told where the cursor is, so a screen can prefetch around it. Separate
    /// from `pane` because prefetching must happen even for rows you skim past
    /// without stopping on.
    fn focus(&mut self, _sel: usize) {}

    /// The header strip, if this screen has siblings. Default: none, and the
    /// title is drawn plain.
    fn tabs(&self) -> Option<Tabs> {
        None
    }

    /// Whether each group is open, in the order `rows` draws them.
    ///
    /// While `/` has something to look for `app` opens them all, and afterwards
    /// puts them back as they were: a closed group lists nothing, so nothing in
    /// it could be found. Default: none, and a closed group is shown as one that
    /// may have more in it.
    fn folds(&mut self) -> Vec<&mut bool> {
        Vec::new()
    }

    /// `folds`, for a list that sorts itself: its groups are not in the same
    /// order when the filter goes as when it came, so `app` cannot put them
    /// back by counting.
    ///
    /// With `on`, show every group open until told otherwise, and answer true.
    /// Without it, show them as they were, but for the ones `keep` is in: that
    /// row was looked for and found. Its rows are read again after either, and
    /// need a `Row::moves_as` for the cursor to find its way back. Default:
    /// false, and `folds` is asked.
    fn searched(&mut self, _on: bool, _keep: Option<usize>) -> bool {
        false
    }

    /// Told which of its rows `/` has left, or `None` for all of them.
    ///
    /// For a screen that acts on more than the row under the cursor: `all` is
    /// all that can be seen. Answer true when the rows now SAY something else,
    /// and they are read again. They have to be the same rows.
    fn narrowed(&mut self, _left: Option<&[usize]>) -> bool {
        false
    }

    /// How to divide the body. Default: list left, pane right.
    fn split(&self) -> Split {
        Split::ListPane
    }

    /// The left column's rows, for `Split::Sidebar`.
    ///
    /// Its own method rather than a flag on `rows()` because the two lists are
    /// navigated separately and have separate cursors -- and because every
    /// screen that does not want one should not have to say so.
    fn sidebar(&mut self) -> Vec<Row> {
        Vec::new()
    }

    /// Whether `/` pressed in the sidebar narrows the sidebar.
    ///
    /// Default: false, and it narrows the list from there too. A sidebar that is
    /// a handful of controls has nothing to look for. One that lists what there
    /// is to open, such as channels, has. Its rows need a `Row::moves_as`, or the
    /// cursor is on another one when the filter goes.
    fn sidebar_filter(&self) -> bool {
        false
    }

    /// `searched`, for the sidebar, where `sidebar_filter` answers true.
    ///
    /// With `on`, list every group open until told otherwise. Without it, list
    /// them as they were, but for the one that row `keep` is in, as they are now:
    /// that row was looked for and found. Default: nothing, and a closed group is
    /// shown as one that may have more in it.
    fn sidebar_searched(&mut self, _on: bool, _keep: Option<usize>) {}

    /// A key pressed with the SIDEBAR focused, with the sidebar's own row
    /// index. `rows()`'s handler is `on_action`; this is the other one.
    ///
    /// Split in two rather than passed a region, so a screen cannot read the
    /// index against the wrong list -- which is the one mistake here that
    /// would act on a row nobody was looking at.
    fn on_sidebar(&mut self, _action: Action, _sel: usize) -> Flow {
        Flow::Continue
    }

    /// A key pressed while the right-hand PANE has focus (`Split::ListPane` or
    /// `Split::SidebarListPane`), with the currently selected list row index.
    /// Returning `Flow::Continue` leaves framework pane handling (`Enter`
    /// toggling full width, `h` going back to the list) intact.
    fn on_pane(&mut self, _action: Action, _sel: usize) -> Flow {
        Flow::Continue
    }

    /// The lines of the last `pane` the cursor can be on, counted from 0, top
    /// to bottom. None, the default, is a pane that is only read.
    ///
    /// With some, `j` and `k` in the pane go from one to the next, and scroll
    /// only past the first and the last. The brackets go two cells out from the
    /// line's text, so it starts with at least two spaces. A pane with a canvas
    /// or a picture has none: their lines are not where these are counted.
    fn pane_stops(&self) -> Vec<usize> {
        Vec::new()
    }

    /// For a stop that is several lines, such as a message: how many, from the
    /// stop's own down. A bar goes down them in place of the brackets, as down
    /// a block of rows, in the first cell of each, which is to be left blank.
    /// Default: `None`.
    fn pane_bar(&self, _stop: usize) -> Option<usize> {
        None
    }

    /// The stop the cursor is now on, by its place among `pane_stops`. Told when
    /// a key moves it, before the pane is drawn. Default: nothing.
    fn pane_at(&mut self, _stop: usize) {}

    /// A key on one of `pane_stops`, by its place among them. `sel` is the row
    /// the pane is about. `Flow::Continue` hands the key to `on_pane`.
    fn on_pane_stop(&mut self, _sel: usize, _stop: usize, _action: Action) -> Flow {
        Flow::Continue
    }

    /// The line above `column`, in place of the title above all of them.
    ///
    /// Asked for every column on every frame. If any answers, each column has
    /// its own first line and the dividers start beside it: the list's is
    /// `title` and `title_end` unless it answers too, and a column that says
    /// nothing has a blank one. Default: none, and the title is one line across
    /// the window.
    ///
    /// `k` from a column's first row goes to its header when that has a stop,
    /// `h` and `l` go along the stops of every column, `j` comes back down.
    fn header(&self, _column: Column) -> Option<Header> {
        None
    }

    /// A key pressed on a stop of `column`'s header: `Action::Activate` for
    /// `enter`, or a key of the screen's own. `stop` is counted as
    /// `HeaderItem::stop` says.
    ///
    /// A key answered with `Flow::Continue`, other than `enter`, goes on to
    /// the handler of the column under the header, so a key that works
    /// everywhere needs no arm here.
    fn on_header(&mut self, _column: Column, _stop: usize, _action: Action) -> Flow {
        Flow::Continue
    }

    /// The box under `column`, asked on every frame for `Column::List` and
    /// `Column::Pane`. Default: none.
    ///
    /// `j` past the column's last row goes into it, and nothing is typed yet:
    /// `h j k l` move the caret, and at the text's edges leave it, up to the
    /// column and down to `Dock::tools`. `i` or `enter` starts typing, where
    /// `enter` is a new line; `esc` stops. The rows above end where it begins.
    fn dock(&self, _column: Column) -> Option<Dock> {
        None
    }

    /// Told what happened in `column`'s dock.
    fn on_dock(&mut self, _column: Column, _event: DockEvent) -> Flow {
        Flow::Continue
    }

    /// A change the screen wants made to the text of `column`'s dock: an emoji
    /// picked somewhere else, or nothing left after a send. Asked on every
    /// frame, so answer once and then `None`. Default: none.
    fn dock_edit(&mut self, _column: Column) -> Option<DockEdit> {
        None
    }

    /// What could be written where the caret is in `column`'s dock, `before`
    /// being the text up to it. Default: nothing.
    ///
    /// Asked on every frame while the box is typed in. What is offered is in a
    /// menu over the piece it would replace, and letters are still text there:
    /// only the up and down arrows, `enter` and `esc` are the menu's. A pick
    /// is told like any other change (`DockEvent::Changed`). After `esc`
    /// nothing is shown for the same `Offers::from` until there was a frame
    /// with nothing to offer.
    fn offers(&self, _column: Column, _before: &str) -> Option<Offers> {
        None
    }

    /// The answer to a `Flow::Ask`, or `None` if it was abandoned.
    ///
    /// The screen is responsible for remembering WHAT it asked — `app` carries
    /// the text and nothing else. A screen that can ask more than one thing
    /// keeps a field saying which, the same way a pending confirm does.
    fn answered(&mut self, _text: Option<String>) -> Flow {
        Flow::Continue
    }

    /// The item picked from a `Flow::Menu` or a `Flow::Grid`, counted from 0, or `None` if it was
    /// closed without one. As for `answered`, the screen remembers what the
    /// menu was of.
    fn chosen(&mut self, _item: Option<usize>) -> Flow {
        Flow::Continue
    }

    /// `space` on line `item` of an open `Flow::Checks`, counted from 0: the
    /// lines as they are now. The rows are asked for again after it, so they
    /// can show what is on. `None`, the default, leaves the menu as it was.
    fn toggled(&mut self, _item: usize) -> Option<Vec<String>> {
        None
    }

    /// What item `item` of the open `Flow::Grid` looks like, in at most two
    /// cells. Asked on every frame for the items in sight and no others, so a
    /// picture that has to be fetched can be fetched when it is first asked for.
    fn tile(&self, _item: usize) -> String {
        String::new()
    }

    /// The column the keys are now in, or above, or in the box of. None on the
    /// tab strip. Told when it changes, before anything is drawn there, and the
    /// rows are asked for again after it.
    ///
    /// For what is shown only where the keys are, such as a `dock`. Default:
    /// nothing.
    fn keys_in(&mut self, _column: Option<Column>) {}

    /// For a row or a line of the pane whose menu is opened from a mark at the
    /// right of its column: the cells from that edge to where the mark begins.
    /// The `Flow::Menu` then ends there, under the mark, or beside it where
    /// there are not the rows under it, and never over the box under the
    /// column. In such a menu `h` and `l` close it, and `k` stops at the top.
    /// Default: `None`, and it begins where the row's text does.
    fn menu_at_end(&self) -> Option<u16> {
        None
    }

    /// Whether the screen draws the cursor itself, on a mark in the row or the
    /// line of the pane: no brackets go round that then. Default: false.
    fn cursor_drawn(&self) -> bool {
        false
    }

    /// Which row to open on. Default: the first.
    ///
    /// Asked of the screen rather than passed in beside it, because the screen
    /// is the only thing that knows which of its rows the answer corresponds
    /// to -- `github` run inside a repo wants that repo's row, and where that
    /// lands depends on which lanes it decided to open. A caller would have to
    /// reimplement the row walk to compute it.
    ///
    /// Clamped by `app` to the rows actually produced, and skipped past if it
    /// names a spacer, so a stale answer cannot put the cursor nowhere.
    fn initial_sel(&self) -> usize {
        0
    }

    /// Whether the keys start on the tab strip, where `h` and `l` are the tabs,
    /// and not in the list. Default: the list.
    ///
    /// Asked once, when the screen is first shown: one come back to has the keys
    /// where they were left. A screen without `tabs` starts in its list whatever
    /// it says here.
    fn opens_on_tabs(&self) -> bool {
        false
    }

    /// The command a person would type for what the screen shows, or for what
    /// `enter` would do on the row under the cursor.
    ///
    /// Shown in a box in the bottom right corner, whichever region has the
    /// keys, with the words the last key changed lit up. `y` copies it, and is
    /// then not sent to the screen, unless the command `asks`: a screen waiting
    /// on `y` to run it gets that key. Asked once a frame, so have it ready.
    /// Default: none, and there is no box.
    fn command(&self) -> Option<CommandLine> {
        None
    }

    /// Whether the columns are drawn flat or each in a card. Default: flat.
    ///
    /// Asked on every frame. A screen that answers differently from one to the
    /// next is drawn again whole.
    fn chrome(&self) -> Chrome {
        Chrome::Flat
    }

    /// The screen's type, as the compiler spells it: `github::prs::Prs`.
    ///
    /// For a test that holds only a `Box<dyn Screen>` and has to say which
    /// screen that is: one that presses every key on every screen an app can
    /// reach, and reports the ones it never got to. Not for drawing.
    ///
    /// Leave the default. It is built once for each implementor, so it names
    /// the real type, where a caller asking `type_name` of the box would get
    /// `dyn Screen`. `Host` forwards it, so a host answers for the tab showing.
    fn name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    /// Whether the list is drawn as boxes: each `group` row the box around the
    /// rows deeper than it, those with a `Card` (`Row::carded`) side by side in
    /// it, and `hjkl` going from each to the one beside it. False, the default,
    /// is a list.
    ///
    /// The rows and every index stay as they are in a list, so a filter and the
    /// keys work the same. `h` and `l` get to `on_action` only where there is
    /// nothing on that side, and leave the column if it does nothing with them.
    ///
    /// A box in a box is not drawn: a group under a group is a line. Under
    /// `Chrome::Framed` this column has no card and no header of its own, since
    /// the boxes are that. A picture, a detail and a block are not drawn, and
    /// rows do not glide.
    fn boxes(&self) -> bool {
        false
    }

    /// Whether `j` and `k` take the cursor from one item to the next, in a list
    /// with `Row::block`s: over all the rows of a block at once.
    ///
    /// True, the default: the cursor rests on a block's first row that can be
    /// picked, which is the row `on_action` is given, and has no band of its
    /// own. A block taller than the window is scrolled a row at a key until
    /// its end is in view, and only then left. False: the cursor goes row by
    /// row and keeps its band, and the bar still marks the whole block.
    fn block_step(&self) -> bool {
        true
    }

    /// Which SIDEBAR row to put that cursor on, if the screen has a view.
    /// Default: none, and the sidebar cursor stays where it is.
    ///
    /// Asked whenever `initial_sel` is, so `Flow::Retarget` can move either
    /// cursor. A sidebar is a column of dropdowns, and closing one from an
    /// option inside it moves every row below: without this the cursor kept
    /// its number and landed on a different control.
    fn initial_side_sel(&self) -> Option<usize> {
        None
    }
}
