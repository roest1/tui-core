# AGENTS.md — tui-core

The terminal UI framework under `font`, `dots` and `github`
([roest1/dotfiles](https://github.com/roest1/dotfiles)). Split out of `tui/reticle` on
2026-11-23 with its history. The entries below moved from dotfiles' `tui/CLAUDE.md` as they
were; trim them here.

## Layout

- `src/` — the framework. `term` (raw mode, alt screen, restore-on-panic, exit when the terminal closes),
  `nav` (the keymap), `columns` (how the width is divided, and what `<` and `>` do to it), `reticle` (the animated brackets), `screen` (what a
  screen provides), `host` (a screen that is several screens — the tab strip's
  other half), `textbox` (the bordered editor `Flow::Edit` opens), `pty_modal` (a real program, such as Neovim, in a
  bordered box over the screen, for `Flow::EditPty`), `width` (how many CELLS a string occupies), `app` (the loop),
  `menu` (a few things to pick from, beside what was pressed), `grid` (many small things side by side in a window,
  with a filter, for `Flow::Grid`), `tiles` (a list as boxes with cards in them, for `Screen::boxes`), `dock` (the box under a column that `Screen::dock` asks
  for), `edge` (the line and surface of a box, and the rounded button `pill` makes),
  `glide` (rows changing places), `image` (pictures, by kitty's graphics protocol, in the pane and on rows), `canvas` (a
  pane another program draws into), `filter` (what
  `/` narrows a list to), `command` (the command behind a screen, in a box in the corner), `footer` (the footer of a screen that names its keys one by one), `probe` (asks the terminal for its cell size, its colors,
  whether it speaks kitty's graphics protocol, and whether a symbol with U+FE0F, such as 🛡️,
  is one cell or two, which `width` then uses).
- `tests/pty.rs` — the event loop, driven through a real pty. The unit tests are of
  helpers; every bug the loop has had was in `app::event_loop`, which only this reaches.
  A change to the loop gets a check here. It waits for the screen to show something
  rather than sleeping, and a check that a key did NOT act uses a second key whose
  effect depends on the first. `cargo test --test pty -- <name>` runs one.
- `shots/run APP_DIR OUT_DIR` — screenshots of an app built on this checkout, as PNGs, with
  no terminal and no display. `examples/shoot.rs` is the terminal: it runs the app on a pty,
  plays the app's `shots/*.scene`, and writes HTML that Chrome turns into a picture. Run it on
  `main` and on a branch to see what a change does to github-tui and theme-tui. It draws what
  `width` believes, so it cannot catch a glyph wezterm draws wider. Beside each picture is
  the screen as text, and beside each scene a `.calls` file of what its stand-ins were asked;
  an app keeps both and compares them in CI (github-tui's `shots/check`). That only works
  because the run is the same twice: the clock is `SHOTS_NOW`, and a request the stand-in
  cannot answer fails the run instead of drawing an error state.

## Things not to undo

- **One picture protocol: kitty's.** The pane used iTerm2's until
  2026-12-03, and that was a negotiation, not an API: the terminal scaled the
  picture by rules this process could not see (asked for a 147x14-cell sheet,
  wezterm bound on the WIDTH and returned it ~31 rows tall, over every metric
  below it), and the whole PNG went down the pty again on every pane redraw.
  Kitty's protocol takes the box it is given, so `image::pane_box` works the
  box out from the PNG's own pixel size and the cell size, rows first and
  narrower if the pane is too narrow. A picture is sent once and placed by id
  after that. A terminal that does not answer kitty's query gets no pictures;
  the iTerm2 path was not kept as a fallback, because the only terminal here
  that spoke iTerm2's protocol also speaks kitty's, and two paths is two sets
  of terminal behavior to measure. The text region is still blanked after the
  picture is placed.
- **A row's picture is a kitty placement, deleted by id, never overwritten.**
  `Row::pictured` puts a picture before the label where the terminal answered
  kitty's support query at startup (`probe`), and nowhere else. Measured in
  wezterm 20260707 by screenshot, and each fact is load-bearing in
  `image::sync`: spaces written over a placement do NOT erase it, so every
  stale one is deleted by `(image id, placement id)`; placing an id that is
  already placed makes the picture vanish, so deletes always go first;
  `ESC [ 2 J` removes every placement but keeps the data, so `draw_frame`
  forgets the placements and the next frame places again without sending
  (kitty frees the data too, and says nothing, so anywhere but wezterm it is
  sent again: `image::cleared_in`); and
  given rows alone wezterm keeps the picture's pixel width, so both cells are
  always sent and a caller draws at `image::row_pixels()`. Rows are redrawn
  every frame, so `sync` diffs against the last frame and writes nothing when
  nothing moved. On the way out of the alternate screen every placement is
  deleted and every picture sent is freed (`d=I`), so a contact sheet is not
  left in the terminal's memory for the life of the tab.
- **A picture that scrolls with text is text** (`image::tiles`). It is lines of
  placeholder cells, each naming a piece of the picture, that a screen puts in a row's
  label or among a pane's lines. Those cells show nothing until the terminal has the
  picture, and a screen cannot send one, so `app` does it for every line it is about to
  draw (`image::before_line`), whether or not the row itself is sent again: that is also
  what says a picture is still in view, and the ones longest out of view are freed past
  `TILED_BYTES`. Only a terminal with placeholders gets these. A placement would have to
  be clipped by hand at the edge of the list, where text is clipped already.
- **The pane frees its last picture when it shows another.** A contact sheet
  is hundreds of kilobytes and there is one per font looked at, so
  `image::pane` deletes the previous one's data, not only its placement. Data
  freed is no longer counted as sent, so a row wanting the same picture sends
  it again rather than placing nothing.
- **A pane picture gets the rows it asked for, not all the text left over.**
  A six-row avatar used to sit at the top of the pane with its name thirty
  rows below it. The region is now `min(free rows, Image::rows)`, and the
  text starts under the box `pane_box` returned, which is shorter when the
  picture was wider than the pane.
- **A canvas says what changed, and only the rest of the screen is blanked.**
  `Screen::canvas` is for a pane another program draws, a Neovim in `github`. A pane
  redraw is a full clear, which would take that program's pictures with it at every
  cursor movement in the list, so `draw_frame` blanks around a canvas that is still in the
  same place (`keep`). It is drawn whole only where the region really was blanked: a
  resize, another pane or screen in its place, a detached child, a tab switch
  (`Outcome::Replaced`). The loop sleeps on the canvas's descriptor and the keyboard
  together (`wait`), so a program that draws when it likes needs no polling.

  It does not weaken `width::clean`. Text is cleaned and cut to the region, and a picture
  has to be one whole sixel, kitty or iTerm2 sequence that names no file
  (`canvas::is_picture`). `probe` keeps the terminal's name and attributes so the program
  behind a canvas can be told them; a question sent to the terminal while the loop runs is
  answered as keystrokes.
- **Every frame is held until it is whole** (`?2026`, at the end of the draw in `app`). One
  write is not one arrival: over ssh a frame comes in pieces, and the piece that cleared the
  screen was shown before the one that filled it. Nothing may write its own `?2026l` inside
  one, which would end it early.
- **A row is sent when it differs from what is there** (`Painted`). The brackets closing on
  one row sent all the others sixty times a second, over 300 KB/s of them. Whatever clears
  the screen or draws over the list clears `Painted` too.
- **Rows with an id are seen changing places** (`Row::moves_as`, `glide`), and only when
  `tick` brought the new order: after a key, the list is what the key asked for. Every step
  is the whole list in some order, because rows on a terminal cannot overlap. The cursor is
  the screen's: `Tick::Changed` leaves it on its line, `Tick::Retarget` sends it along. With
  the keys in the pane it goes with its row either way.
- **The command's box is beside the footer, over nothing, and does not follow what is in
  it.** `Screen::command` is for an app whose screens stand for commands worth learning, and
  an app that names none looks as it did. Laid over the list it would hide the ends of a
  log's newest lines. As wide as its text, it would move every word when one is added, so it
  has two widths and takes the second only for a command that does not fit the first.

  *The keys wrap before the command does* (`command::flow`): Riley's choice (2026-12-21), and
  it is why the footer's own line breaks are not kept beside it. Under 100 columns the footer
  goes above the box, because beside it there it would take more rows than both.

  *What a key changed stays lit until a key that changes nothing*, and not for a time, so an
  idle screen still writes nothing. `y` is the framework's only while there is a command, and
  is not in `nav`.

  *A command that `asks` is the screen's to run on `y`*, so the key goes to the screen, the
  footer does not offer to copy, and the box takes as many lines as the command has. Cut at
  five with `…`, it was agreed to by somebody who had not read the end of it.
- **A key in the footer is one the screen named, never a word cut out of its string.**
  `Screen::footer_items` is for a screen that wants its keys bright and what they do quiet,
  on a strip that is black in a dark theme (`app::shade`), two cells in from each end of it
  (`footer::MARGIN`), and one that names none is drawn as it
  always was, to the byte. The first word of each piece of a footer string is a key in
  `enter open` and is not in `could not send`, so the string is never taken apart. The
  framework's own keys are items too (`framework_keys`, `region_keys`), drawn like the
  screen's on a screen with items and said as the strings they were on any other. Beside
  items a region's keys are in few words (`brief_keys`): `hjkl navigate` once for the four
  that move, and then only the keys that do something else.

  *The strip's colors come from the terminal's two*, the key in the foreground and the
  rest part of the way to the surface: a grey picked from the 256 for a dark theme is white
  on white in a light one. *Items wrap whole*, where a string footer is cut. *A screen can refuse the
  strip* (`Screen::footer_strip`): the keys are then on its own background, which is the
  terminal's default and no color of ours.
- **`Screen::status` is in the window's top right corner, in the same cells on every screen.**
  It is for how old what is on the screen is, which is looked for without thinking, so where it
  is depends on nothing. It was at the end of the footer's last line first (#50, 2026-12-26):
  there the keys and the command's box had it on another row, or in a box about something
  else, by the window and by the screen. So the screen is told how wide the window is and
  nothing about what else is on the line, which gives way to it: the tabs, the pinned ones
  too, the title and its `title_end`, and the header of the column under the corner. On cards
  without tabs it is in the border.

  *Its words say it without the color.* A dot that is yellow when the data is old has to be
  learned, is lost on whoever cannot tell the two colors apart, and looks the same in a program
  that has stopped. A number that goes up and back is seen to be alive, in three cells. The
  words are the app's: it alone knows whether it is late, offline or told to wait.

  *It is not part of the frame.* The rest of that line is, and in it an age that counts on
  `Tick::Wake` would cost a clear a second. It goes through `Painted` like a row. Only a new
  width is a frame, because the rest of the line has another then.
- **What becomes of the framework's keys that do not fit is the app's to say, once.**
  `app::Settings::footer_keys`, given to `app::run_with`: `Cut` leaves them out from the first
  that does not fit on the footer's last line, and `Wrap` puts them on lines under it, which
  the list gives up. `Cut` is what `run` and `run_stack` do, so an app that says nothing is
  drawn as it was. It lost `- back` on the screens of an app whose own keys fill the line, and
  wrapped for everyone it takes a row from lists that had no such trouble (Riley, 2026-12-24).

  *Not a method of `Screen`.* An app answers the same on every screen, and one that forgot, or
  a wrapper that did not hand it on, would cut its keys with nothing to say so. What is one
  screen's own look stays there (`Screen::chrome`).
- **The two redraws are deliberate.** `app` redraws the row list per frame and
  the right-hand pane only when the *selection* changes, because a pane
  redraw is a full-screen clear and repaint. At 60fps that is megabytes a
  second down a pty for an animation the pane is not part of. See the header
  of `app.rs`.
- **The reticle must settle.** If `Reticle::moving()` never goes false, `app`
  polls on a 16ms timeout forever and the process spins at 60fps showing a
  static list. There is a test for exactly this.
- **`/` narrows the list, and a screen that says nothing still has it.** `app` filters the rows a
  screen returned and hands it `vis[sel]` — its OWN index — at the one boundary
  where the translation happens. So Actions, Branches, Orgs, Keys and the
  account screens all gained filtering in the commit that added it, without a
  line changing in any of them. Same trade as `Tick::Wake` and directional
  focus.

  **Substring, case-insensitive, ORDER-PRESERVING.** fzf did two things —
  matched loosely and reordered by score — and only the first is portable: a
  run list is newest-first because that is the question, and branches are
  grouped default-then-yours. A filter that reordered by score would answer
  "which matched best" over "what is going on here". Without ranking, a
  subsequence match is also worse than useless on short lists.

  **It is GitHub's syntax, and only where rows have fields.** `Row::field("author", …)`
  makes a list one that can be asked `author:mika -is:draft tide`: a space is AND, a comma
  in a value is OR, `-` is not, quotes hold a space. Those rules and no others, because
  people know them already. With no field on any row what was typed is looked for as it
  stands: a diff is full of `-1`, `"` and `x: u32`. There is no syntax error. A name nobody
  has is text, and half a word (`author:`) asks for nothing yet, so the list does not go
  empty on the way to the name. `tab` goes through what fits, and the line under the field
  names it before anything is typed.

  What this had to get right, each found by using it:

  **It opens the groups, and puts them back.** github-tui opens on a list of closed folders
  and `/` did nothing there, whatever was typed: a closed group lists nothing to look in.
  So a screen hands over its open flags (`Screen::folds`) and `app` opens them all for as
  long as there is something to look for. `esc` in the field puts the screen back as it
  was; `esc` after `enter` leaves open the group the cursor is in. The flags are kept per
  tab, because a tab can be left with a filter on. A group that is closed all the same
  stays listed, since dropping it would say there is no match in it.

  A list that sorts itself has no flags to hand over: by the time the filter goes its groups
  are in another order, and the wrong one would be left open. It opens and closes them itself
  (`Screen::searched`), and the cursor is found again by `Row::moves_as`.

  **The cursor lands on a row that matches by itself** (`first_found`). A group found by its
  name brings all its rows, and the first of them was the shell a program was started from,
  one key away from being ended.

  **A screen can be told what is left** (`Screen::narrowed`), and has to ask if it acts on
  more than one row. "Tick all" over a list narrowed to one ticked all five.

  **A heading's name brings its rows; the rest of the heading only when none of them
  matched.** Repos names every owner beside a folder, so looking for one of them brought
  everybody's.

  **The cursor lands on a LEAF.** Landing on the heading above the match meant
  the next `enter` collapsed that group instead of opening what you searched
  for — which is how the blank screen above was reached.

  **`esc` clears the filter before it pops the screen**, and the footer says
  so. Otherwise a key pressed meaning "show me everything again" throws away
  the screen you were on.

  **It looks in what is read.** Not in the colors, whose numbers are in every
  colored row, and for a line that goes on in the next row (`Row::part_of`) in
  the whole line.

  With no filter on, the footer's last line names `/`, on every screen: a key nobody is
  told about is not there. A filter in force is named in the footer when the field is closed. A list
  quietly hiding rows is the worst thing a filter can do.
  **In the sidebar it is asked for** (`Screen::sidebar_filter`). Most sidebars are a few
  controls, and `/` there is about the list. One that lists what there is to open is
  searched itself: `/` narrows the column the cursor is in, each has a filter of its own, and
  the footer names both. `Frame::side_sel` is then a position in what is left, and the
  screen gets its own index through `on_side`, as `on_row` does it for the list.
- **`zh` and `zl` go sideways, in every app** (`Action::ScrollLeft`, `ScrollRight`). They are
  scaled_markdown.nvim's keys for a wide block, so a document has the same ones in the editor
  and in an app. `H` and `L` were not taken: an app has them for itself (github-tui's Actions
  opens the log with `L`). A screen can no longer bind `z`: it is a prefix, as `g` is.
- **`nav` has exactly two tables, and the mode lives there.** While a field has
  the keyboard a bare character is TEXT; otherwise it is `Action::Key(c)`.
  That is the whole reason filtering needed a framework change rather than a
  screen one — `o`, `r`, `b`, `e` would otherwise fire on the first letter of
  anything typed. `app` sets the mode from the frame on EVERY iteration rather
  than tracking it, so a push, pop, detach or tab switch cannot leave the
  keymap wrong; that failure would be silent and total.

  ctrl-c leaves from inside a field, because a field you cannot get out of is
  the one way this traps someone. ctrl-u clears it (PageUp outside). Arrows
  still navigate, so "type a bit, arrow down, enter" works.
- **The text box makes the drawing safe, never the text.** `Flow::Edit` opens on what is
  there now, which can be a stranger's: a pull request's body. So `textbox::shown` draws
  each control character as one visible cell, and what is saved is what was there. Cleaning
  the text instead would change a body nobody edited. Everything in it is measured by
  `clusters`, a character with what is drawn on top of it, so the cursor, the wrapping and
  the border agree.

  *What is masked is pasted as it is*, line breaks and tabs included, less the line break a
  copied line ends in. A key flattened to one line was saved, and bullets do not show it.

  *While it is open there are no pictures*, on rows, in the pane or on a canvas, because a
  picture is drawn over text. A canvas is treated as not there, so closing the box draws it
  whole. A key typed in the box redraws the box alone.

  *While it is open the footer is blank*, and as tall as it was. The box's border names its
  keys; the screen's would be typed into it.

- **`Tick::Retarget` is for a screen that moves itself.** A menu that switches tabs closes
  first, so there is no key left to answer `Flow::Retarget` to. `Tick::Changed` left the
  cursor at the old tab's position: "Go to PR #208" landed on #214, and `enter` acted on it.
  Either Retarget clears the filter and the sidebar cursor when the tab is another one.

- **A row a screen sends the cursor to lands near the top, a row a key moves to at the edge**
  (`landed`, `scrolled`). `n` in github-tui's diff left the next file's name on the last line
  and its changes under the window. A row already in view moves nothing, which is what closing
  a group from inside it needs. A cursor that goes along with its own row (`Row::moves_as`) was
  not sent anywhere, or a list that sorts itself would leap when the row crossed the edge.

- **`Flow::Ask` is screen-driven, and smaller than expected.** Filtering means
  the same thing everywhere so the framework does it; a VALUE only the screen
  knows what to do with comes back via `Screen::answered`, and the screen
  remembers what it asked — `app` carries the text and nothing else.

  One line, for IDENTIFIERS: a branch name, a secret's name, an environment.
  Anything longer already has a better answer, and finding that out is what
  made this small: **`gh pr create` and `gh pr edit` prompt for a title and
  body themselves**, on the real terminal, through `Flow::Detach`. The text
  widget was never the thing blocking PRs; filtering was.

  An empty or abandoned answer runs NOTHING. `--delete ""` is not something to
  find out about afterwards.
- **hjkl moves between REGIONS, not just within the list.** `Tab` used to be
  the only way to reach the strip, and a key whose whole job is changing what
  the other keys mean is a mode — the thing the nav contract exists to avoid.
  Riley's word for the fix was a smart TV, and it is the right model: the EDGE
  of a region is the door to the next one.

  `k` on the first row goes to the strip; `h`/`l` there change tab and `j`
  drops back in. `l` on a row with nothing to expand goes right into the pane,
  where `j`/`k` scroll it and `h` comes back.

  A screen opens with the keys in its list, or on the strip where it says so
  (`Screen::opens_on_tabs`, `Host::opening_on_strip`): a level come to for one of its
  tabs otherwise costs a `k` every time. Only the first time it is shown.

  **The rule that keeps the screens out of it: a direction acts within the
  region, and when it cannot, focus moves instead.** For `h`/`l` that is read
  straight off `Flow::Continue`, which already meant "nothing happened" — no
  screen had to change to take part.

  Two things this forced, both of which were wrong before and invisible:

  **`Action::Open` is not a synonym for `Activate`.** The github screens mapped
  `Activate | Open` together, so `l` on a run drilled into its jobs and the
  pane beside it could never be reached. `l` now only ever expands or moves
  right; `enter` does the thing. `Menu` takes `Activate` alone, because a
  second key that runs a delete is the one place an extra way to act is a cost.

  **Focus enters the pane whenever one EXISTS**, not only when it overflows.
  Gating on scrollability was the first attempt and it reads as a dead key: on
  a run whose body happens to fit, `l` silently did nothing — exactly the "why
  won't it move" the model is meant to remove. The divider lights up and the
  footer changes, so the move is visible either way.

  **In the pane the screen has `h` first** (`Screen::on_pane`), and the pane is left on
  `Flow::Continue`, as with `enter`. github-tui's documents have links side by side on a row:
  `h` goes back along them, and leaves from the first.

  Only the focused region wears the reticle brackets, and each region states
  its OWN keys in the footer — the screen speaks for the list alone, since a
  footer still advertising `enter runs it` while the keys were talking to the
  pane is the kind of small lie that gets believed. A pane whose stops take another key, or
  where `enter` does not pick, names its own (`Screen::pane_stop_keys`).
- **`tui_core::width` measures CELLS, and the emoji ban it replaced was a bug
  fix pointed the wrong way.** Emoji were kept out of every fixed-width column
  because `✅` is one `char` and TWO cells, so a column of them drifted. That
  was arithmetic, not a reason to lose the one thing in a dense list you can
  find without reading — so the layout counts cells now and the glyphs are
  back: `✅ ok` / `❌ fail` badges, a 🔒 on a protected branch, and a glyph on
  every tab.

  `width()` skips ANSI escapes (characters in the string, nothing on screen),
  returns 0 for combining marks, variation selectors and what is joined to the emoji
  before it (`width::joined`: a family, a flag of tags, a skin tone), and 2 for the
  emoji-presentation ranges and for Chinese, Japanese and Korean text, which
  comes in other people's titles. The ranges are written out rather than
  approximated because `↑` (2191) and `⭐` (2B50) are NEIGHBOURS of each other's
  blocks and are one and two cells respectively — an approximation that swept
  up a whole block would break the branch table's arrows. **Measured, not
  assumed: `⏭` is NARROW** (so the skip badge uses `⏩`), which is why the bash
  version wrote `"⏭ "` with a trailing space.

  **This confusion has now bitten three times in one session** — twice in a
  test and once in the pty harness — always the same way: `str::find` returns
  BYTES, `chars().count()` returns CHARACTERS, and neither is what the terminal
  does. If you are asserting alignment, assert `width::width`.
- **`Tab` is bound to nothing.** It moved the tabs for one commit, and that
  was wrong for the reason the whole directional model exists: a key whose only
  job is reaching a region is a mode by another name. Keeping it as a shortcut
  sounds harmless and is not — it is a second way to express one thing, so it
  is a second thing to learn, document and keep working. `k` off the top row
  reaches the strip and `h`/`l` move along it. The `Host` footer says so, since
  there is no key to discover.

  *`space` among boxes is the one exception.* `l` there goes to the next box, so from any
  but the last in a row no direction leads to that box's own pane. `$` does, but as the end
  of a line it is not looked for when the thing wanted is this box's buttons. `enter` was
  rejected: it is what a box is for, and would take two presses. The screen has `space`
  first, and the footer names it.
- **A column can have a header, and its stops are walked like tabs.** `Screen::header` puts a
  line above each column where the title was, so a screen names each column in that column
  and does not have to work out where the divider is. A `HeaderItem::stop` is something
  `enter` acts on: `k` from a column's first row reaches its header, `h` and `l` go along
  the stops of every column as one line, `j` comes back down. It is the tab strip's model,
  for the same reason: a thing reached by direction and `enter` needs no key of its own to
  learn. A stop is drawn whole or not at all, and one that is not drawn cannot have the keys.

  *`gg` then `k` is the header, whatever came in between.* A screen that reads older rows
  near the top lists them above the cursor as soon as `gg` lands, so by itself `k` went to
  one of those, and a long conversation had to be read to its start to reach its header.
  Any other key in between and `k` is a row again.

  *`0` and `$` are the ends*: the first and last stop on a header, the leftmost and
  rightmost column anywhere else. With `gg` and `G` any corner is two keys away. They are
  the framework's, so a screen cannot bind them.

- **Cards are asked for, because they are paid for in columns.** `Screen::chrome` answers
  `Chrome::Framed` and every column is a card of its own, `╭─╮ │ ╰─╯`, lit for the column
  with the keys. A card is lifted off the background and a card in it off that
  (`app::surfaces`), and what is between them is the background. Rejected (Riley,
  2026-12-24): the gaps on the footer's black, with the cards on the background. The gaps
  were then the strongest shapes on the screen and stood in front of the cards. The footer
  keeps its strip. What is drawn in a card goes through `edge::on` or `app::laid_on`, or a
  reset in it opens a hole in the card; a canvas is the exception, because the program in it
  draws on the terminal's own background. A terminal that does not say its colors gets
  outlines. A border is two cells of each column that hold
  nothing, and a least width (`columns.rs`) is of what is read, so cards need a wider window
  before they stand side by side: three from 104 cells where three flat columns fit in 98,
  two from 84 and not 80. Measured in `app::tests::what_a_card_costs`: at 140 cells the list
  and the pane are three narrower each, at 100 the sidebar is gone, and at 80 one card has
  the window. A screen laid out for eighty columns would lose its pane to a default, so the
  default is `Flat`, which is drawn as it always was.

  *A card costs a list two rows*: the bottom border is the row a flat list leaves blank
  over the footer, and the top border and the line under the header are new. Rejected (Riley,
  2026-12-23): writing the header in the top border, and a dock's toolbar in its bottom one,
  which saves those rows. What can be pressed does not sit on a line.

  *`Chrome::Ruled` is flat with a line under the headers*, from edge to edge as under a tab
  strip, for one row of every column. Without it a flat header is the first line of what
  is under it, and is read as one of the rows.

  *`app::seat` is the one place that knows a card has a border.* Rows, a pane and its
  picture, a canvas and a header are each given their cells from it. Anything new that is
  drawn in a column, or takes rows from one, takes them from its `inner` there: a second
  sum of the same cells is how a row gets drawn on a border.

- **A column can have a box to write in under it, and the framework owns what is written.**
  `Screen::dock` puts a text box across the bottom of the list or the pane, and the column's
  own rows end where it begins: `app::above` is the one place that says so. The box has the
  bottom of the column's `inner` (`app::seat`), so in a card it is inside the border. The
  text and the caret are the loop's, one of each to a `Dock::key`. The screen says what the box opens on
  when the key is new, is told every change (`DockEvent::Changed`) and so keeps the draft
  without ever handing it back. A screen that returned the text on every frame would be a
  second owner of it with no caret, and one of the two copies would be wrong after each key.
  What the screen wants changed it asks for (`Screen::dock_edit`): an emoji at the caret,
  nothing left after a send.

  *A column at its end stays at its end while the keys are in its box* (`app::followed`).
  A list scrolls for its cursor, and the cursor is on the message that was last when the
  keys went down to the box, so the answer to what was sent from it came in behind it. The
  cursor goes on to what came after, by `Row::moves_as`, and only then: with the keys in the
  list the next one is about the row under the cursor, and a reaction meant for one message
  would land on another. Rows without an identity are left where they are.

  *`Dock::raised` fills the box* with the background part of the way to the foreground
  (`app::RAISED`), lighter in a dark theme, so it stands over the rows where a border
  alone is an outline on them. The surface ends at the line exactly, which a border drawn
  through the middle of its cells cannot do: filled with the box, half a cell of the
  surface is outside the line, and filled between the lines only, the gap is the screen's.
  So the line is block elements on the edges of cells (`edge::RAISED`): the inner quarter
  of the border's cell down each side, and the outer eighth of a row of the surface across
  the top and bottom, which come out one thickness because a cell is twice as tall as
  wide. Rejected (Riley, 2026-12-23): the filled border, for the band outside the line,
  and an eighth on every side, a hair down the sides and a bar across. The left side is
  U+1FB87 from Symbols for Legacy Computing, which WezTerm draws itself (seen 2026-12-23).

  *Where the terminal draws pictures in text the whole line is pictures* (`edge::Pictured`).
  A rounded corner is three colors in a cell too, the screen outside the curve, the line
  and the surface inside, and a picture has them. Each corner is two cells of text
  (`image::tiles`) and each side one cell repeated, drawn here pixel by pixel and sent as
  a PNG `image::png` writes, so a piece is erased and redrawn with its row like any other
  text. The sides are pictures as well as the corners because glyphs do not keep one
  thickness: at a cell 10 pixels wide WezTerm draws a quarter block from the right as 2
  pixels and from the left as 3 (seen 2026-12-23), and the corners made the step plain. A
  picture's line is an eighth of the cell's height on every side. A terminal without
  pictures in text has the glyphs and square corners.

  *Of two boxes one can be drawn and the other quiet* (`Dock::quiet`): a line of the screen's
  words where its text was, and no border or toolbar. The box is that of the column the keys
  are in, or were in last (`Frame::wrote`), so it also says where a letter would go. The
  quiet one keeps its rows. Rejected (Riley, 2026-12-23): taking it off the screen, because a
  list at its end then moves by a box's height at every `h` and `l`, and because what was
  written in it is out of sight. The screen writes the line, since only it knows what is
  waiting there: a draft, or files picked for a message.

  *`pill` is a button with rounded ends*, two pictures of one cell each made the same way.
  It is as wide without pictures, where its ends are square, so a toolbar is laid out once.

  *A faint line parts the text from the toolbar* where the column has `dock::RULED_FROM`
  rows. In a shorter one the row it takes is worth more to the messages over the box.

  *`enter` is a new line.* A message is as often three lines as one, and without a keyboard
  protocol this never turns on, a terminal sends the same byte for shift-enter as for
  enter, so one of the two had to be reached another way. Sending is `enter` on a stop of
  the toolbar, where `j` from the last line lands, and has no key of its own (Riley,
  2026-12-23): a chord that does what two keys already do is one more thing to learn.

  *There is no vim in it.* With nobody typing, the box has the keys everything else has:
  `h j k l` move the caret and leave at the edges of the text, `gg G 0 $` are its ends, `i`
  or `enter` types and `esc` stops. A second set of motions (`w`, `b`, `dd`) would be a
  second thing to learn and to keep working, and whoever wants an editor has one: a stop
  that answers `Flow::EditPty`. `j` past the last row comes in NOT typing, or a `j` held
  down would write `jjjj`.

  *What could be written at the caret is offered over it* (`Screen::offers`), such as the names
  after an `@`. The screen is given the text up to the caret and says which piece of it a pick
  would replace, and the box has the rest: the place, the cursor, the write. It is not a
  `Flow::Menu`, which has every key: letters are still text here and narrow the names, and
  only the arrows, `enter` and `esc` are the menu's. `esc` closes it for that one piece, or
  the next letter would open it again. It is always over the piece, never under, where the
  rest of the box is, and over the lines written before it.

  *It ends half a row into the box* (`Edge::bottom_over`), and the box's top line goes on up
  to its sides (`Weight::Lapped`). Rejected (Riley, 2026-12-27): ending over the whole box,
  where the two lines lie along each other and a piece on the third line is three rows away.
  Without pictures a cell cannot have both lines, so the menu's sides cut the box's there.

  *A piece of the text can be drawn as something else* (`Dock::stands`): `<@U1>` as a name. It
  is a cluster, like a joined emoji, so the caret, the wrapping and `backspace` take it whole.
  Rejected: the name in the text and the ID beside it. A draft is kept as text, and one read
  back would have lost which names were picked and which were only typed.

  *An `alt` chord is never text*, in a dock or in any field: while typing it is told to the
  screen (`DockEvent::Key`), so a shortcut for an emoji works in the middle of a sentence.

- **A menu opens beside what was pressed, and has every key while it is open.** `Flow::Menu`
  is answered through `Screen::chosen`. It is for a choice read at a glance, such as which
  workspace: a list long enough to search is a screen to push, which has `/`. It goes under
  a header stop or a row and over a dock, and to whichever side has room when the first has
  not. The place is worked out on every frame (`Menu::place`), so a resize moves it.

  *From a pane's stop its text is in the column the stop's is* (`STOP_TEXT`), so a menu can
  carry on the columns of the lines it opened from. In a window with one column there is no
  room left of the pane, and it is a cell or two to the right.

  *The footer keeps its rows while a popup is open* (`Foot::as_tall_as`). A popup has fewer keys
  to name, and in the row that freed the screen behind it moved.

  *`k` from its first item closes it*, as `k` from a first row leaves a list, so `esc` is
  not the only way out. A key it has no use for does nothing: passed on, `d` would act on a
  row the menu hides.

  *A pane stop of several lines* (`Screen::pane_bar`) wears the bar a block of rows
  does, not brackets: a message is read the same way in a list and in a pane.

  *One opened from a mark at the right of a row* (`Screen::menu_at_end`) leaves the screen's
  cursor on the mark (`Screen::cursor_drawn`), so it reads as the mark held open. It is
  closed sideways, or by `esc` or `-`, and `k` stops at its top: walking the choices should
  not shut it. It sits left of the mark and slides up to end above the box under the
  column, since under the mark it would cover the box.

  *Many things told apart by sight are a grid* (`Flow::Grid`): a window over the middle of
  the screen, tiles of two cells side by side, `h j k l` between them and `/` to find one by
  any of its names. Two thousand emoji are two thousand rows of a list. What it finds is
  best match first, where a list keeps its order: tiles have no order that means anything.
  `k` from its first row does not close it, since it stands beside nothing. Each tile is
  written at its own column (`Grid::draw`), so one a terminal draws wider than `width` says
  moves no other. `Screen::tile` is asked only for the tiles in sight, on every frame.

  *Pictures under it are not placed*, a row's one by one and a pane's whole. A terminal
  draws a picture over the text of its cells, so the menu would be under them.

- **A program that fails keeps its box until a key.** `Flow::EditPty` closed the box when the
  program ended, whatever it ended with, so a Neovim that could not start was a key that did
  nothing. One that ends with an error before it was given a key, or cannot be started, now
  leaves what it said on the screen (`pty_modal::State`). After a key an error is an answer:
  `:cq` closes it, as before.

- **`Split::SidebarListPane` is a sidebar, the list and a pane, and gives them up from the
  left.** `<` hides the sidebar, then the list, and `>` brings them back one at a time. A
  window too narrow for three drops the sidebar by itself. A key in the pane goes to
  `Screen::on_pane` first, so a screen can give the pane keys of its own; one that answers
  `Flow::Continue` gets what it always got.
- **`Split::Sidebar` is TWO row regions, and `hjkl` crosses them.** Filters
  left, list right — the inverse of `ListPane`, and the shape of the Issues and
  PR mocks. `Screen::sidebar()` and `Screen::on_sidebar()` are the second pair;
  split in two rather than passed a region so a screen cannot read an index
  against the wrong list, which is the one mistake here that would act on a row
  nobody was looking at.

  **`l` opens what it can and crosses when it cannot**, which is the same edge
  rule as everywhere else and is load-bearing here: every row in the PR sidebar
  is a dropdown, so without the second half `l` toggled dropdowns forever and
  the list was unreachable. An open control has nothing left to open, so `l`
  moves on.

  `draw_rows` measures `indent` from the region's `x0`. It did not for one
  commit and the main list drew straight over the sidebar.
- **Forward EVERYTHING from `Host` that a screen says about itself.** This has
  now been got wrong THREE times in the same way — `split()`, then
  `sidebar()`, then `answered()` — and none of them looked like a forwarding
  bug from the symptom: a table with no names in it, an empty left column, and
  a question that opened a field, took the text, and did nothing with it.

  The rule is now stated on the trait itself, in `screen.rs`: **a method with a
  default body is a method `Host` has to forward.** The default is exactly what
  makes these quiet — a host answering for it compiles and runs. The required
  methods are safe, because a host missing one would not build.
  `host::tests::everything_comes_from_the_active_tab` covers the whole set
  rather than the method that broke, and adding a defaulted method to `Screen`
  means adding a line to it in the same change.

  The third one took a while to see because `Menu` had been the only thing that
  asked, and a `Menu` is PUSHED rather than hosted — so `Flow::Ask` worked
  everywhere it had been used, right up to the first hosted screen that asked
  for itself.
- **Two columns only where two fit; otherwise the one with the keys.** Under 80 columns a
  list and its pane take turns, and `l` and `h`, which already went between them, are how.
  A sidebar gives way sooner, when the list would have under 60: the titles are what the
  screen is for, and at 80 they were `#2…`. `columns::Columns::of` decides it all, and is
  compared with the last frame's answer, so nothing that can move the divider has to
  remember to redraw.

  *A region with the keys is on the screen.* A column put away with `<` comes back when the
  focus lands in it, by `h`, `/` or `j` from the strip, at one place in the loop.

  *`enter` in the pane is the pane's*, on every screen: it takes the window and gives it
  back. It went to the row in the list, which in `github` opened the menu that edits a
  repository's description from its README. `-` and `esc` from a pane with the window go to
  the list, not past it.

  *`<` and `>`, not a ctrl chord.* Riley asked for ctrl-shift-h and l (2026-12-16). WezTerm
  with panes keeps ctrl-h and ctrl-l, ctrl-shift-l is its debug overlay, and ctrl-shift-h
  arrives as ctrl-h.

  *The left column is there, fitted to its rows, or not there.* At most two fifths of the
  window and 52, and it does not shrink by itself (`Room::fit`), or every group closed would
  move the divider. There was a third, wider step for a day: Riley tried it and no list
  ever needed it (2026-12-16). A screen that would rather wrap its rows than have them cut
  asks `app::list_label_cells`.

  *The footer names the key*, `< collapse` or `> expand`, on its last line with `- back`. It
  was left out at first, and a key nobody is told about is not there.

- **A label starts three cells in: the bracket and a space on each side.** It was seven, so
  the opening bracket could spread as far as the closing one, and Riley saw what that was
  on screen: an empty strip down every list (2026-12-16). It starts from the edge now, and
  the closing bracket carries the motion.

- **A table gives up columns before names, and all its rows the same ones.** `Row::spare`
  says which, in order. Worked out from every row, not only those on the screen, or
  scrolling would move the columns.
- **The active tab is always on the strip.** Cut from the right, a narrow window showed no
  tab as picked; now the ones before it go.
- **`Screen::split()` picks the layout, per screen.** `ListPane` (the default),
  `Full`, or `Sidebar`. The shapes genuinely differ: a workflow run is a short list with a
  long story beside it, where a branch list is a TABLE — seven facts per row
  and nothing a pane could add. A `Full` screen is never asked for a pane at
  all, so it need not implement one usefully.

  **`Host` must FORWARD it**, because the layout belongs to the tab rather than
  the strip above it. Forgetting that made `Split::Full` silently do nothing:
  the host answered for the default and the table's badges, packed into a
  52-column sidebar, truncated every branch name to nothing. There is a test.
- **`Row::badges` is a VEC, and it does not self-align.** One badge could only
  hold the last of a table's seven columns. `app` packs them against the right
  edge, rightmost last so a screen listing them in reading order gets that
  order on screen — but it does not align them. A screen that wants COLUMNS
  pads each value to a fixed width itself, because it knows its own data and
  `rows()` deliberately does not know the terminal width.
- **Tabs are for siblings; the stack is for drilling in.** `tui_core::Host` owns
  one `Screen` per tab and forwards to the active one, so a screen does not
  know it became a tab — `Actions` was written before tabs existed and is a tab
  now, unchanged. `h`/`l` on the strip move along; `Flow::Push` from inside a
  tab opens over the WHOLE host and `q` returns to the tab you left.

  Six things about one repo are not six levels deep. A stack would make Issues
  → PRs a pop and a push through a hub that exists only to be passed through.

  **A one-tab strip is a title that cost a row**, so a level gets a `Host` only
  once it has two real screens. The user level has four and an org has three;
  the REPO level has one ported of six designed, so enter on a repo still
  pushes `Actions` directly. It becomes a `Host` in the commit that adds the
  second repo screen, and nothing else changes.
- **`Host` remembers each tab's cursor, and `Flow::Retarget` is how.** A tab
  switch replaces every row, so `app` cannot carry the selection across —
  clamping a 40-row position into a 3-row tab lands somewhere arbitrary.
  `Retarget` makes `app` re-ask `initial_sel`, which the host answers with the
  mark it saved on the way out. `app` never learns what a tab is.
- **The pane does not reserve an image region it has no image for.** It used
  to, unconditionally, which pushed every TEXT-ONLY pane to the bottom of the
  screen under a rule that separated nothing from nothing. Invisible while the
  only screen here was `font`'s specimen; wrong for `dots`, wrong for all of
  `github`. The rule is a SEPARATOR and appears only when there is something to
  separate. The image path's arithmetic is unchanged.
- **`Screen::initial_sel` is asked of the screen, not passed to it.** `github`
  inside a repo opens on that repo's row, and which row that is depends on
  which lanes the screen decided to open — a caller would have to reimplement
  the row walk to know. `app` clamps the answer to the rows actually drawn and
  skips a spacer, so a stale one cannot park the cursor in a blank row, which
  is the one place navigation otherwise never lands.

  **`app` asks PUSHED screens too, and that was a bug for one commit.** The
  push path hard-coded `sel: 0`, which was invisible for as long as nothing
  overrode `initial_sel` and then silently wrong for the first screen that did:
  drilling into a failed run opened on the run's first job instead of on the
  step that failed. Both paths go through `start_sel` now.
- **`Tick::Wake(Duration)` is the third clock, and it exists because `Busy` is
  a FRAME clock.** `Busy` means "look again next frame", which is right for
  work that lands in milliseconds — the font browser rasterising a specimen —
  and wrong for a network round trip. A nine-minute workflow run reported as
  `Busy` would spin the process at 60fps for nine minutes to notice an event
  that can only arrive on a five-second boundary: the laptop fan `app`'s
  blocking poll exists to avoid, reintroduced by the one screen that most needs
  to stay quiet while it waits.

  So the SCREEN picks the clock, because the screen is what knows which kind of
  work it started. `Wake` is a floor on how long `app` may sleep, never a
  ceiling on how often it may draw — an animating reticle still outranks it, or
  a refresh would make the brackets stutter. `app::tests::a_slow_clock_does_not_become_a_frame_loop`
  pins all three orderings, and the measured result is the point: the Actions
  screen emits **zero bytes** over twenty idle seconds on a repo whose runs have
  all finished.
- **The pane DOES NOT SCROLL, and a log is the one thing whose end matters.**
  `draw_pane` cuts whatever does not fit and says nothing, so a four-hundred
  line body in a forty-row pane loses its own tail — which for a failed run is
  the summary and, worse, the error. This is easy to forget because every
  previous log view in this repo could scroll: fzf's preview took the mouse and
  a pager scrolls by definition, so "print it all" was always available before.
  It is not here.

  So `render::tail_budget` divides the room among the failed steps and each gets
  a TAIL, with a marker naming how much it hid and which key pages the rest.
  What survives a pane too small for everything is the STRUCTURE — the step
  names and the summary — because those answer "is it green" and "which step",
  and a tail of four lines answers neither.
  `render::tests::a_body_never_outgrows_the_pane_it_was_given` asserts the fit
  at five pane heights; the first draft showed the runner installing chromium
  and hid the assertion that failed.
- **Do not add keys to `nav` for one screen.** `Action::Key(char)` is the escape hatch, and
  it exists so the shared table stays shared.
- **Every `Flow` goes through `app::apply`.** There were four copies of that match, one
  per handler, and they drifted: a sidebar pick returned `Flow::Dirty` and the list beside
  it was never re-read, so `enter` opened a row other than the one drawn. A new place that
  asks a screen something calls `apply` with the answer.
- **The row under the cursor is an `Option`.** A filter that hides every row leaves
  `None`, and nothing row-addressed is sent to the screen. Falling back to row 0 let a key
  act on a row that was not on screen.
- **The mouse is not captured.** Nothing reads it. Capturing it woke the loop on every
  pointer movement (about 2KB redrawn each), blocked text selection and left the wheel
  dead; uncaptured, the terminal sends the wheel as arrow keys.
- **Pastes are bracketed, because the mouse is not captured.** A middle click pastes now.
  Unbracketed, each pasted letter is a single-key action; bracketed, the paste is one
  event, typed into an open field (first line only) and dropped everywhere else.
- **A frame is assembled in a `Vec` and written once.** Not a `BufWriter`: a panic restores
  the terminal and then unwinds, and a `BufWriter` dropped on the way out flushes its
  half-drawn frame over the panic message.
- **Only time spent animating steps the reticle.** Counting the wait for a key spent four
  frames of travel at once, so a single keypress never showed the spread opening.
- **WezTerm is asked whether it draws placeholders, not judged by its date**
  (`probe::VIRTUAL`). It was the date, and the stock nightly of 2026-12-21, which cannot
  draw them, has the same one as the first fork build that can. The test is a placement
  with `U=1`: only a terminal that does not know `U` moves the cursor for it.
- **The probe's deadline is a second, and DA1 ends it early.** A reply that arrives after
  the deadline is read by the event loop as keystrokes.
- **A tab that answers `Flow::Retarget` gets its mark dropped.** `Host::initial_sel`
  prefers the cursor it remembered, so a hosted screen that asked to move its own
  cursor (a group it closed, a row inserted above) was handed the old position
  straight back. The same screen pushed instead of hosted worked.
- **The cursor never rests on an unselectable row.** `app` settles it at the top of
  every frame: up to the nearest selectable row, down only if there is none above.
  A screen that closed a group from a child and answered `Flow::Dirty` used to leave
  it on the blank row underneath: no brackets, an empty pane, a dead `enter`.
- **What a screen draws cannot drive the terminal.** Every title, label, detail, badge,
  pane line and footer goes through `width::clean` on its way out: colours survive
  (`ESC [ … m` with only digits, `;` and `:`), every other escape sequence and every
  control character is dropped. A screen draws text it was handed (a pull request's
  title, a line of a CI log), and `ESC ] 52` in that text set the clipboard. It is an
  allowlist in the draw path so that no screen has to remember, and
  `a_screen_cannot_drive_the_terminal` holds it.
- **`Flow::DetachIn` exists so nothing has to go through a shell to change directory.**
  `gh pr checkout` acts on the repository it is standing in and has no flag to be told
  otherwise. The alternative was `sh -c 'cd … && exec …'`, which is the shell `Detach`
  promises nothing goes through, and it is what the confirm pane then showed.
- **`initial_side_sel` is asked wherever `initial_sel` is.** A sidebar is a column of
  dropdowns; closing one from an option inside it moves every row below, and
  `Flow::Retarget` could only say where the MAIN cursor belongs.
- **A detached child owns ctrl-c.** `detach` holds a do-nothing SIGINT handler while the
  child runs, or stopping the child kills the TUI with it. A handler, not `SIG_IGN`,
  which the child would inherit.

## Sharpness, and where it comes from

A picture is scaled by the terminal to fit the cells it is given, so a
canvas that is not already the right number of PIXELS gets resampled — and
resampled text is blur. `tui_core::probe` asks the terminal for its cell size
(`CSI 16 t`) at startup and the canvases are built at exactly
`cols x cell_w` by `rows x cell_h`, so the image is drawn 1:1: `pane_box`
gives such a canvas exactly `cols` by `rows` cells.

Nothing about the rasteriser was ever the problem. Verified by rendering
against a terminal that reports a 21px cell and checking the canvas comes back
at 21.00px per row.
## Left-column layout

Five slots, and three of them exist because the first version got it wrong:

- **label** — bold when the row is a `group`, so headers read as headers with
  no glyph needed to say so.
- **detail** — dim, and it starts a full `SPREAD_ROOM` past the label. That gap
  is not padding: it is exactly where the reticle's closing bracket reaches at
  full spread, and without it the bracket landed on the value —
  `[ nvim.editor ]etBrainsMono…`.
- **badge** — RIGHT-ALIGNED to the pane edge, with everything before it
  truncated to fit. Trailing it after a variable-length name put `GOOD` at a
  different column on every line and pushed the longest ones across the
  divider into the pane.
- **rules** — `Row::rule(label, color)`, a line drawn across the list however wide it is.
  Never dashes in a label: `rows()` does not know the width.
- **spacers** — `Row::spacer()`, skipped by navigation. A cursor that can rest
  in a blank row turns a grouping device into a pothole.
- **band** — a background the width of the region, behind the row under the
  cursor. Brackets say which region has the keys; the band says which row is
  picked, so a region without the keys keeps one, dimmer. It is put back after
  every reset in the row (`app::on_band`), or it has a hole after each piece.
- **bar** — a `┃` down the left edge of every row of the block under the cursor
  (`Row::block`), in place of the brackets and, while `j` and `k` go block by block
  (`Screen::block_step`), of the band. A message is several rows, and brackets or a band
  on one of them said that line was picked. A block taller than the window is scrolled a
  row at a key before it is left (`app::stride`), or the rest of it could not be read.
  The brackets do not travel to a row with a bar: they would not be drawn, and the loop
  would wake for them.

The reticle brackets the NAME, not the padded label, so a header padded for
column alignment does not render as `[ claude      ]`.
