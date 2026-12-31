//! The loop, driven through a real pty.
//!
//! ─── Why this exists ─────────────────────────────────────────────────────
//!
//! Every unit test in this crate is of a helper. The thing that was actually
//! wrong, each time it was wrong, was `app::event_loop` -- a list left stale
//! beside a sidebar, a key acting on a row that was not on screen, a ctrl-c
//! that took the whole program with it -- and no unit test reaches it, because
//! it needs a terminal to run at all.
//!
//! So this gives it one. Each check starts a small screen on a pty, types at
//! it, and reads what a terminal would be showing.
//!
//! ─── Why it is one binary with no test harness ───────────────────────────
//!
//! The screens under test have to run in a CHILD, on the pty. Rather than
//! locate a second binary, this one runs itself: with `SCREEN` set it is the
//! child and shows that screen; without, it is the driver. That needs its own
//! `main`, hence `harness = false` in Cargo.toml.
//!
//! ─── Why nothing here sleeps and hopes ───────────────────────────────────
//!
//! A check that types a key and then waits 300ms is a check that fails on a
//! slow runner. Every expectation here is a `wait` for the screen to show
//! something, with a long deadline that only a failure ever reaches.
//!
//! A NEGATIVE one -- "this key must not have opened a field" -- is done with a
//! second key whose effect depends on the first. Keys are read in order, so
//! once the second one's effect is on screen the first has been handled, and
//! what it did or did not do is there to read.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tui_core::Chrome;
use tui_core::{
    Action, Canvas, Card, Column, CommandLine, Flow, FooterItem, Header, HeaderItem, Host, Paint,
    Pane, Row, Screen, Split, Tabs, Tick,
};
use tui_core::{Dock, DockEdit, DockEvent, Offer, Offers};

/// Set in the child: which screen to show.
const SCREEN: &str = "TUI_CORE_PTY_SCREEN";
/// Only a failing check waits this long.
const DEADLINE: Duration = Duration::from_secs(10);

fn main() {
    if let Ok(which) = std::env::var(SCREEN) {
        return show(&which);
    }
    // `cargo test -- name` narrows, as it does for the other tests. Flags
    // meant for the standard harness are ignored rather than tripped over.
    let wanted: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let mut failed = 0;
    for (name, check) in CHECKS {
        if !wanted.is_empty() && !wanted.iter().any(|w| name.contains(w.as_str())) {
            continue;
        }
        match check() {
            Ok(()) => println!("test {name} ... ok"),
            Err(why) => {
                failed += 1;
                println!("test {name} ... FAILED\n{why}\n");
            }
        }
    }
    if failed > 0 {
        println!("{failed} pty check(s) failed");
        std::process::exit(1);
    }
}

type Check = fn() -> Result<(), String>;

const CHECKS: &[(&str, Check)] = &[
    (
        "a_line_of_the_pane_can_be_picked",
        a_line_of_the_pane_can_be_picked,
    ),
    (
        "a_stop_out_of_view_is_scrolled_to",
        a_stop_out_of_view_is_scrolled_to,
    ),
    (
        "boxes_are_walked_as_they_stand",
        boxes_are_walked_as_they_stand,
    ),
    (
        "among_boxes_the_footer_names_the_key_to_the_pane",
        among_boxes_the_footer_names_the_key_to_the_pane,
    ),
    ("boxes_scroll_with_the_cursor", boxes_scroll_with_the_cursor),
    (
        "a_filter_leaves_the_cards_it_finds",
        a_filter_leaves_the_cards_it_finds,
    ),
    (
        "boxes_have_no_card_around_them",
        boxes_have_no_card_around_them,
    ),
    (
        "a_header_is_walked_stop_by_stop",
        a_header_is_walked_stop_by_stop,
    ),
    (
        "a_menu_opens_under_what_was_pressed",
        a_menu_opens_under_what_was_pressed,
    ),
    ("a_menu_has_every_key", a_menu_has_every_key),
    (
        "a_grid_is_filtered_walked_and_picked_from",
        a_grid_is_filtered_walked_and_picked_from,
    ),
    (
        "a_program_that_fails_says_why_until_a_key",
        a_program_that_fails_says_why_until_a_key,
    ),
    (
        "the_ends_of_the_window_are_one_key_away",
        the_ends_of_the_window_are_one_key_away,
    ),
    (
        "a_header_is_between_the_tabs_and_the_rows",
        a_header_is_between_the_tabs_and_the_rows,
    ),
    (
        "the_header_is_over_the_top_however_much_came_in_above",
        the_header_is_over_the_top_however_much_came_in_above,
    ),
    (
        "a_line_under_the_headers_goes_from_edge_to_edge",
        a_line_under_the_headers_goes_from_edge_to_edge,
    ),
    (
        "each_column_is_a_card_of_its_own",
        each_column_is_a_card_of_its_own,
    ),
    (
        "the_card_with_the_keys_is_lit",
        the_card_with_the_keys_is_lit,
    ),
    (
        "a_header_in_a_card_is_walked_and_pressed",
        a_header_in_a_card_is_walked_and_pressed,
    ),
    ("a_card_costs_a_list_two_rows", a_card_costs_a_list_two_rows),
    (
        "what_is_around_the_cards_is_the_background",
        what_is_around_the_cards_is_the_background,
    ),
    (
        "a_card_is_filled_to_its_sides_and_no_further",
        a_card_is_filled_to_its_sides_and_no_further,
    ),
    (
        "cards_start_under_the_tab_strip",
        cards_start_under_the_tab_strip,
    ),
    (
        "a_window_short_of_three_cards_shows_fewer",
        a_window_short_of_three_cards_shows_fewer,
    ),
    (
        "a_card_without_a_header_has_the_title",
        a_card_without_a_header_has_the_title,
    ),
    ("a_flat_screen_has_no_cards", a_flat_screen_has_no_cards),
    (
        "the_band_is_on_the_row_under_the_cursor",
        the_band_is_on_the_row_under_the_cursor,
    ),
    (
        "a_sidebar_pick_reaches_the_list",
        a_sidebar_pick_reaches_the_list,
    ),
    (
        "the_sidebar_wears_its_own_brackets",
        the_sidebar_wears_its_own_brackets,
    ),
    (
        "a_screen_can_move_its_sidebar_cursor",
        a_screen_can_move_its_sidebar_cursor,
    ),
    (
        "a_sidebar_screen_has_no_pane_to_enter",
        a_sidebar_screen_has_no_pane_to_enter,
    ),
    (
        "a_question_can_be_answered_with_a_question",
        a_question_can_be_answered_with_a_question,
    ),
    (
        "a_screen_can_open_on_its_tab_strip",
        a_screen_can_open_on_its_tab_strip,
    ),
    (
        "a_filter_stays_on_its_own_tab",
        a_filter_stays_on_its_own_tab,
    ),
    (
        "clearing_a_filter_keeps_the_cursor_on_its_row",
        clearing_a_filter_keeps_the_cursor_on_its_row,
    ),
    (
        "a_filter_hiding_every_row_sends_no_keys",
        a_filter_hiding_every_row_sends_no_keys,
    ),
    (
        "a_filter_looks_in_closed_groups",
        a_filter_looks_in_closed_groups,
    ),
    (
        "a_filter_in_the_sidebar_leaves_the_list_alone",
        a_filter_in_the_sidebar_leaves_the_list_alone,
    ),
    (
        "a_filtered_sidebar_opens_the_row_that_is_drawn",
        a_filtered_sidebar_opens_the_row_that_is_drawn,
    ),
    (
        "a_sidebar_filter_abandoned_is_the_sidebar_it_was",
        a_sidebar_filter_abandoned_is_the_sidebar_it_was,
    ),
    (
        "a_sidebar_filter_hiding_every_row_sends_no_keys",
        a_sidebar_filter_hiding_every_row_sends_no_keys,
    ),
    (
        "both_columns_can_be_filtered_and_esc_clears_its_own",
        both_columns_can_be_filtered_and_esc_clears_its_own,
    ),
    (
        "a_sidebar_of_controls_filters_the_list",
        a_sidebar_of_controls_filters_the_list,
    ),
    (
        "groups_are_put_back_after_a_filter",
        groups_are_put_back_after_a_filter,
    ),
    (
        "a_tab_left_with_a_filter_on_gets_its_groups_back",
        a_tab_left_with_a_filter_on_gets_its_groups_back,
    ),
    ("tab_fills_in_the_word", tab_fills_in_the_word),
    (
        "a_screen_is_told_what_a_filter_left",
        a_screen_is_told_what_a_filter_left,
    ),
    (
        "a_scrolled_pane_does_not_follow_the_cursor",
        a_scrolled_pane_does_not_follow_the_cursor,
    ),
    (
        "a_long_label_still_wears_the_brackets",
        a_long_label_still_wears_the_brackets,
    ),
    (
        "a_pane_alone_in_the_window_names_the_keys_of_its_stops",
        a_pane_alone_in_the_window_names_the_keys_of_its_stops,
    ),
    (
        "a_pane_alone_in_the_window_starts_at_its_own_first_stop",
        a_pane_alone_in_the_window_starts_at_its_own_first_stop,
    ),
    (
        "a_menu_from_a_pane_lines_up_with_its_stop_and_moves_nothing",
        a_menu_from_a_pane_lines_up_with_its_stop_and_moves_nothing,
    ),
    (
        "wide_brackets_stand_at_the_edges_of_the_list",
        wide_brackets_stand_at_the_edges_of_the_list,
    ),
    (
        "a_closed_group_leaves_the_cursor_on_a_row",
        a_closed_group_leaves_the_cursor_on_a_row,
    ),
    (
        "a_screen_cannot_drive_the_terminal",
        a_screen_cannot_drive_the_terminal,
    ),
    ("a_resize_redraws_the_frame", a_resize_redraws_the_frame),
    (
        "a_closed_terminal_ends_the_program",
        a_closed_terminal_ends_the_program,
    ),
    (
        "a_taller_window_is_filled_with_rows",
        a_taller_window_is_filled_with_rows,
    ),
    (
        "rows_past_the_last_stop_can_be_seen",
        rows_past_the_last_stop_can_be_seen,
    ),
    (
        "a_match_is_shown_under_its_heading",
        a_match_is_shown_under_its_heading,
    ),
    (
        "ctrl_c_stops_the_child_and_not_the_tui",
        ctrl_c_stops_the_child_and_not_the_tui,
    ),
    (
        "a_detached_child_starts_where_it_is_told",
        a_detached_child_starts_where_it_is_told,
    ),
    (
        "the_mouse_is_left_alone_and_pastes_are_bracketed",
        the_mouse_is_left_alone_and_pastes_are_bracketed,
    ),
    (
        "a_paste_is_typed_into_a_field_and_dropped_outside_one",
        a_paste_is_typed_into_a_field_and_dropped_outside_one,
    ),
    (
        "a_late_probe_reply_is_not_typed",
        a_late_probe_reply_is_not_typed,
    ),
    (
        "a_color_emoji_is_as_wide_as_the_terminal_drew_it",
        a_color_emoji_is_as_wide_as_the_terminal_drew_it,
    ),
    (
        "one_keypress_shows_the_brackets_opening",
        one_keypress_shows_the_brackets_opening,
    ),
    (
        "an_idle_screen_writes_nothing",
        an_idle_screen_writes_nothing,
    ),
    (
        "a_canvas_stays_on_the_screen_while_the_list_moves",
        a_canvas_stays_on_the_screen_while_the_list_moves,
    ),
    (
        "a_canvas_is_drawn_whole_after_something_covered_it",
        a_canvas_is_drawn_whole_after_something_covered_it,
    ),
    (
        "a_canvas_can_draw_without_a_key",
        a_canvas_can_draw_without_a_key,
    ),
    (
        "a_text_box_cannot_drive_the_terminal",
        a_text_box_cannot_drive_the_terminal,
    ),
    (
        "a_text_box_takes_a_paste_and_answers",
        a_text_box_takes_a_paste_and_answers,
    ),
    (
        "a_canvas_is_put_away_under_a_text_box",
        a_canvas_is_put_away_under_a_text_box,
    ),
    (
        "a_screen_that_moves_itself_moves_the_cursor",
        a_screen_that_moves_itself_moves_the_cursor,
    ),
    (
        "a_row_jumped_to_has_what_follows_it_in_view",
        a_row_jumped_to_has_what_follows_it_in_view,
    ),
    (
        "a_jump_to_a_row_in_view_does_not_scroll",
        a_jump_to_a_row_in_view_does_not_scroll,
    ),
    (
        "a_narrow_window_shows_one_column_at_a_time",
        a_narrow_window_shows_one_column_at_a_time,
    ),
    (
        "leaving_a_full_pane_goes_to_the_list",
        leaving_a_full_pane_goes_to_the_list,
    ),
    (
        "enter_gives_the_pane_the_window",
        enter_gives_the_pane_the_window,
    ),
    (
        "h_in_the_pane_is_the_screens_first",
        h_in_the_pane_is_the_screens_first,
    ),
    (
        "the_left_column_is_there_or_not",
        the_left_column_is_there_or_not,
    ),
    ("filters_put_away_stay_away", filters_put_away_stay_away),
    ("a_frame_is_shown_whole", a_frame_is_shown_whole),
    (
        "a_search_survives_a_list_that_sorts_itself",
        a_search_survives_a_list_that_sorts_itself,
    ),
    (
        "rows_pass_a_cursor_that_stays_put",
        rows_pass_a_cursor_that_stays_put,
    ),
    ("a_cursor_can_go_with_its_row", a_cursor_can_go_with_its_row),
    (
        "a_pane_being_read_stays_on_its_row",
        a_pane_being_read_stays_on_its_row,
    ),
    (
        "a_narrow_window_keeps_the_filters_one_key_away",
        a_narrow_window_keeps_the_filters_one_key_away,
    ),
    ("the_command_is_in_the_corner", the_command_is_in_the_corner),
    ("y_copies_the_command", y_copies_the_command),
    (
        "the_corner_counts_without_a_redraw",
        the_corner_counts_without_a_redraw,
    ),
    (
        "the_corner_is_in_the_same_cells_everywhere",
        the_corner_is_in_the_same_cells_everywhere,
    ),
    (
        "three_pane_collapses_in_two_stages_and_esc_closes_pane",
        three_pane_collapses_in_two_stages_and_esc_closes_pane,
    ),
    (
        "a_pty_modal_runs_a_child_and_returns_its_result",
        a_pty_modal_runs_a_child_and_returns_its_result,
    ),
    (
        "a_long_paste_reaches_a_program_that_reads_late",
        a_long_paste_reaches_a_program_that_reads_late,
    ),
    (
        "a_sidebar_cursor_follows_its_row_id",
        a_sidebar_cursor_follows_its_row_id,
    ),
    (
        "y_is_the_screens_while_it_asks",
        y_is_the_screens_while_it_asks,
    ),
    (
        "a_picture_scrolls_with_the_text_it_is_in",
        a_picture_scrolls_with_the_text_it_is_in,
    ),
    (
        "a_title_has_its_picture_and_its_end",
        a_title_has_its_picture_and_its_end,
    ),
    (
        "j_goes_to_the_next_block_and_the_bar_with_it",
        j_goes_to_the_next_block_and_the_bar_with_it,
    ),
    (
        "a_tall_block_is_scrolled_before_it_is_left",
        a_tall_block_is_scrolled_before_it_is_left,
    ),
    (
        "a_block_can_be_gone_through_row_by_row",
        a_block_can_be_gone_through_row_by_row,
    ),
    ("a_filter_finds_a_block_whole", a_filter_finds_a_block_whole),
    (
        "a_list_without_blocks_has_no_bar",
        a_list_without_blocks_has_no_bar,
    ),
    (
        "a_footer_of_items_is_a_strip_across_the_window",
        a_footer_of_items_is_a_strip_across_the_window,
    ),
    (
        "an_app_can_have_its_footer_wrap",
        an_app_can_have_its_footer_wrap,
    ),
    (
        "j_past_the_last_row_is_the_box_and_types_nothing",
        j_past_the_last_row_is_the_box_and_types_nothing,
    ),
    (
        "what_comes_in_is_in_view_over_the_box",
        what_comes_in_is_in_view_over_the_box,
    ),
    (
        "enter_in_the_box_is_a_new_line_and_the_box_grows",
        enter_in_the_box_is_a_new_line_and_the_box_grows,
    ),
    (
        "the_toolbar_is_under_the_text_and_enter_picks",
        the_toolbar_is_under_the_text_and_enter_picks,
    ),
    (
        "sending_is_a_stop_and_ctrl_s_is_no_key",
        sending_is_a_stop_and_ctrl_s_is_no_key,
    ),
    (
        "k_from_the_first_line_of_the_box_is_the_list",
        k_from_the_first_line_of_the_box_is_the_list,
    ),
    (
        "a_dock_with_a_new_key_is_another_draft",
        a_dock_with_a_new_key_is_another_draft,
    ),
    (
        "an_edit_of_the_screens_goes_in_at_the_caret",
        an_edit_of_the_screens_goes_in_at_the_caret,
    ),
    (
        "what_the_screen_offers_is_picked_over_the_caret",
        what_the_screen_offers_is_picked_over_the_caret,
    ),
    (
        "a_paste_into_the_box_keeps_its_lines",
        a_paste_into_the_box_keeps_its_lines,
    ),
    (
        "the_pane_has_a_box_of_its_own",
        the_pane_has_a_box_of_its_own,
    ),
    (
        "the_box_the_keys_are_not_in_is_a_line_on_the_same_rows",
        the_box_the_keys_are_not_in_is_a_line_on_the_same_rows,
    ),
    (
        "a_box_in_a_card_is_inside_its_border",
        a_box_in_a_card_is_inside_its_border,
    ),
    (
        "a_screen_without_a_dock_has_no_door_to_one",
        a_screen_without_a_dock_has_no_door_to_one,
    ),
];

// ─── The checks ──────────────────────────────────────────────────────────

/// One `j` is one message, whatever it is made of: the screen is told the
/// first row of the next one, and the bar is on all of its rows, the picture
/// no cursor stops on among them. Nothing else marks it.
fn j_goes_to_the_next_block_and_the_bar_with_it() -> Result<(), String> {
    let mut t = Term::open("talk", 24, 100)?;
    t.wait("the first message, marked", |t| {
        t.barred() == ["mika", "the tide is in"] && t.footer().starts_with("on row 1.")
    })?;
    t.quiet()?;
    let from = t.raw.len();
    t.send("j")?;
    t.wait("the second message, marked", |t| {
        t.barred() == ["ravi", "photo", "low water at six"]
            && t.footer().starts_with("on row 4.")
            && t.bracketed().is_none()
            && t.banded().is_empty()
    })?;
    t.quiet()?;
    // The brackets take some ten frames to get to a row. On their way to one
    // where they are not drawn, that was ten frames of nothing.
    const FRAME: &[u8] = b"\x1b[?2026h";
    let frames = (from..t.raw.len())
        .filter(|&at| t.raw[at..].starts_with(FRAME))
        .count();
    if frames > 2 {
        return Err(format!("  {frames} frames drawn for one key"));
    }
    t.send("k")?;
    t.wait("the first message again", |t| {
        t.barred() == ["mika", "the tide is in"] && t.footer().starts_with("on row 1.")
    })
}

/// Twenty rows in a window with eleven for the list. Going straight on to the
/// next message left nine of them unread, with no key that would show them.
fn a_tall_block_is_scrolled_before_it_is_left() -> Result<(), String> {
    let mut t = Term::open("talk", 14, 100)?;
    t.wait("the first frame", |t| t.footer().starts_with("on row 1."))?;
    t.send("jj")?;
    t.wait("the long message from its first row", |t| {
        t.line(1).contains("long-00") && t.footer().starts_with("on row 8.")
    })?;
    t.send("j")?;
    t.wait("one row further, and the cursor still on it", |t| {
        t.line(1).contains("long-01") && t.footer().starts_with("on row 8.")
    })?;
    // Its first row, which the cursor is on, is over the top of the list.
    t.send("m")?;
    t.wait("a menu beside it", |t| t.shows("[ Copy ]"))?;
    t.send("k")?;
    t.wait("the menu closed", |t| !t.shows("Copy"))?;
    t.send("jjjjjjjj")?;
    t.wait("its last row, and the cursor still on it", |t| {
        t.line(11).contains("long-19") && t.footer().starts_with("on row 8.")
    })?;
    t.send("j")?;
    t.wait("the row after it", |t| t.footer().starts_with("on row 29."))?;
    // And back up into it, which is from its last row.
    t.send("k")?;
    t.wait("the long message from its last row", |t| {
        t.line(11).contains("long-19") && t.footer().starts_with("on row 8.")
    })?;
    t.send("k")?;
    t.wait("one row back, and the cursor still on it", |t| {
        t.line(1).contains("long-08") && t.footer().starts_with("on row 8.")
    })
}

/// A screen whose keys are about a line of a message asks for the rows, and
/// gets the cursor it always had under the bar.
fn a_block_can_be_gone_through_row_by_row() -> Result<(), String> {
    let mut t = Term::open("talk-rows", 24, 100)?;
    t.wait("the first frame", |t| t.footer().starts_with("on row 1."))?;
    t.send("j")?;
    t.wait("the second row of the first message", |t| {
        let banded = t.banded();
        t.footer().starts_with("on row 2.")
            && t.barred() == ["mika", "the tide is in"]
            && banded.len() == 1
            && banded[0].ends_with("the tide is in")
    })
}

/// The line that was looked for, under the name of who wrote it.
fn a_filter_finds_a_block_whole() -> Result<(), String> {
    let mut t = Term::open("talk", 24, 100)?;
    t.wait("the first frame", |t| t.footer().starts_with("on row 1."))?;
    t.send("/water")?;
    t.wait("the message that says it, all of it", |t| {
        t.barred() == ["ravi", "photo", "low water at six"] && !t.shows("mika")
    })
}

/// The other half of `j_goes_to_the_next_block_and_the_bar_with_it`: a list
/// that marks no block is what it was.
fn a_list_without_blocks_has_no_bar() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("j")?;
    t.wait("the second row, in the brackets and on the band", |t| {
        t.bracketed().as_deref() == Some("plain-1") && t.banded() == ["plain-1"]
    })?;
    match t.barred().as_slice() {
        [] => Ok(()),
        rows => Err(format!("  a bar on {rows:?}")),
    }
}

fn three_pane_collapses_in_two_stages_and_esc_closes_pane() -> Result<(), String> {
    let mut t = Term::open("three", 28, 140)?;
    t.wait("all three columns on screen", |t| {
        t.shows("side-chan") && t.shows("chat-msg") && t.shows("thread-reply")
    })?;
    t.send("<")?;
    t.wait("first < hides sidebar, keeps chat + thread", |t| {
        !t.shows("side-chan") && t.shows("chat-msg") && t.shows("thread-reply")
    })?;
    t.send("<")?;
    t.wait("second < expands thread full width", |t| {
        !t.shows("side-chan") && !t.shows("chat-msg") && t.shows("thread-reply")
    })?;
    t.send(">")?;
    t.wait("first > restores chat beside thread", |t| {
        !t.shows("side-chan") && t.shows("chat-msg") && t.shows("thread-reply")
    })?;
    t.send(">")?;
    t.wait("second > restores sidebar", |t| {
        t.shows("side-chan") && t.shows("chat-msg") && t.shows("thread-reply")
    })?;
    t.send("\x1b")?;
    t.wait("esc closes the thread drawer", |t| {
        t.shows("side-chan") && t.shows("chat-msg") && !t.shows("thread-reply")
    })
}

fn a_header_is_walked_stop_by_stop() -> Result<(), String> {
    let mut t = Term::open("headed", 28, 140)?;
    t.wait(
        "each column named on the first line, a divider between",
        |t| {
            let first = t.line(0);
            ["Acme", "#general", "Thread", "\u{2502}"]
                .iter()
                .all(|part| first.contains(part))
        },
    )?;
    // `k` from the list's first row is the door to its header.
    t.send("k")?;
    t.wait("the list's stop has the brackets", |t| {
        t.bracketed().as_deref() == Some("find")
    })?;
    t.send("h")?;
    t.wait("h goes on into the next column's stops", |t| {
        t.bracketed().as_deref() == Some("new")
    })?;
    t.send("0")?;
    t.wait("0 is the first stop of them all", |t| {
        t.bracketed().as_deref() == Some("Acme")
    })?;
    t.send("$")?;
    t.wait("$ is the last", |t| {
        t.bracketed().as_deref() == Some("close")
    })?;
    t.send("\r")?;
    t.wait("enter is the screen's, and it is told which stop", |t| {
        t.line(0).contains("#general Pane:0")
    })?;
    // A key the header has no use for is the column's under it.
    t.send("hx")?;
    t.wait("z from the list's header reached the list", |t| {
        t.line(0).contains("#general x on a row")
    })?;
    t.send("j")?;
    t.wait("j comes back down into the rows", |t| {
        t.bracketed().as_deref() == Some("msg-one")
    })
}

/// Onto the stop of `headed-menu` that has a menu, and `enter`.
fn open_the_menu(t: &mut Term) -> Result<(), String> {
    t.wait("the headers", |t| whole(t) && t.line(0).contains("Acme"))?;
    t.send("k0\r")?;
    t.wait("the menu, on the item the screen named", |t| {
        t.shows("[ Globex ]") && t.shows("Initech")
    })
}

fn a_menu_opens_under_what_was_pressed() -> Result<(), String> {
    let mut t = Term::open("headed-menu", 28, 140)?;
    open_the_menu(&mut t)?;
    // From the first row down. A cell to the right of the stop, which is as
    // near the window's edge as the menu's own edge and brackets let it be.
    let text = column_of(&t, 0, "Acme").map(|x| x + 1);
    if [(2, "Acme"), (3, "Globex"), (4, "Initech")].map(|(y, item)| column_of(&t, y, item))
        != [text; 3]
    {
        return Err(format!("  the menu is not under its stop\n{}", t.grid));
    }
    if !t.footer().contains("esc close") || t.footer().contains("filter") {
        return Err(format!("  the footer is not the menu's\n{}", t.grid));
    }
    // It covers the sidebar and nothing past it.
    if t.shows("side-one") || !t.shows("msg-one") {
        return Err(format!("  it does not cover what it should\n{}", t.grid));
    }
    t.send("j\r")?;
    t.wait(
        "the screen is told which, and what was under it is back",
        |t| t.line(0).contains("chose Some(2)") && t.shows("side-one") && !t.shows("Initech"),
    )?;
    // The keys are where they were.
    t.wait("on the stop", |t| t.bracketed().as_deref() == Some("Acme"))
}

fn a_menu_has_every_key() -> Result<(), String> {
    let mut t = Term::open("headed-menu", 28, 140)?;
    open_the_menu(&mut t)?;
    // `z` is the list's, `/` and `<` the framework's, and none of them acts.
    t.send("x/<gg")?;
    t.wait("only the menu's cursor moved", |t| {
        t.shows("[ Acme ]") && t.line(0).contains("#general ") && !t.shows("x on a row")
    })?;
    t.send("k")?;
    t.wait("k from the first item closes it", |t| {
        t.line(0).contains("chose None") && t.shows("side-one")
    })
}

fn a_grid_is_filtered_walked_and_picked_from() -> Result<(), String> {
    let mut t = Term::open("headed-menu", 28, 140)?;
    t.wait("the headers", |t| whole(t) && t.line(0).contains("Acme"))?;
    t.send("k0l\r")?;
    t.wait("the grid, with the first tile's names", |t| {
        t.shows("Pick one") && t.shows("[t0]") && t.shows("item0  alias0")
    })?;
    if !t.footer().contains("/ filter") {
        return Err(format!("  the footer is not the grid's\n{}", t.grid));
    }
    t.send("jl")?;
    t.wait("a row down and a tile along", |t| {
        t.shows("item13  alias13")
    })?;
    // `j` is a letter now, and so is every key of the screen's.
    t.send("/jz")?;
    t.wait("letters are text", |t| t.shows("nothing by that name"))?;
    t.send("\x15alias27\r")?;
    t.wait("found by its other name", |t| {
        t.shows("[t7]") && t.shows("item27  alias27")
    })?;
    t.send("\r")?;
    t.wait("the screen is told which one it was", |t| {
        t.line(0).contains("chose Some(27)") && !t.shows("alias")
    })
}

fn a_program_that_fails_says_why_until_a_key() -> Result<(), String> {
    for (key, why) in [("f", "no such tool"), ("n", "no-such-program-here")] {
        let mut t = Term::open("three", 24, 100)?;
        t.wait("the list", |t| t.shows("chat-msg"))?;
        t.send(key)?;
        t.wait("what it said, and how to leave", |t| {
            t.shows(why) && t.shows("any key closes")
        })?;
        t.send("x")?;
        t.wait("the box is gone", |t| !t.shows(why) && t.shows("chat-msg"))?;
        // And the keys are the list's again.
        t.send("i")?;
        t.wait("another opens", |t| t.shows("inside-modal"))?;
    }
    Ok(())
}

/// The row of the screen with the top border of a box on it.
fn box_top(t: &Term) -> Option<usize> {
    (0..t.grid.cells.len()).find(|&row| t.line(row).contains('\u{256d}'))
}

/// Into the box under the list of `docked`, from its last row.
fn into_the_box(t: &mut Term) -> Result<(), String> {
    t.wait("the list, and the box under it", |t| {
        t.shows("msg-three") && t.shows("Message #room-0")
    })?;
    t.send("G")?;
    t.wait("the last row", |t| {
        t.bracketed().as_deref() == Some("msg-three")
    })?;
    t.send("j")?;
    t.wait("j past it is the box, and the footer is the box's", |t| {
        t.footer().contains("i type") && t.bracketed().is_none()
    })
}

/// `esc` out of typing in a box. Waited for before the next key: an `esc` with
/// a letter right behind it is read as that letter with alt held.
fn stop_typing(t: &mut Term) -> Result<(), String> {
    t.send("\x1b")?;
    t.wait("esc stops the typing and stays on the text", |t| {
        t.footer().contains("i type")
    })
}

fn j_past_the_last_row_is_the_box_and_types_nothing() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    // Typed, `z` would be in the box. Not typed, it is a key: the screen's
    // first, as the dock's, and then the list's.
    t.send("x")?;
    t.wait(
        "z was a key, and reached the list under a box still empty",
        |t| t.shows("said x on a row") && t.shows("Message #room-0"),
    )?;
    // The rows end above the box, and the last of them is still in view.
    t.wait("the last row is the last line above the box", |t| {
        let top = box_top(t).unwrap_or(0);
        let last = (0..top).rev().find(|&row| !t.line(row).is_empty());
        last.is_some_and(|row| t.line(row).contains("msg-three"))
    })
}

/// What comes in while somebody is writing is what they are waiting for.
fn what_comes_in_is_in_view_over_the_box() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    // More than the window holds, a few at a time.
    t.send("rrrrr")?;
    t.wait("the last of them is the last line above the box", |t| {
        let top = box_top(t).unwrap_or(0);
        let last = (0..top).rev().find(|&row| !t.line(row).is_empty());
        last.is_some_and(|row| t.line(row).contains("came-25"))
    })?;
    // The row over the box is the one the cursor is on.
    t.send("k")?;
    t.wait("k is the list, on that row", |t| {
        t.bracketed().as_deref() == Some("came-25")
    })?;

    let mut t = Term::open("docked-pane", 24, 120)?;
    t.wait("both boxes", |t| t.shows("Reply in thread"))?;
    t.send("lj")?;
    t.wait("the pane's box", |t| t.footer().contains("i type"))?;
    t.send("rrrrr")?;
    t.wait("the pane's last line is in view", |t| t.shows("reply-25"))
}

fn enter_in_the_box_is_a_new_line_and_the_box_grows() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("i")?;
    t.wait("typing, and the footer says what enter is", |t| {
        t.footer().contains("enter new line")
    })?;
    let typed = t.raw.len();
    t.send("one")?;
    t.wait("what was typed", |t| t.shows("\u{2502} one"))?;
    // The box is the only thing that changed, and the only thing sent.
    if contains(&t.raw[typed..], CLEAR) {
        return Err("  typing in the box cleared the screen".into());
    }
    let top = box_top(&t).ok_or("  no box")?;
    t.send("\rtwo")?;
    t.wait("a second line under the first, in a taller box", |t| {
        box_top(t) == Some(top - 1)
            && t.line(top).contains("\u{2502} one")
            && t.line(top + 1).contains("\u{2502} two")
    })?;
    // Nothing was sent by it. A key outside typing reads the rows again.
    stop_typing(&mut t)?;
    t.send("x")?;
    t.wait("the list is told a key, and the screen has the text", |t| {
        t.shows("said x on a row") && t.shows("kept \"one/two\"")
    })
}

fn the_toolbar_is_under_the_text_and_enter_picks() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("ihi")?;
    t.wait("what was typed", |t| t.shows("\u{2502} hi"))?;
    stop_typing(&mut t)?;
    t.send("j")?;
    t.wait("j from the last line is the last stop", |t| {
        t.bracketed().as_deref() == Some("Send")
    })?;
    t.send("h")?;
    t.wait("h is the stop before it", |t| {
        t.bracketed().as_deref() == Some("emoji")
    })?;
    t.send("$")?;
    t.wait("$ is the last again", |t| {
        t.bracketed().as_deref() == Some("Send")
    })?;
    t.send("\r")?;
    t.wait("enter told the screen which stop", |t| {
        t.shows("said tool 1 with hi")
    })?;
    t.send("k")?;
    t.wait("k is back on the text", |t| {
        t.bracketed().is_none() && t.footer().contains("i type")
    })
}

fn sending_is_a_stop_and_ctrl_s_is_no_key() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("ione\rtwo")?;
    t.wait("two lines", |t| t.shows("\u{2502} two"))?;
    // ctrl-s, then a letter: the letter is the next thing that happens.
    t.send("\x13")?;
    t.send("!")?;
    t.wait("ctrl-s did nothing and the box is still typed in", |t| {
        t.shows("\u{2502} two!") && !t.shows("said tool")
    })?;
    stop_typing(&mut t)?;
    t.send("j")?;
    t.wait("j from the last line is Send", |t| {
        t.bracketed().as_deref() == Some("Send")
    })?;
    t.send("\r")?;
    t.wait("the screen was told the stop, with the text", |t| {
        t.shows("said tool 1 with one/two!")
    })?;
    // The screen emptied the box, which only it knew to do.
    t.wait("and the box is empty and one line again", |t| {
        !t.shows("\u{2502} one") && !t.shows("\u{2502} two!")
    })
}

fn k_from_the_first_line_of_the_box_is_the_list() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("ia\rb")?;
    t.wait("two lines", |t| t.shows("\u{2502} b"))?;
    stop_typing(&mut t)?;
    // From the second line `k` is the first, and the keys are still the
    // box's: `i` types there, where in the list it is nothing.
    t.send("kiX")?;
    t.wait("the first k stayed in the text", |t| t.shows("\u{2502} aX"))?;
    stop_typing(&mut t)?;
    t.send("k")?;
    t.wait("the second is the list, on its last row", |t| {
        t.bracketed().as_deref() == Some("msg-three")
    })?;
    // And esc from the text is the same way out.
    t.send("j")?;
    t.wait("in again", |t| t.bracketed().is_none())?;
    t.send("\x1b")?;
    t.wait("esc from the text goes back up", |t| {
        t.bracketed().as_deref() == Some("msg-three")
    })
}

fn a_dock_with_a_new_key_is_another_draft() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("ifirst")?;
    t.wait("a draft", |t| t.shows("\u{2502} first"))?;
    stop_typing(&mut t)?;
    // `n` is the screen's: its dock has another key after it.
    t.send("n")?;
    t.wait("the other room's box, empty, and the draft kept", |t| {
        t.shows("Message #room-1") && !t.shows("\u{2502} first") && t.shows("kept \"first\" \"\"")
    })?;
    t.send("isecond")?;
    t.wait("another draft", |t| t.shows("\u{2502} second"))?;
    stop_typing(&mut t)?;
    t.send("n")?;
    t.wait("the first room's draft is what its box opens on", |t| {
        t.shows("\u{2502} first") && t.shows("kept \"first\" \"second\"")
    })
}

fn an_edit_of_the_screens_goes_in_at_the_caret() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("iab")?;
    t.wait("two letters", |t| t.shows("\u{2502} ab"))?;
    stop_typing(&mut t)?;
    // `h` moves the caret onto the `b`, and the emoji stop is two keys on.
    t.send("hjh")?;
    t.wait("the stop that puts something in", |t| {
        t.bracketed().as_deref() == Some("emoji")
    })?;
    t.send("\r")?;
    t.wait("it went in where the caret was", |t| {
        t.shows("\u{2502} a:tada:b")
    })?;
    // And the screen was told what the text became.
    t.send("x")?;
    t.wait("the draft has it", |t| t.shows("kept \"a:tada:b\""))
}

fn what_the_screen_offers_is_picked_over_the_caret() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    t.send("i")?;
    t.wait("typing", |t| t.footer().contains("enter new line"))?;
    t.send("hi @a")?;
    t.wait("both names, over the line that is written", |t| {
        let row = |what: &str| (0..24).find(|&row| t.line(row).contains(what));
        t.shows("[ offer-ada ]")
            && row("offer-alan") < row("hi @a")
            && row("offer-alan").is_some()
            && t.footer().contains("enter pick")
    })?;
    // Letters are still text, and there is one name left.
    t.send("l")?;
    t.wait("fewer with each letter", |t| {
        t.shows("[ offer-alan ]") && !t.shows("offer-ada") && t.shows("hi @al")
    })?;
    t.send("\x1b")?;
    t.wait("esc closes the names and the typing goes on", |t| {
        !t.shows("offer-") && t.shows("hi @al") && t.footer().contains("enter new line")
    })?;
    t.send("\x7f\x7f\x7f@\x1b[B\x1b[A\r")?;
    t.wait(
        "the first is picked, and drawn as what it stands for",
        |t| t.shows("hi @Ada Lovelace") && !t.shows("offer-") && !t.shows("<ada>"),
    )?;
    stop_typing(&mut t)?;
    t.send("x")?;
    t.wait("the screen has the text as it is", |t| {
        t.shows("kept \"hi <ada>\"")
    })
}

fn a_paste_into_the_box_keeps_its_lines() -> Result<(), String> {
    let mut t = Term::open("docked", 24, 80)?;
    into_the_box(&mut t)?;
    // Not typing, a paste is dropped: each letter of it would be a key.
    t.send("\x1b[200~zzz\x1b[201~i")?;
    t.wait("typing", |t| t.footer().contains("enter new line"))?;
    t.send("\x1b[200~one\rtwo\x1b[201~")?;
    t.wait("both lines of it", |t| {
        t.shows("\u{2502} one") && t.shows("\u{2502} two")
    })?;
    stop_typing(&mut t)?;
    t.send("x")?;
    t.wait("the screen has what was pasted, and only that", |t| {
        t.shows("kept \"one/two\"")
    })
}

fn the_pane_has_a_box_of_its_own() -> Result<(), String> {
    let mut t = Term::open("docked-pane", 24, 120)?;
    // Level with each other, and a blank row between them and the footer.
    t.wait("both boxes, ending on one row with a row under it", |t| {
        let at = (0..24).find(|&row| t.line(row).contains('\u{2570}'));
        let foot = t.line(21);
        t.shows("Message #room-0")
            && t.shows("Reply in thread")
            && at == Some(21)
            // Nothing on it but the line between the columns.
            && t.line(22).replace('\u{2502}', "").trim().is_empty()
            && foot.matches('\u{2570}').count() == 2
            && t.line(20).contains("Reply")
    })?;
    t.send("l")?;
    t.wait("the pane", |t| t.footer().contains("h back to the list"))?;
    t.send("j")?;
    t.wait("j from the end of the pane is its box", |t| {
        t.footer().contains("i type")
    })?;
    t.send("iyo")?;
    t.wait("a reply", |t| t.shows("\u{2502} yo"))?;
    stop_typing(&mut t)?;
    t.send("j")?;
    t.wait("its one stop", |t| {
        t.bracketed().as_deref() == Some("Reply")
    })?;
    t.send("\r")?;
    t.wait("the screen is told the column", |t| {
        t.shows("said tool 0 in the pane")
    })?;
    // Up to the text, along it to its start, and out of its side.
    t.send("khhh")?;
    t.wait(
        "h at the start of the line is the list, and the reply stays",
        |t| t.bracketed().as_deref() == Some("msg-one") && t.shows("\u{2502} yo"),
    )
}

/// Of two boxes the one drawn is where the keys are, and the other is a line on
/// the rows it had: given back to the list, they would move it at every `h`.
fn the_box_the_keys_are_not_in_is_a_line_on_the_same_rows() -> Result<(), String> {
    let mut t = Term::open("docked-quiet", 24, 120)?;
    let boxes = |t: &Term| {
        let tops = (0..24).map(|row| columns_of(t, row, '\u{256d}').len());
        tops.sum::<usize>()
    };
    // The list's box is the one on the left of the line between the columns.
    let left = |t: &Term| {
        let row = box_top(t)?;
        let x = columns_of(t, row, '\u{256d}');
        Some((row, x[0] < 20))
    };
    t.wait("the list's box, and the pane's as a line", |t| {
        boxes(t) == 1
            && left(t).is_some_and(|(_, left)| left)
            && t.shows("\u{2502} Message #room-0")
            && t.shows("Reply in thread")
            && t.shows("Send")
            // Not its one stop, which is under the text and says the same word.
            && (0..24).filter(|&row| t.line(row).contains("Reply")).count() == 1
    })?;
    // More rows than fit, and the list at its end.
    into_the_box(&mut t)?;
    t.send("r")?;
    t.wait("more came", |t| t.shows("came-5"))?;
    t.send("rr")?;
    t.wait("more than fit", |t| t.shows("came-15"))?;
    t.send("ihello")?;
    t.wait("a draft in the list's box", |t| t.shows("\u{2502} hello"))?;
    stop_typing(&mut t)?;
    let row_of = |t: &Term, text: &str| (0..24).find(|&row| t.line(row).contains(text));
    let (last, text) = (row_of(&t, "came-15"), row_of(&t, "\u{2502} hello"));
    t.send("$l")?;
    t.wait("in the pane its box is drawn, and the list's is not", |t| {
        boxes(t) == 1 && left(t).is_some_and(|(_, left)| !left) && t.shows("DRAFT hello")
    })?;
    if t.shows("Send") || row_of(&t, "DRAFT hello") != text {
        return Err(format!("  the line is not where the text was\n{}", t.grid));
    }
    if row_of(&t, "came-15") != last {
        return Err(format!(
            "  the list moved when the keys left it\n{}",
            t.grid
        ));
    }
    t.send("h")?;
    t.wait("and back, with the draft in the box", |t| {
        left(t).is_some_and(|(_, left)| left)
            && t.shows("\u{2502} hello")
            && !t.shows("DRAFT")
            && row_of(t, "came-15") == last
    })
}

/// A card's rows are the ones inside its border, and the box under them is
/// the last of those: drawn a row lower or a cell wider it is on the border.
fn a_box_in_a_card_is_inside_its_border() -> Result<(), String> {
    let mut t = Term::open("docked-framed", 24, 120)?;
    t.wait("two cards, with a box in each", |t| {
        whole(t)
            && columns_of(t, 0, CORNERS[0]).len() == 2
            && t.shows("Message #room-0")
            && t.shows("Reply in thread")
    })?;
    let (left, right) = (columns_of(&t, 0, CORNERS[0]), columns_of(&t, 0, CORNERS[1]));
    // The footer has the last row, and the cards end on the one above it.
    let bottom = 22;
    if columns_of(&t, bottom, CORNERS[2]) != left || columns_of(&t, bottom, CORNERS[3]) != right {
        return Err(format!(
            "  a card does not end where its border should\n{}",
            t.grid
        ));
    }
    let within = |x: usize| left.iter().zip(&right).any(|(&l, &r)| l < x && x < r);
    for row in 1..bottom {
        let sides = columns_of(&t, row, SIDE);
        if left.iter().chain(&right).any(|x| !sides.contains(x)) {
            return Err(format!("  row {row} is drawn on a border\n{}", t.grid));
        }
        let corners = CORNERS.iter().flat_map(|&c| columns_of(&t, row, c));
        if corners.into_iter().any(|x| !within(x)) {
            return Err(format!(
                "  a box on row {row} is not inside a card\n{}",
                t.grid
            ));
        }
    }
    // Both boxes end on the last row that is a card's own.
    if columns_of(&t, bottom - 1, CORNERS[2]).len() != 2 {
        return Err(format!(
            "  the boxes do not end on the row over the border\n{}",
            t.grid
        ));
    }
    // The rows above the box are still the list's, and the box is reached.
    t.send("G")?;
    t.wait("the last row, over the box", |t| {
        t.bracketed().as_deref() == Some("msg-three")
    })?;
    t.send("jihi")?;
    t.wait("typed in the box, inside the card", |t| {
        in_card(t, 0, 0, bottom - 4, "\u{2502} hi") && lit_cards(t, 0) == [0]
    })
}

/// `j` on the last row of a list with nothing under it goes nowhere, so the
/// `k` after it is one row up and not the way back from somewhere.
fn a_screen_without_a_dock_has_no_door_to_one() -> Result<(), String> {
    let mut t = Term::open("headed", 28, 140)?;
    t.wait("the list has the keys", |t| {
        t.bracketed().as_deref() == Some("msg-one")
    })?;
    t.send("G")?;
    t.wait("the last row", |t| {
        t.bracketed().as_deref() == Some("msg-two")
    })?;
    t.send("jk")?;
    t.wait("k is the row above", |t| {
        t.bracketed().as_deref() == Some("msg-one")
    })?;
    if box_top(&t).is_some() {
        return Err(format!("  a box nobody asked for:\n{}", t.grid));
    }
    Ok(())
}

fn the_ends_of_the_window_are_one_key_away() -> Result<(), String> {
    let mut t = Term::open("headed", 28, 140)?;
    t.wait("the list has the keys", |t| {
        t.bracketed().as_deref() == Some("msg-one")
    })?;
    t.send("0")?;
    t.wait("0 is the sidebar", |t| {
        t.bracketed().as_deref() == Some("side-one")
    })?;
    t.send("$")?;
    t.wait("$ is the pane", |t| {
        t.footer().contains("h back to the list")
    })?;
    t.send("k")?;
    t.wait("and from its top, k is its header", |t| {
        t.bracketed().as_deref() == Some("close")
    })
}

/// Rows that come in above the first one do not get between it and its header.
fn the_header_is_over_the_top_however_much_came_in_above() -> Result<(), String> {
    let mut t = Term::open("headed-history", 28, 140)?;
    t.wait("the newest row", |t| {
        t.bracketed().as_deref() == Some("msg-two")
    })?;
    t.send("gg")?;
    t.wait("the first row, with older ones above it now", |t| {
        t.bracketed().as_deref() == Some("msg-one") && t.shows("old-2")
    })?;
    t.send("k")?;
    t.wait("k is the header all the same", |t| {
        t.bracketed().as_deref() == Some("find")
    })?;
    t.send("j")?;
    t.wait("j is the row it left", |t| {
        t.bracketed().as_deref() == Some("msg-one")
    })?;
    t.send("k")?;
    t.wait("and with no gg before it, k is the row above", |t| {
        t.bracketed().as_deref() == Some("old-1")
    })
}

fn a_line_under_the_headers_goes_from_edge_to_edge() -> Result<(), String> {
    let mut t = Term::open("headed-ruled", 28, 140)?;
    t.wait("the headers, the line, then the rows", |t| {
        t.line(0).contains("Acme")
            && t.line(1).chars().count() == 140
            && t.line(1)
                .chars()
                .all(|c| matches!(c, '\u{2500}' | '\u{253c}'))
            && t.line(2).contains("[ msg-one ]")
    })?;
    // The line is not a row: one key goes over it, each way.
    t.send("k")?;
    t.wait("k from the first row is a stop", |t| {
        t.line(0).contains("[ ")
    })?;
    t.send("j")?;
    t.wait("and j the first row", |t| t.line(2).contains("[ msg-one ]"))
}

fn a_header_is_between_the_tabs_and_the_rows() -> Result<(), String> {
    let mut t = Term::open("headed-tabs", 28, 140)?;
    t.wait("the headers are under the strip and its rule", |t| {
        t.line(0).contains("One") && t.line(2).contains("#general")
    })?;
    t.send("kk")?;
    t.wait("k from the header is the strip", |t| {
        t.footer().contains("pick a tab")
    })?;
    t.send("j")?;
    t.wait("j from the strip is the header again", |t| {
        t.footer().contains("along the header") && t.line(2).contains("[ find ]")
    })?;
    t.send("j")?;
    t.wait("and again, the rows", |t| t.shows("[ msg-one ]"))
}

/// The four corners of a card.
const CORNERS: [char; 4] = ['\u{256d}', '\u{256e}', '\u{2570}', '\u{256f}'];
/// The side of a card, and the divider of a flat screen.
const SIDE: char = '\u{2502}';

/// The columns of `row` that `what` is in.
fn columns_of(t: &Term, row: usize, what: char) -> Vec<usize> {
    let cells = t.grid.cells.get(row).map_or(&[][..], Vec::as_slice);
    let found = cells.iter().enumerate().filter(|(_, &c)| c == what);
    found.map(|(x, _)| x).collect()
}

/// The column `text` starts in on `row`. Right only where nothing on the row
/// before it is two cells wide.
fn column_of(t: &Term, row: usize, text: &str) -> Option<usize> {
    let line = t.line(row);
    line.find(text).map(|at| line[..at].chars().count())
}

/// Which cards are in the focus colour, counting from the left, of those with
/// their top border on `row`.
fn lit_cards(t: &Term, row: usize) -> Vec<usize> {
    let corners = columns_of(t, row, CORNERS[0]);
    let lit = corners
        .iter()
        .enumerate()
        .filter(|(_, &x)| t.grid.ink[row][x] == Some(211));
    lit.map(|(card, _)| card).collect()
}

/// Whether `text` on `row` is between the sides of card `card`, counting from
/// the left, whose top border is on `top`.
fn in_card(t: &Term, top: usize, card: usize, row: usize, text: &str) -> bool {
    let (left, right) = (
        columns_of(t, top, CORNERS[0]),
        columns_of(t, top, CORNERS[1]),
    );
    let (Some(&left), Some(&right)) = (left.get(card), right.get(card)) else {
        return false;
    };
    column_of(t, row, text).is_some_and(|x| left < x && x + text.chars().count() <= right)
}

/// Whether the last thing in a frame of the `framed` screens is drawn: a check
/// that reads the screen without waiting has to start from a whole one.
fn whole(t: &Term) -> bool {
    t.footer().contains("quit")
}

/// How many rows of the list are on the screen.
fn rows_shown(t: &Term) -> usize {
    let screen = t.grid.to_string();
    let rows = screen
        .lines()
        .filter(|l| l.contains("msg-") || l.contains("row-"));
    rows.count()
}

fn each_column_is_a_card_of_its_own() -> Result<(), String> {
    let mut t = Term::open("framed", 28, 140)?;
    t.wait("three cards, and the list's has the keys", |t| {
        whole(t) && columns_of(t, 0, CORNERS[0]).len() == 3 && lit_cards(t, 0) == [1]
    })?;
    let (left, right) = (columns_of(&t, 0, CORNERS[0]), columns_of(&t, 0, CORNERS[1]));
    if (left[0], right[2]) != (0, 139) {
        return Err(format!("  the cards do not fill the window\n{}", t.grid));
    }
    // The footer has the last row, and the cards end on the one above it.
    let bottom = 26;
    if columns_of(&t, bottom, CORNERS[2]) != left || columns_of(&t, bottom, CORNERS[3]) != right {
        return Err(format!(
            "  the bottom corners are not under the top\n{}",
            t.grid
        ));
    }
    let mut sides: Vec<usize> = left.iter().chain(&right).copied().collect();
    sides.sort_unstable();
    for row in 1..bottom {
        // Forty rows in the list, so every row of its card is written on.
        if columns_of(&t, row, SIDE) != sides {
            return Err(format!("  row {row} is drawn on a border\n{}", t.grid));
        }
    }
    for card in 0..2 {
        if right[card] + 2 != left[card + 1] {
            return Err(format!("  not one cell between two cards\n{}", t.grid));
        }
    }
    // This terminal does not say its colors, so a card is an outline.
    if t.grid.lifted[5][left[1] + 1] || t.grid.lifted[5][left[2] + 1] {
        return Err(format!("  the inside of a card is shaded\n{}", t.grid));
    }
    let inside = [
        (0, 1, "Acme"),
        (0, 1, "new"),
        (0, 3, "side-one"),
        (1, 1, "#general"),
        (1, 1, "find"),
        (1, 3, "msg-one"),
        (2, 1, "Thread"),
        (2, 1, "close"),
        (2, 3, "reply"),
    ];
    match inside
        .iter()
        .find(|(card, row, text)| !in_card(&t, 0, *card, *row, text))
    {
        Some((card, row, text)) => Err(format!(
            "  {text:?} is not in card {card} on row {row}\n{}",
            t.grid
        )),
        None => Ok(()),
    }
}

fn the_card_with_the_keys_is_lit() -> Result<(), String> {
    let mut t = Term::open("framed", 28, 140)?;
    t.wait("the list's card", |t| lit_cards(t, 0) == [1])?;
    for (key, card, what) in [
        ("h", 0, "h is the sidebar's"),
        ("l", 1, "l is the list's again"),
        ("l", 2, "and then the pane's"),
        ("0", 0, "0 is the leftmost"),
        ("$", 2, "$ is the rightmost"),
    ] {
        t.send(key)?;
        t.wait(what, |t| lit_cards(t, 0) == [card])?;
    }
    Ok(())
}

fn a_header_in_a_card_is_walked_and_pressed() -> Result<(), String> {
    let mut t = Term::open("framed", 28, 140)?;
    t.wait("the cards", |t| whole(t) && lit_cards(t, 0) == [1])?;
    let corners = columns_of(&t, 0, CORNERS[0]);
    t.send("k")?;
    t.wait("k from the first row is the stop over it", |t| {
        in_card(t, 0, 1, 1, "[ find ]") && lit_cards(t, 0) == [1]
    })?;
    t.send("h")?;
    t.wait("h goes on into the next card's header", |t| {
        in_card(t, 0, 0, 1, "[ new ]") && lit_cards(t, 0) == [0]
    })?;
    t.send("0")?;
    t.wait("0 is the first stop of them all", |t| {
        in_card(t, 0, 0, 1, "[ Acme ]")
    })?;
    t.send("$")?;
    t.wait("$ is the last", |t| {
        in_card(t, 0, 2, 1, "[ close ]") && lit_cards(t, 0) == [2]
    })?;
    if columns_of(&t, 0, CORNERS[0]) != corners {
        return Err(format!("  the brackets took a corner\n{}", t.grid));
    }
    t.send("\r")?;
    t.wait("enter is the screen's, and it is told which stop", |t| {
        t.line(1).contains("#general Pane:0")
    })?;
    t.send("hj")?;
    t.wait("j comes back down into the rows", |t| {
        t.shows("[ msg-one ]") && !t.line(1).contains('[')
    })
}

fn a_card_costs_a_list_two_rows() -> Result<(), String> {
    // 28 rows less the header, the footer and the row over it that is blank
    // on a flat screen and a border on a framed one.
    let rows = 25;
    let mut flat = Term::open("headed-long", 28, 140)?;
    flat.wait("the flat list", |t| {
        t.line(1).contains("[ msg-one ]") && rows_shown(t) == rows
    })?;
    let mut t = Term::open("framed", 28, 140)?;
    t.wait("the header under the border, and two rows fewer", |t| {
        whole(t)
            && t.line(1).contains("#general")
            && t.line(3).contains("[ msg-one ]")
            && rows_shown(t) == rows - 2
    })?;
    if t.line(0).chars().any(char::is_alphanumeric) {
        return Err(format!("  something is written in the border\n{}", t.grid));
    }
    // The line under the header, from one side of the card to the other.
    let sides = columns_of(&t, 1, SIDE);
    let ruled = sides.chunks(2).all(|card| {
        let inside = &t.grid.cells[2][card[0] + 1..card[1]];
        inside.iter().all(|&c| c == '\u{2500}')
    });
    if sides.len() != 6 || columns_of(&t, 2, SIDE) != sides || !ruled {
        return Err(format!("  no line under the headers\n{}", t.grid));
    }
    t.send("k")?;
    t.wait("its stop is reached the same", |t| {
        in_card(t, 0, 1, 1, "[ find ]")
    })
}

fn cards_start_under_the_tab_strip() -> Result<(), String> {
    let mut t = Term::open("framed-tabs", 28, 140)?;
    t.wait("the strip, its rule, then the cards", |t| {
        whole(t)
            && t.line(0).contains("One")
            && t.grid.cells[1][0] == '\u{2500}'
            && columns_of(t, 2, CORNERS[0]).len() == 3
            && in_card(t, 2, 1, 3, "#general")
            && t.line(5).contains("[ msg-one ]")
    })?;
    t.send("kk")?;
    t.wait("with the keys on the strip, no card has them", |t| {
        t.footer().contains("pick a tab") && lit_cards(t, 2).is_empty()
    })?;
    t.send("j")?;
    t.wait("j from the strip is the header under it", |t| {
        in_card(t, 2, 1, 3, "[ find ]") && lit_cards(t, 2) == [1]
    })
}

/// The gaps between the cards, and the tabs over them, are the screen's own
/// background whatever the footer is on: shaded, they stood in front of the
/// cards.
fn what_is_around_the_cards_is_the_background() -> Result<(), String> {
    // How far down the cards start, and whether the footer has a strip.
    for (name, top, strip) in [
        ("framed-strip", 2, true),
        ("framed-tabs", 2, false),
        ("framed", 0, false),
        ("framed-plain", 0, false),
    ] {
        let mut t = Term::open(name, 28, 140)?;
        t.wait("three cards", |t| {
            whole(t) && columns_of(t, top, CORNERS[0]).len() == 3
        })?;
        let ends = columns_of(&t, top, CORNERS[1]);
        let shaded = |row: usize, x: usize| t.grid.lifted[row][x];
        let tabs = (0..top).any(|row| (0..140).any(|x| shaded(row, x)));
        let gaps = (top..27).any(|row| ends[..2].iter().any(|end| shaded(row, end + 1)));
        if tabs || gaps {
            return Err(format!("  {name}: shaded around the cards\n{}", t.grid));
        }
        if (0..140).any(|x| shaded(27, x) != strip) {
            return Err(format!("  {name}: strip should be {strip}\n{}", t.grid));
        }
    }
    Ok(())
}

/// In a terminal that says its colors a card is lifted from side to side, with
/// no hole in it where a text reset its colors or a card in it has its line,
/// and nothing is lifted beside one.
fn a_card_is_filled_to_its_sides_and_no_further() -> Result<(), String> {
    for (name, shows) in [("framed", "reply"), ("boxes", "nothing else")] {
        let mut t = Term::open_colored(name, 28, 140)?;
        t.wait("the cards", |t| t.shows(shows) && t.shows("side-one"))?;
        t.quiet()?;
        let (left, right) = (columns_of(&t, 0, CORNERS[0]), columns_of(&t, 0, CORNERS[1]));
        if (left.len(), right.len()) != (3, 3) {
            return Err(format!("  {name}: not three across\n{}", t.grid));
        }
        let mut filled = 0;
        for row in 0..27 {
            for x in 0..140 {
                let mut cards = left.iter().zip(&right);
                let card = cards.find(|(&l, &r)| l < x && x < r);
                // Between two boxes a row has no sides, and on an edge corners.
                let inside = card.is_some_and(|(&l, _)| t.grid.cells[row][l] == SIDE);
                if t.grid.lifted[row][x] != inside {
                    return Err(format!("  {name}: cell {x} of row {row}\n{}", t.grid));
                }
                filled += usize::from(inside);
            }
        }
        if filled == 0 {
            return Err(format!("  {name}: nothing is filled\n{}", t.grid));
        }
    }
    Ok(())
}

fn a_window_short_of_three_cards_shows_fewer() -> Result<(), String> {
    let cards = |t: &Term| columns_of(t, 0, CORNERS[0]).len();
    let mut t = Term::open("framed", 28, 140)?;
    t.wait("three cards", |t| cards(t) == 3)?;
    // Six cells of border more than three flat columns need.
    t.resize(28, 104)?;
    t.wait("still three, at the least they fit in", |t| {
        cards(t) == 3 && columns_of(t, 0, CORNERS[1]).last() == Some(&103)
    })?;
    t.resize(28, 103)?;
    t.wait("two, a cell short of it", |t| {
        cards(t) == 2 && !t.shows("side-one") && t.shows("reply")
    })?;
    t.resize(28, 83)?;
    t.wait("one across the window, a cell short of two", |t| {
        cards(t) == 1
            && columns_of(t, 0, CORNERS[1]) == [82]
            && lit_cards(t, 0) == [0]
            && t.shows("[ msg-one ]")
    })?;
    // What it costs: the same windows hold a column more without the borders.
    let mut flat = Term::open("headed", 28, 103)?;
    flat.wait("three flat columns in the same window", |t| {
        columns_of(t, 3, SIDE).len() == 2
    })?;
    flat.resize(28, 83)?;
    flat.wait("and two", |t| columns_of(t, 3, SIDE).len() == 1)
}

fn a_card_without_a_header_has_the_title() -> Result<(), String> {
    let mut t = Term::open("framed-bare", 28, 140)?;
    t.wait("the title at the top of the list's card", |t| {
        whole(t) && columns_of(t, 0, CORNERS[0]).len() == 3 && in_card(t, 0, 1, 1, "headed")
    })?;
    let first = t.line(1);
    let words = first.split(|c: char| !c.is_alphanumeric());
    if words.filter(|w| !w.is_empty()).ne(["headed"]) {
        return Err(format!(
            "  more than the title is in the headers\n{}",
            t.grid
        ));
    }
    t.send("k")?;
    t.send("j")?;
    t.wait("with no stop, k from the first row goes nowhere", |t| {
        t.shows("[ msg-two ]")
    })
}

fn a_flat_screen_has_no_cards() -> Result<(), String> {
    let mut t = Term::open("headed", 28, 140)?;
    t.wait("the headers on the first line, a divider between", |t| {
        whole(t) && t.line(0).contains("Acme") && columns_of(t, 0, SIDE).len() == 2
    })?;
    let screen = t.grid.to_string();
    if screen.contains(CORNERS) {
        return Err(format!("  a corner on a flat screen\n{}", t.grid));
    }
    // And nothing around the columns to shade: only the footer has a surface.
    let shaded = |row: &Vec<bool>| row.iter().any(|&l| l);
    match t.grid.lifted[..27].iter().position(shaded) {
        // The row under the cursor has its band.
        Some(1) | None => Ok(()),
        Some(row) => Err(format!("  row {row} is shaded\n{}", t.grid)),
    }
}

/// The label the brackets are closed on.
fn held(t: &Term) -> Option<String> {
    let screen = t.grid.to_string();
    let (_, after) = screen.split_once("[ ")?;
    Some(after.split_once(" ]")?.0.to_string())
}

fn walk(t: &mut Term, keys: &[(&str, &str)]) -> Result<(), String> {
    for (key, to) in keys {
        t.send(key)?;
        t.wait(&format!("{key} goes to {to}"), |t| {
            held(t).as_deref() == Some(to)
        })?;
    }
    Ok(())
}

fn boxes_are_walked_as_they_stand() -> Result<(), String> {
    let mut t = Term::open("boxes", 40, 140)?;
    t.wait("the first card", |t| held(t).as_deref() == Some("ada"))?;
    walk(
        &mut t,
        &[
            ("l", "brook"),
            ("j", "dune"),
            ("h", "cove"),
            ("j", "2 more"),
            ("j", "\u{25be} south"),
            ("j", "elm"),
            ("gg", "\u{25be} north"),
        ],
    )?;
    // Nothing is left of a card at the edge, so `h` is the sidebar's.
    t.send("jh")?;
    t.wait("the sidebar", |t| held(t).as_deref() == Some("side-one"))?;
    t.send("l")?;
    t.wait("back on the card", |t| held(t).as_deref() == Some("ada"))?;
    t.send("ll")?;
    t.wait("past the last card, the pane", |t| {
        lit_cards(t, 0).last() == Some(&(columns_of(t, 0, CORNERS[0]).len() - 1))
    })
}

/// The footer said `l`, which goes to the next card, so from any but the last in
/// a row nothing on the screen told how to get to that card's pane.
fn among_boxes_the_footer_names_the_key_to_the_pane() -> Result<(), String> {
    let mut t = Term::open("boxes", 40, 140)?;
    t.wait("the first of a row, and the way to its pane", |t| {
        held(t).as_deref() == Some("ada") && t.footer().contains("space to the pane")
    })?;
    t.send(" ")?;
    t.wait("the pane", |t| {
        lit_cards(t, 0).last() == Some(&(columns_of(t, 0, CORNERS[0]).len() - 1))
            && !t.footer().contains("space to the pane")
    })?;
    t.send("h")?;
    t.wait("the same card", |t| held(t).as_deref() == Some("ada"))?;
    t.resize(40, 60)?;
    t.wait("the same key with the pane out of sight", |t| {
        t.shows("space opens what is beside") && !t.shows("l opens what is beside")
    })?;
    t.send(" ")?;
    t.wait("the pane alone", |t| !t.shows("space opens what is beside"))
}

fn boxes_scroll_with_the_cursor() -> Result<(), String> {
    let mut t = Term::open("boxes", 14, 140)?;
    t.wait("the top", |t| held(t).as_deref() == Some("ada"))?;
    t.send("G")?;
    t.wait("the end, and the note after it", |t| {
        held(t).as_deref() == Some("elm")
            && t.grid.to_string().contains("nothing else")
            && !t.grid.to_string().contains("north")
    })?;
    t.send("gg")?;
    t.wait("the top again, with its edge", |t| {
        held(t).as_deref() == Some("\u{25be} north") && columns_of(t, 0, CORNERS[0]).len() == 3
    })
}

fn a_filter_leaves_the_cards_it_finds() -> Result<(), String> {
    let mut t = Term::open("boxes", 40, 140)?;
    t.wait("the cards", |t| held(t).as_deref() == Some("ada"))?;
    // What a card says in its lines is found, and not only its name.
    t.send("/rowing\r")?;
    t.wait("only the card that says so", |t| {
        let screen = t.grid.to_string();
        held(t).as_deref() == Some("dune") && screen.contains("north") && !screen.contains("cove")
    })?;
    t.send("\x1b")?;
    t.wait("all of them", |t| t.grid.to_string().contains("cove"))
}

fn a_line_of_the_pane_can_be_picked() -> Result<(), String> {
    let mut t = Term::open("boxes", 40, 140)?;
    t.wait("the first card", |t| held(t).as_deref() == Some("ada"))?;
    walk(
        &mut t,
        &[("$", "open"), ("j", "stop"), ("k", "open"), ("j", "stop")],
    )?;
    t.send("\r")?;
    t.wait("the second is done, to the card it is about", |t| {
        held(t).as_deref() == Some("stop")
    })?;
    walk(&mut t, &[("h", "ada")])?;
    t.wait("said in the footer", |t| {
        t.grid.to_string().contains("did 1 to row 1")
    })?;
    // The next time in is a new question, and starts at the first.
    walk(&mut t, &[("$", "open")])
}

fn a_stop_out_of_view_is_scrolled_to() -> Result<(), String> {
    let mut t = Term::open("boxes", 14, 140)?;
    t.wait("the pane from its top", |t| {
        held(t).as_deref() == Some("ada") && t.grid.to_string().contains("fact 0")
    })?;
    walk(&mut t, &[("$", "open"), ("j", "stop")])
}

fn boxes_have_no_card_around_them() -> Result<(), String> {
    let mut t = Term::open("boxes", 40, 140)?;
    t.wait("the cards", |t| {
        whole(t) && held(t).as_deref() == Some("ada")
    })?;
    // The sidebar, the first box and the pane, level with each other.
    if columns_of(&t, 0, CORNERS[0]).len() != 3 {
        return Err(format!("  not three boxes on the first row\n{}", t.grid));
    }
    let row = t.grid.to_string();
    let line = row.lines().position(|l| l.contains("ada")).unwrap_or(0);
    let edge = column_of(&t, line, "[ ada").map(|x| x - 1);
    if edge.and_then(|x| t.grid.ink[line][x]) != Some(211) {
        return Err(format!(
            "  the card under the cursor is not lit\n{}",
            t.grid
        ));
    }
    Ok(())
}

fn a_sidebar_cursor_follows_its_row_id() -> Result<(), String> {
    let mut t = Term::open("three", 28, 120)?;
    t.wait("initial frame", |t| t.shows("side-chan"))?;
    t.send("h")?; // focus sidebar
    t.send("j")?; // move onto side-second (id=2)
    t.wait("cursor on side-second", |t| {
        t.bracketed().as_deref() == Some("side-second")
    })?;
    // `u` inserts a new unread row above side-chan & side-second
    t.send("u")?;
    t.wait(
        "new unread row appears and cursor stays on side-second",
        |t| t.shows("side-unread") && t.bracketed().as_deref() == Some("side-second"),
    )
}

fn a_pty_modal_runs_a_child_and_returns_its_result() -> Result<(), String> {
    let mut t = Term::open("three", 28, 120)?;
    t.wait("initial frame", |t| t.shows("chat-msg"))?;
    t.send("i")?;
    t.wait("embedded pty modal renders child output", |t| {
        t.shows("inside-modal")
    })?;
    t.send("hello from pty\r")?;
    t.wait(
        "modal closes and delivers result to Screen::answered",
        |t| !t.shows("inside-modal") && t.footer().contains("draft=hello from pty"),
    )
}

/// A picture is drawn by cells that name it, so the terminal has to have it
/// before the first of them, and only needs it once.
fn a_picture_scrolls_with_the_text_it_is_in() -> Result<(), String> {
    // Too short for the list: the picture starts below the window.
    let mut t = Term::open_unanswered("album", 14, 100)?;
    t.wait("the question about pictures", |t| {
        contains(&t.raw, b"\x1b_Gi=31") && contains(&t.raw, b"\x1b[c")
    })?;
    // The two cursor reports: the symbol took one cell, the placement none.
    t.send("\x1b_Gi=31;OK\x1b\\\x1bP>|WezTerm 1\x1b\\\x1b[1;2R\x1b[1;1R\x1b[?65;1c")?;
    t.wait("the first frame", |t| t.shows("line-0"))?;
    let first = |t: &Term, what: &[u8]| t.raw.windows(what.len()).position(|w| w == what);
    const SENT: &[u8] = b"\x1b_Ga=t,";
    if contains(&t.raw, SENT) {
        return Err("  a picture out of view was sent".into());
    }
    let tile = tui_core::image::PLACEHOLDER;
    let tiles = |t: &Term| {
        let screen = t.grid.to_string();
        screen.lines().filter(|l| l.contains(tile)).count()
    };
    t.send("G")?;
    t.wait("the last line, with the picture over it", |t| {
        t.shows("line-29") && tiles(t) == 3
    })?;
    let drawn = first(&t, tile.to_string().as_bytes());
    if first(&t, SENT) > drawn || first(&t, b"\x1b_Ga=p,U=1") > drawn {
        return Err("  the picture was drawn before it was sent".into());
    }
    t.send("gg")?;
    t.wait("the top, without it", |t| {
        t.shows("line-0") && tiles(t) == 0
    })?;
    t.send("G")?;
    t.wait("the picture again", |t| tiles(t) == 3)?;
    t.resize(16, 100)?;
    t.wait("it after a clear", |t| t.shows("line-29") && tiles(t) == 3)?;
    match t.raw.windows(SENT.len()).filter(|w| *w == SENT).count() {
        1 => Ok(()),
        n => Err(format!("  the picture was sent {n} times")),
    }
}

/// The title is drawn apart from the rows, so its picture is sent apart too.
fn a_title_has_its_picture_and_its_end() -> Result<(), String> {
    let mut t = Term::open_unanswered("portrait", 14, 60)?;
    t.wait("the question about pictures", |t| {
        contains(&t.raw, b"\x1b_Gi=31") && contains(&t.raw, b"\x1b[c")
    })?;
    t.send("\x1b_Gi=31;OK\x1b\\\x1bP>|WezTerm 1\x1b\\\x1b[1;2R\x1b[1;1R\x1b[?65;1c")?;
    t.wait("the title", |t| t.shows("somebody"))?;
    let tile = tui_core::image::PLACEHOLDER.to_string();
    let first = |what: &[u8]| t.raw.windows(what.len()).position(|w| w == what);
    let (sent, drawn) = (first(b"\x1b_Ga=t,"), first(tile.as_bytes()));
    if sent.is_none() || drawn.is_none() || sent > drawn {
        return Err(format!("  sent at {sent:?}, drawn at {drawn:?}"));
    }
    // In cells: the marks on the picture's take none.
    let ends = |t: &Term, at: usize| {
        let title = t.grid.line(0);
        let title = title.trim_end();
        title.ends_with("END") && tui_core::width::width(title) == at
    };
    t.wait("its end at the right", |t| ends(t, 58))?;
    t.resize(14, 80)?;
    t.wait("it at the new right", |t| ends(t, 78))
}

/// The PTY holds only part of a long paste until the program reads. The rest was
/// dropped, closing marker included, which left the editor waiting for its end.
fn a_long_paste_reaches_a_program_that_reads_late() -> Result<(), String> {
    let mut t = Term::open("three", 28, 120)?;
    t.wait("the first frame", |t| t.shows("chat-msg"))?;
    t.send("u")?;
    t.wait("the program, not reading yet", |t| t.shows("reads-late"))?;
    // The `z` is typed while the paste is still waiting, and must stay behind it.
    t.send(&format!("{}z", long_paste()))?;
    t.wait("all of it to arrive, in order", |t| {
        t.footer().contains("draft=whole")
    })
}

/// A bracketed paste several times what a PTY holds (about 64 KiB on Linux).
/// Its lines are numbered, so a piece lost or out of place is a difference.
fn long_paste() -> String {
    let lines: String = (0..20_000).map(|n| format!("line {n:06}\r")).collect();
    format!("\x1b[200~{lines}\x1b[201~")
}

/// The one that mattered. A sidebar pick changes what the list holds and
/// returns `Flow::Dirty`; the list was never re-read, so it went on showing
/// the old rows while `enter` opened the new row at that position.
fn a_sidebar_pick_reaches_the_list() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("the first frame", |t| t.shows("alpha-0"))?;
    t.send("h")?; // list -> sidebar
    t.send("j")?; // onto pick-bravo
    t.send("\r")?;
    t.wait("the list to follow the pick", |t| {
        t.shows("bravo-0") && !t.shows("alpha-0")
    })?;
    t.send("l")?; // back to the list
    t.send("j")?; // the second row DRAWN
    t.send("\r")?;
    t.wait("enter to open the row that is drawn", |t| {
        t.shows("opened bravo-1")
    })
}

/// The sidebar shared the list's brackets, so they sat on whichever sidebar
/// row had the LIST cursor's number.
fn the_sidebar_wears_its_own_brackets() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("the first frame", |t| t.shows("alpha-0"))?;
    t.send("h")?;
    t.send("j")?;
    t.wait("the brackets on the sidebar's cursor", |t| {
        t.bracketed().as_deref() == Some("pick-bravo")
    })
}

/// A sidebar row that closes takes the cursor to where the screen says, not
/// to whatever now has the old row's number. Here `h` on the second row
/// answers `Flow::Retarget` and asks for the first.
fn a_screen_can_move_its_sidebar_cursor() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("the first frame", |t| t.shows("alpha-0"))?;
    t.send("h")?;
    t.send("j")?;
    t.wait("the cursor on the second sidebar row", |t| {
        t.bracketed().as_deref() == Some("pick-bravo")
    })?;
    t.send("h")?;
    t.wait("the cursor where the screen put it", |t| {
        t.bracketed().as_deref() == Some("pick-alpha")
    })
}

/// `l` on a sidebar screen's list used to move focus into a pane the screen
/// does not have. If it still did, the `h` after it would only bring focus
/// BACK to the list; with nothing entered, `h` crosses to the sidebar.
fn a_sidebar_screen_has_no_pane_to_enter() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("the first frame", |t| t.shows("alpha-0"))?;
    t.send("l")?;
    t.send("h")?;
    t.wait("h to cross to the sidebar", |t| {
        t.footer().contains("enter pick")
    })
}

/// `answered` returning `Flow::Ask` got no second field.
fn a_question_can_be_answered_with_a_question() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("a")?;
    t.wait("the first question", |t| t.footer().contains("first:"))?;
    t.send("one\r")?;
    t.wait("the second question", |t| t.footer().contains("second:"))?;
    t.send("two\r")?;
    t.wait("both answers to arrive", |t| {
        t.footer().contains("answers=one,two")
    })
}

/// The first key is the tab. And it is where the keys START, not where a screen
/// that moves its own cursor sends them: that goes through the same opening.
fn a_screen_can_open_on_its_tab_strip() -> Result<(), String> {
    let mut t = Term::open("strip-first", 24, 100)?;
    t.wait("the keys on the strip", |t| {
        t.shows("one-0") && t.footer().contains("pick a tab")
    })?;
    t.send("l")?;
    t.wait("the other tab", |t| t.shows("pick-alpha"))?;
    t.send("jh")?; // into its list, and across to its sidebar
    t.send("j")?;
    t.wait("the second sidebar row", |t| t.shows("[ pick-bravo ]"))?;
    t.send("h")?; // answers `Flow::Retarget`
    t.wait("the keys still in the sidebar", |t| {
        t.shows("[ pick-alpha ]") && t.footer().contains("l to the list")
    })
}

/// A filter typed on one tab emptied the next one.
fn a_filter_stays_on_its_own_tab() -> Result<(), String> {
    let mut t = Term::open("tabs", 24, 100)?;
    t.wait("the first frame", |t| t.shows("one-0"))?;
    t.send("/")?;
    t.send("one-1\r")?;
    t.wait("the filter to be kept", |t| {
        t.footer().contains("filtering on \"one-1\"")
    })?;
    t.send("k")?; // already on the first row: the door to the strip
    t.wait("focus on the strip", |t| t.footer().contains("pick a tab"))?;
    t.send("l")?;
    t.wait("the other tab's rows", |t| t.shows("two-0"))
}

/// `esc` on a kept filter reused the cursor's POSITION as a row index, so it
/// landed on an unrelated row.
fn clearing_a_filter_keeps_the_cursor_on_its_row() -> Result<(), String> {
    let mut t = Term::open("plain", 40, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("/")?;
    t.send("plain-2\r")?;
    t.send("j")?;
    t.send("j")?;
    t.wait("the cursor on the third match", |t| {
        t.bracketed().as_deref() == Some("plain-21")
    })?;
    t.send("\x1b")?;
    t.wait("everything back, cursor where it was", |t| {
        t.shows("plain-0 ") && t.bracketed().as_deref() == Some("plain-21")
    })
}

/// With every row filtered away the cursor's row fell back to 0, and a key
/// acted on it unseen. Here `a` would open a field; the `/` after it would
/// then be typed INTO that field and no filter field would ever appear.
fn a_filter_hiding_every_row_sends_no_keys() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("/")?;
    t.send("zzzz\r")?;
    t.wait("the filter to be kept", |t| {
        t.footer().contains("filtering on \"zzzz\"")
    })?;
    t.send("a")?;
    t.send("/")?;
    t.wait("the filter field, and no question", |t| {
        t.footer().contains("filter: zzzz")
    })
}

/// With every group closed `/` found nothing and hid nothing: the screen went on
/// showing the two headings whatever was typed.
fn a_filter_looks_in_closed_groups() -> Result<(), String> {
    let mut t = Term::open("folders", 24, 100)?;
    t.wait("the first frame", |t| t.shows("private"))?;
    t.send("/tide")?;
    t.wait("the one row, in its group, with the cursor on it", |t| {
        t.bracketed().as_deref() == Some("tide-clock") && !t.shows("private") && t.shows("1 of 4")
    })?;
    // Abandoned, it is the screen it was before.
    t.send("\x1b")?;
    t.wait("both groups closed again", |t| {
        t.shows("private") && !t.shows("tide-clock") && !t.shows("ledger")
    })
}

/// `h` onto a sidebar that can be filtered, and then `keys`.
fn in_the_sidebar(keys: &str) -> Result<Term, String> {
    let mut t = Term::open("places", 24, 110)?;
    t.wait("the first frame", |t| t.shows("note-har"))?;
    t.send("h")?;
    t.wait("the keys in the sidebar", |t| {
        t.footer().contains("enter pick")
    })?;
    t.send(keys)?;
    Ok(t)
}

fn a_filter_in_the_sidebar_leaves_the_list_alone() -> Result<(), String> {
    let mut t = in_the_sidebar("/har")?;
    // `harvest` is in the group that was closed.
    t.wait("what matches in the sidebar, and all of the list", |t| {
        t.footer().contains("filter: har")
            && t.bracketed().as_deref() == Some("harbor")
            && t.shows("harvest")
            && !t.shows("hill")
            && !t.shows("moon")
            && t.shows("note-two")
    })
}

/// The screen has to be given ITS index and not the position drawn: `moon` is
/// the second row here, and the sixth of the sidebar.
fn a_filtered_sidebar_opens_the_row_that_is_drawn() -> Result<(), String> {
    let mut t = in_the_sidebar("/moon\r")?;
    t.wait("the filter to be kept", |t| {
        t.footer().contains("filtering on \"moon\"") && !t.shows("harbor")
    })?;
    t.send("\r")?;
    t.wait("the row under the cursor", |t| t.shows("opened=moon."))?;
    // What was found stays in sight when the filter goes.
    t.send("\x1b")?;
    t.wait("all of it, the cursor and its group as they were", |t| {
        t.bracketed().as_deref() == Some("moon")
            && t.shows("harvest")
            && t.shows("harbor")
            && !t.footer().contains("filtering on")
    })
}

fn a_sidebar_filter_abandoned_is_the_sidebar_it_was() -> Result<(), String> {
    let mut t = in_the_sidebar("jj")?;
    t.wait("the cursor on hill", |t| {
        t.bracketed().as_deref() == Some("hill")
    })?;
    for clear in ["\x15\x1b", "\x1b"] {
        t.send("/moon")?;
        t.wait("the row found", |t| {
            t.bracketed().as_deref() == Some("moon")
        })?;
        t.send(clear)?;
        t.wait("the group closed and the cursor back", |t| {
            t.bracketed().as_deref() == Some("hill")
                && !t.shows("moon")
                && !t.footer().contains("filter:")
        })?;
    }
    Ok(())
}

fn a_sidebar_filter_hiding_every_row_sends_no_keys() -> Result<(), String> {
    let mut t = in_the_sidebar("/zzzz\r")?;
    t.wait("the filter to be kept", |t| {
        t.footer().contains("filtering on \"zzzz\"")
    })?;
    t.send("\r\x1b")?;
    t.wait("all of it, and nothing opened", |t| {
        t.shows("harbor") && t.shows("opened=.")
    })
}

fn both_columns_can_be_filtered_and_esc_clears_its_own() -> Result<(), String> {
    let mut t = in_the_sidebar("/hill\r")?;
    t.wait("the sidebar narrowed", |t| !t.shows("harbor"))?;
    t.send("l/two\r")?;
    t.wait("the list narrowed too, and both said", |t| {
        !t.shows("note-har")
            && t.footer().contains("filtering on \"two\"")
            && t.footer().contains("the sidebar is filtered on \"hill\"")
    })?;
    t.send("\x1b")?;
    t.wait("the list whole, and the sidebar not", |t| {
        t.shows("note-har") && !t.shows("harbor")
    })?;
    t.send("\x1b")?;
    t.wait("the sidebar whole from the list", |t| t.shows("harbor"))
}

/// A sidebar that does not ask for a filter: `/` is about the list from there.
fn a_sidebar_of_controls_filters_the_list() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("the first frame", |t| t.shows("alpha-0"))?;
    t.send("h/alpha-2")?;
    t.wait("the list narrowed and the sidebar whole", |t| {
        t.shows("alpha-2") && !t.shows("alpha-0") && t.shows("pick-bravo")
    })
}

/// A filter that found something leaves the cursor on it, so its group stays
/// open when the filter goes, and only its group.
fn groups_are_put_back_after_a_filter() -> Result<(), String> {
    let mut t = Term::open("folders", 24, 100)?;
    t.wait("the first frame", |t| t.shows("private"))?;
    t.send("/tide\r")?;
    t.wait("the filter to be kept", |t| {
        t.shows("filtering on \"tide\"")
    })?;
    t.send("\x1b")?;
    t.wait("the rest of its group, and the cursor still on it", |t| {
        t.bracketed().as_deref() == Some("tide-clock")
            && t.shows("lighthouse")
            && t.shows("private")
            && !t.shows("ledger")
            && t.shows("told 3")
    })?;
    // Again, and emptied by hand this time. The row to go back to is one of the
    // list as it is now.
    t.send("/ledger\r")?;
    t.wait("the other group's row", |t| {
        t.bracketed().as_deref() == Some("ledger")
    })?;
    t.send("/\x15")?; // ctrl-u
    t.wait("everything that was open before", |t| {
        t.shows("filter: \u{2588}") && t.shows("lighthouse")
    })?;
    t.send("\x1b")?;
    t.wait("the cursor where it was", |t| {
        t.bracketed().as_deref() == Some("ledger") && t.shows("lighthouse")
    })
}

/// The groups opened for a filter were another tab's by the time it was gone.
fn a_tab_left_with_a_filter_on_gets_its_groups_back() -> Result<(), String> {
    let mut t = Term::open("folder-tabs", 24, 100)?;
    t.wait("the first frame", |t| t.shows("private"))?;
    t.send("/tide\r")?;
    t.wait("the filter to be kept", |t| t.shows("filtering on"))?;
    t.send("kk")?; // onto the heading, and off it
    t.wait("focus on the strip", |t| t.shows("pick a tab"))?;
    t.send("l")?;
    t.wait("the other tab", |t| t.shows("two-0"))?;
    t.send("h")?;
    t.wait("this one as it was", |t| {
        t.shows("private") && t.shows("public") && !t.shows("tide-clock")
    })
}

/// `tab` goes through what the word could be, as it does on vim's command line,
/// and the names are on the screen before anything is typed.
fn tab_fills_in_the_word() -> Result<(), String> {
    let mut t = Term::open("folders", 24, 100)?;
    t.wait("the first frame", |t| t.shows("private"))?;
    t.send("/")?;
    t.send("tide")?;
    t.send("\x17")?; // ctrl-w
    t.wait("the word to be gone", |t| t.shows("filter: \u{2588}"))?;
    t.send("o\t")?;
    t.wait("the field's name, and what it holds", |t| {
        t.shows("filter: owner:\u{2588}") && t.shows("tab  sam-dev  BurntSushi")
    })?;
    t.send("\t")?;
    t.wait("the first of them", |t| {
        t.shows("owner:sam-dev\u{2588}") && t.shows("3 of 4")
    })?;
    t.send("\t")?;
    t.wait("the second", |t| {
        t.shows("owner:BurntSushi\u{2588}") && t.shows("1 of 4")
    })?;
    t.send("\t")?;
    t.wait("round again", |t| t.shows("owner:sam-dev\u{2588}"))
}

/// `a` on a list of pull requests ticked the ones `/` had hidden as well.
fn a_screen_is_told_what_a_filter_left() -> Result<(), String> {
    let mut t = Term::open("folders", 24, 100)?;
    t.wait("the first frame", |t| t.shows("sees all"))?;
    t.send("/owner:sam tide\r")?;
    t.wait("its group and it", |t| t.shows("sees 2"))?;
    t.send("\x1b")?;
    t.wait("everything", |t| t.shows("sees all"))
}

/// A scroll offset belongs to the row it was scrolled on. It used to carry
/// over, so the next row's pane opened part-way down.
fn a_scrolled_pane_does_not_follow_the_cursor() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("pane 0 line 0"))?;
    t.send("l")?;
    t.send("j")?;
    t.send("j")?;
    t.wait("the pane to scroll", |t| {
        t.line(1).contains("pane 0 line 2")
    })?;
    t.send("h")?;
    t.send("j")?;
    t.wait("the next row's pane from its top", |t| {
        t.line(1).contains("pane 1 line 0")
    })
}

/// A label truncated to the column left no cell for the closing bracket, so
/// such a row never wore them.
fn a_long_label_still_wears_the_brackets() -> Result<(), String> {
    let mut t = Term::open("long", 24, 100)?;
    t.wait("brackets inside the left column", |t| {
        let column: String = t.grid.cells[1].iter().take(52).collect();
        column.contains('[') && column.contains(']') && column.contains('\u{2026}')
    })
}

/// A window with one column has not drawn the pane until it is gone into, and
/// the footer must still name the keys of the stops found there.
fn a_pane_alone_in_the_window_names_the_keys_of_its_stops() -> Result<(), String> {
    let mut t = Term::open("late-stops", 24, 70)?;
    t.wait("the list alone", |t| t.shows("plain-1"))?;
    t.send("l")?;
    t.wait("the pane, with the keys of its stops", |t| {
        t.shows("pane 0 line 1") && t.shows("enter picks")
    })
}

/// Each row's pane has stops of its own, the first of them below what fits. In
/// a window with one column none is known when the pane is gone into: at first
/// there are none, and after that they are the last row's. The brackets, the
/// footer and the next key are about this row's all the same.
fn a_pane_alone_in_the_window_starts_at_its_own_first_stop() -> Result<(), String> {
    let bracketed = |t: &Term, text: &str| {
        let line = |cells: &Vec<char>| cells.iter().collect::<String>();
        let on = |l: String| l.contains(text) && l.contains('[');
        t.grid.cells.iter().map(line).any(on)
    };
    let mut t = Term::open("far-stops", 24, 70)?;
    t.wait("the list alone", |t| t.shows("row 0"))?;
    t.send("l")?;
    t.wait("the only stop of the first row, in sight", |t| {
        bracketed(t, "row 0 line 40") && t.shows("sets 0 of row 0")
    })?;
    t.send("h")?;
    t.wait("the list again", |t| {
        t.shows("row 1") && !t.shows("line 40")
    })?;
    t.send("j")?;
    // Brackets that still travel would draw the footer again, right by luck.
    t.quiet()?;
    t.send("l")?;
    t.wait("the first stop of the second row, and its keys", |t| {
        bracketed(t, "row 1 line 30") && t.shows("sets 0 of row 1")
    })?;
    t.send("j")?;
    t.wait("its second stop, which the first row has not", |t| {
        bracketed(t, "row 1 line 50") && t.shows("sets 1 of row 1")
    })
}

/// The items of a menu opened from a pane's stop start in the column the stop's
/// own text does. The footer has fewer keys to name while it is open, and keeps
/// its rows all the same, or everything above it would move.
fn a_menu_from_a_pane_lines_up_with_its_stop_and_moves_nothing() -> Result<(), String> {
    let column = |t: &Term, text: &str| {
        let find = |cells: &Vec<char>| {
            let line: String = cells.iter().collect();
            line.find(text).map(|at| line[..at].chars().count())
        };
        t.grid.cells.iter().find_map(find)
    };
    // The rows the divider is on, which end where the footer begins.
    let divided = |t: &Term| {
        let has = |cells: &&Vec<char>| cells[..60].contains(&'\u{2502}');
        t.grid.cells.iter().filter(has).count()
    };
    let mut t = Term::open("stop-menu", 24, 100)?;
    t.wait("the list", |t| t.shows("one"))?;
    t.send("l")?;
    t.wait("the keys the screen names for its stop", |t| {
        t.shows("space opens the menu") && !t.shows("enter picks")
    })?;
    let (stop, rows) = (column(&t, "a stop"), divided(&t));
    t.send(" ")?;
    t.wait("the menu, in line with the stop", |t| {
        t.shows("enter pick") && stop.is_some() && column(t, "first item") == stop
    })?;
    let now = divided(&t);
    // The menu's own edge takes the divider's place beside its four rows.
    match now + 4 == rows {
        true => Ok(()),
        false => Err(format!("{rows} rows were divided, and {now} are")),
    }
}

/// A screen that asks (`Screen::wide_cursor`) has its brackets in the first
/// and last cell of the list's column, on every row the cursor goes to. One
/// that does not has them by the label.
fn wide_brackets_stand_at_the_edges_of_the_list() -> Result<(), String> {
    let at = |t: &Term, row: usize| {
        let cells = &t.grid.cells[row];
        let divider = cells.iter().position(|&c| c == '\u{2502}')?;
        let open = cells[..divider].iter().position(|&c| c == '[')?;
        let close = cells[..divider].iter().position(|&c| c == ']')?;
        Some((open, close, divider))
    };
    let mut t = Term::open("wide-cursor", 24, 100)?;
    t.wait("the first row's brackets at the edges", |t| {
        at(t, 1).is_some_and(|(open, close, divider)| open == 0 && close == divider - 1)
    })?;
    t.send("j")?;
    t.wait("the next row's there too, and none left behind", |t| {
        at(t, 1).is_none()
            && at(t, 2).is_some_and(|(open, close, divider)| open == 0 && close == divider - 1)
    })?;

    let mut t = Term::open("plain", 24, 100)?;
    t.wait("by the label without it", |t| {
        at(t, 1).is_some_and(|(open, close, divider)| open > 0 && close < divider - 1)
    })
}

/// `h` on a group's child closes the group and answers `Flow::Dirty`. The
/// cursor kept its position, which was now the blank row under the heading:
/// no brackets, an empty pane and a dead `enter`.
fn a_closed_group_leaves_the_cursor_on_a_row() -> Result<(), String> {
    let mut t = Term::open("tree", 24, 100)?;
    t.wait("the first frame", |t| t.shows("child-0"))?;
    t.send("j")?;
    t.wait("the cursor on a child", |t| {
        t.bracketed().as_deref() == Some("child-0")
    })?;
    t.send("h")?;
    t.wait("the cursor on the heading, and the screen told so", |t| {
        !t.shows("child-0")
            && t.bracketed().as_deref() == Some("group")
            && t.footer().starts_with("told 0")
    })
}

/// Text a screen was handed -- here a title, a label, a badge and a pane line
/// each carrying an escape sequence -- reaches the terminal as text. The
/// sequences are the clipboard-setting OSC 52, a device status request, and a
/// carriage return; none of them may be in what was written.
fn a_screen_cannot_drive_the_terminal() -> Result<(), String> {
    let mut t = Term::open("hostile", 24, 100)?;
    t.wait("every part of the screen", |t| {
        t.shows("title") && t.shows("label") && t.shows("badge") && t.shows("pane line")
    })?;
    t.quiet()?;
    for sent in [&b"\x1b]52"[..], b"\x1b[5n", b"\rpane"] {
        if t.wrote(sent) {
            return Err(format!(
                "  {:?} reached the terminal",
                String::from_utf8_lossy(sent)
            ));
        }
    }
    // Colour is not hostile, and is still there.
    if !t.wrote(b"\x1b[38;5;203mred") {
        return Err("  a colour the screen asked for was taken out".into());
    }
    Ok(())
}

/// The text box draws what it was given to edit, which can be as hostile as
/// anything else on a screen, and did not go through `width::clean`.
fn a_text_box_cannot_drive_the_terminal() -> Result<(), String> {
    let mut t = Term::open("hostile", 24, 100)?;
    t.wait("the first frame", |t| t.shows("label"))?;
    t.send("e")?;
    t.wait("the box", |t| t.shows("box title") && t.shows("body"))?;
    t.quiet()?;
    for sent in [&b"\x1b]52"[..], b"\x1b[5n"] {
        if t.wrote(sent) {
            return Err(format!(
                "  {:?} reached the terminal",
                String::from_utf8_lossy(sent)
            ));
        }
    }
    Ok(())
}

/// The answer is the text as it was, controls and all, with what was pasted.
fn a_text_box_takes_a_paste_and_answers() -> Result<(), String> {
    let mut t = Term::open("hostile", 24, 100)?;
    t.wait("the first frame", |t| t.shows("label"))?;
    t.send("e")?;
    // The screen's own keys would be typed, so the footer stops naming them.
    t.wait("the box, and no keys under it", |t| {
        t.shows("box title") && t.footer().is_empty()
    })?;
    let typed = t.raw.len();
    t.send("\x1b[200~ one\rtwo\x1b[201~")?;
    t.wait("the paste", |t| t.shows("two"))?;
    // It covers the same cells each frame, so a key is not a full redraw.
    if contains(&t.raw[typed..], CLEAR) {
        return Err("  typing in the box cleared the screen".into());
    }
    t.send("\x13")?; // ctrl-s
    t.wait("the answer", |t| {
        t.footer().contains("took 24 chars, 2 lines") && !t.shows("box title")
    })
}

/// A picture is drawn over text, so a canvas under the box covered it; and what
/// the box covered was not drawn again when it closed.
fn a_canvas_is_put_away_under_a_text_box() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas", |t| t.shows("drawn by itself"))?;
    t.quiet()?;
    let open = t.raw.len();
    t.send("e")?;
    t.wait("the box alone", |t| {
        t.shows("over it") && !t.shows("canvas line")
    })?;
    t.send("typed")?;
    t.wait("what was typed", |t| t.shows("typed"))?;
    if contains(&t.raw[open..], PICTURE) {
        return Err("  a picture was drawn over the box".into());
    }
    let closed = t.raw.len();
    t.send("\x1b")?;
    t.wait("the canvas whole again", |t| {
        t.shows("canvas line 9.") && !t.shows("over it") && contains(&t.raw[closed..], PICTURE)
    })
}

/// A tab switched to by the screen itself, from `tick`: the cursor stayed at
/// the old list's position, so `enter` acted on a row nobody chose, and the old
/// list's filter hid the new one's rows.
fn a_screen_that_moves_itself_moves_the_cursor() -> Result<(), String> {
    let mut t = Term::open("jumper", 24, 100)?;
    t.wait("the first frame", |t| t.shows("from-0"))?;
    t.send("/from-1\r")?;
    t.wait("the filter", |t| t.footer().contains("filtering on"))?;
    t.send("x")?;
    t.wait("the other tab, unfiltered", |t| {
        t.shows("to-0") && !t.footer().contains("filtering on")
    })?;
    t.wait("the cursor where it was sent", |t| t.shows("[ to-2 ]"))?;
    t.send("\r")?;
    t.wait("that row to be the one acted on", |t| {
        t.footer().contains("opened to-2")
    })
}

/// `n` in a diff went to the next file and left its name on the last line, with
/// all of its changes under the window. By a key's answer and by the screen's
/// own clock alike.
fn a_row_jumped_to_has_what_follows_it_in_view() -> Result<(), String> {
    for key in ["n", "t"] {
        let mut t = Term::open("diff", 24, 100)?;
        t.wait("the first frame", |t| t.shows("[ file-00 ]"))?;
        t.send(key)?;
        t.wait("the next file near the top", |t| {
            t.line(3).contains("[ file-30 ]") && t.line(21).contains("line-48")
        })?;
        t.send("j")?;
        t.wait("j to move the cursor and not the list", |t| {
            t.line(4).contains("[ line-31 ]")
        })?;
        t.send(key)?;
        t.wait("the file after it", |t| t.line(3).contains("[ file-60 ]"))?;
        // Three rows from the end, and nothing is drawn under the last one.
        t.send(key)?;
        t.wait("the last file, with the window full", |t| {
            t.line(19).contains("[ file-97 ]") && t.line(21).contains("line-99")
        })?;
    }
    Ok(())
}

/// The list went back to its start before the cursor was looked for, so closing
/// a group in the middle of the window took the whole list with it.
fn a_jump_to_a_row_in_view_does_not_scroll() -> Result<(), String> {
    let mut t = Term::open("diff", 24, 100)?;
    t.wait("the first frame", |t| t.shows("[ file-00 ]"))?;
    t.send(&"j".repeat(40))?;
    t.wait("the cursor further down", |t| {
        t.line(21).contains("[ line-40 ]")
    })?;
    t.send("N")?;
    t.wait("the file it is in, where it was", |t| {
        t.line(11).contains("[ file-30 ]") && t.line(21).contains("line-40")
    })
}

/// Over ssh a frame arrives in pieces, and the piece that cleared the screen
/// was shown before the one that filled it: a blink at every refresh.
fn a_frame_is_shown_whole() -> Result<(), String> {
    let mut t = Term::open("race", 24, 100)?;
    t.wait("the first frame", |t| t.shows("car-00"))?;
    t.send("jjm")?;
    t.wait("the new order", |t| t.line(1).contains("car-30"))?;
    t.quiet()?;
    let raw = String::from_utf8_lossy(&t.raw).into_owned();
    let mut held = false;
    for part in raw.split_inclusive(['h', 'l', 'J']) {
        if part.ends_with("\x1b[?2026h") {
            held = true;
        } else if part.ends_with("\x1b[?2026l") {
            held = false;
        } else if part.ends_with("\x1b[2J") && !held {
            return Err("  the screen was cleared where it could be seen".into());
        }
    }
    Ok(())
}

/// Two closed teams. What is looked for is in the second, which is the first by
/// the time the filter goes: it is that one that stays open, and not whichever
/// is second then. Given up in the field, everything is closed again.
fn a_search_survives_a_list_that_sorts_itself() -> Result<(), String> {
    let mut t = Term::open("teams", 24, 100)?;
    t.wait("the first frame", |t| t.shows("\u{25b8} blue"))?;
    t.send("/blue-2")?;
    t.wait("what was in a closed team", |t| {
        t.shows("[ blue-2 ]") && !t.shows("red")
    })?;
    t.send("\x1b")?;
    t.wait("both teams closed again", |t| {
        t.shows("\u{25b8} red") && t.shows("\u{25b8} blue") && !t.shows("blue-2")
    })?;
    t.send("/blue-2\r")?;
    t.wait("the filter kept", |t| t.footer().contains("filtering on"))?;
    t.send("m")?;
    t.wait("the teams to change places", |t| t.shows("swapped"))?;
    t.send("\x1b")?;
    t.wait("the cursor still on it", |t| {
        t.shows("[ blue-2 ]") && t.shows("\u{25be} blue") && t.shows("\u{25b8} red")
    })
}

/// car-30 goes from far below to the top. The cursor stays on the third line
/// and the screen is told what is under it now. No frame on the way there has
/// a row missing, or one twice.
fn rows_pass_a_cursor_that_stays_put() -> Result<(), String> {
    let mut t = Term::open("race", 24, 100)?;
    t.wait("the first frame", |t| t.shows("car-00"))?;
    t.send("jj")?;
    t.wait("the third row", |t| t.shows("[ car-02 ]"))?;
    t.quiet()?;
    t.raw.clear();
    t.send("m")?;
    t.wait("what is there now", |t| {
        t.line(3).contains("[ car-01 ]") && t.footer().contains("on car-01")
    })?;
    t.quiet()?;
    if !t.line(1).contains("car-30") || t.banded().len() != 1 {
        return Err(format!("  not where it ends:\n{}", t.grid));
    }
    let raw = String::from_utf8_lossy(&t.raw).into_owned();
    let mut seen = Grid::new(24, 100);
    let mut steps = Vec::new();
    for frame in raw.split_inclusive("\x1b[?2026l") {
        seen.feed(frame.as_bytes());
        // Before the first clear the grid has none of what was there.
        if !seen.line(5).contains("car-") {
            continue;
        }
        let cars: Vec<String> = (1..22)
            .filter_map(|r| Some(seen.line(r).split_once("car-")?.1.get(..2)?.to_string()))
            .collect();
        let mut once = cars.clone();
        once.sort();
        once.dedup();
        if cars.len() != 21 || once.len() != cars.len() {
            return Err(format!("  a frame with a row missing or twice:\n{seen}"));
        }
        if let Some(at) = cars.iter().position(|c| c == "30") {
            steps.push(at);
        }
    }
    steps.dedup();
    if steps.len() < 3 || !steps.is_sorted_by(|a, b| a > b) {
        return Err(format!("  it was not seen on its way up: {steps:?}"));
    }
    Ok(())
}

/// `f` sends the row under the cursor down ten places and the cursor with it.
/// The list was scrolled, and opening it again would have put it at the top.
fn a_cursor_can_go_with_its_row() -> Result<(), String> {
    let mut t = Term::open("race", 24, 100)?;
    t.wait("the first frame", |t| t.shows("car-00"))?;
    t.send("Gkkkkkkkkkkkkkkk")?;
    t.wait("a row further down", |t| t.shows("[ car-24 ]"))?;
    t.quiet()?;
    let first = t.line(1);
    t.send("f")?;
    t.wait("the cursor to go with it", |t| {
        t.line(16).contains("[ car-24 ]") && t.footer().contains("on car-24")
    })?;
    t.quiet()?;
    if t.line(1) != first {
        return Err(format!("  the list scrolled:\n{}", t.grid));
    }
    Ok(())
}

/// With the keys in the pane, what it says is being read. The list puts
/// another row where the cursor was, and the pane stays with the one it had.
fn a_pane_being_read_stays_on_its_row() -> Result<(), String> {
    let mut t = Term::open("race", 24, 100)?;
    t.wait("the first frame", |t| t.shows("car-00"))?;
    t.send("jjl")?;
    t.wait("the pane to have the keys", |t| {
        t.footer().contains("line 1")
    })?;
    t.send("jm")?;
    t.wait("the new order", |t| t.line(1).contains("car-30"))?;
    t.quiet()?;
    if !t.shows("about car-02") || !t.footer().contains("line 2") {
        return Err(format!("  it is about another row:\n{}", t.grid));
    }
    Ok(())
}

/// A resize redrew the rows and nothing else: the divider stopped where the
/// old screen ended.
fn a_resize_redraws_the_frame() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.resize(34, 100)?;
    t.wait("the divider on the new rows", |t| {
        t.line(28).contains('\u{2502}')
    })
}

/// Scrolled to its end, a list kept its first row where it was when the window
/// grew, and the new half of the window stayed empty.
fn a_taller_window_is_filled_with_rows() -> Result<(), String> {
    let mut t = Term::open("table", 14, 100)?;
    t.wait("the first frame", |t| t.shows("[ row-00 ]"))?;
    t.send("G")?;
    t.wait("the last row", |t| t.shows("[ row-39 ]"))?;
    t.resize(34, 100)?;
    t.wait("rows in all of the window", |t| {
        t.line(1).contains("row-") && t.line(31).contains("40 in all")
    })
}

/// The heading of a table is a row no cursor stops on. Scrolled off, it never
/// came back: `gg` went to the first row that can be picked and no further.
fn rows_past_the_last_stop_can_be_seen() -> Result<(), String> {
    let mut t = Term::open("table", 24, 100)?;
    t.wait("the first frame", |t| t.line(1).contains("NAME"))?;
    t.send("G")?;
    t.wait("what is under the last row", |t| {
        t.shows("[ row-39 ]") && t.line(21).contains("40 in all")
    })?;
    t.send("gg")?;
    t.wait("what is over the first", |t| {
        t.line(1).contains("NAME") && t.line(2).contains("[ row-00 ]")
    })
}

/// `/` from far down a list. The cursor goes to the match and not to the group
/// it is in, and the group was left above the window with room for it below.
fn a_match_is_shown_under_its_heading() -> Result<(), String> {
    let mut t = Term::open("shelf", 24, 100)?;
    t.wait("the first frame", |t| t.shows("shelf"))?;
    t.send("G")?;
    t.wait("the last row", |t| t.shows("[ book-39 ]"))?;
    t.send("/book-07")?;
    t.wait("the match under its group", |t| {
        t.line(1).contains("shelf") && t.line(2).contains("[ book-07 ]")
    })
}

/// Two columns do not fit in 60, and both were drawn anyway with every line of
/// either cut. The one with the keys has the window, and a window made wide
/// again has both.
fn a_narrow_window_shows_one_column_at_a_time() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 60)?;
    t.wait("the list alone, and the way to the pane", |t| {
        t.shows("plain-0") && !t.shows("pane 0") && t.shows("l opens what is beside")
    })?;
    t.send("j")?;
    t.send("l")?;
    t.wait("the pane of that row alone", |t| {
        t.shows("pane 1 line 0") && !t.shows("plain-1")
    })?;
    t.send("h")?;
    t.wait("the list again", |t| {
        t.shows("plain-1") && !t.shows("pane 1")
    })?;
    t.send("<")?;
    t.wait("the list put away is the pane", |t| {
        t.shows("pane 1 line 0") && !t.shows("plain-1")
    })?;
    t.send(">")?;
    t.wait("and the list brought back", |t| {
        t.shows("plain-1") && !t.shows("pane 1")
    })?;
    t.resize(24, 100)?;
    t.wait("both in a wide window", |t| {
        t.shows("plain-1") && t.shows("pane 1 line 0")
    })
}

/// A pane with the window to itself looks like a screen on top, and `-` and
/// `esc` leave one of those. Here they would have left the screen under it.
fn leaving_a_full_pane_goes_to_the_list() -> Result<(), String> {
    for (key, cols) in [("-", 60), ("\x1b", 60), ("-", 100), ("\x1b", 100)] {
        let mut t = Term::open("side", 24, cols)?;
        t.wait("the first frame", |t| t.shows("alpha-0"))?;
        t.send("\r")?; // a screen with a pane, on top of one without
        t.wait("the screen on top", |t| t.shows("opened alpha-0-0"))?;
        t.send("l")?;
        t.send("\r")?;
        t.wait("the pane alone", |t| {
            t.shows("pane 0 line 0") && !t.shows("opened alpha-0-1")
        })?;
        t.send(key)?;
        t.wait("its list", |t| t.shows("opened alpha-0-1"))?;
        t.send(key)?;
        t.wait("and only then the screen under it", |t| {
            t.shows("alpha-1") && !t.shows("opened")
        })?;
    }
    Ok(())
}

/// Enter in the pane went to the row in the list. Here that pushes a screen;
/// in `github` it opened the menu that edits the description of the repository
/// whose README was being read.
fn enter_gives_the_pane_the_window() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas", |t| t.shows("canvas line 0."))?;
    t.send("l")?;
    t.wait("the way to do it", |t| {
        t.footer().contains("enter full width")
    })?;
    t.quiet()?;
    let before = t.raw.len();
    t.send("\r")?;
    t.wait("the canvas at the left edge, whole", |t| {
        t.line(2).starts_with(" canvas line 0.")
            && !t.shows("drawn-0")
            && contains(&t.raw[before..], PICTURE)
    })?;
    t.send("j")?;
    t.wait("the keys still in it", |t| {
        t.footer().contains("line 2 of 100")
    })?;
    t.send("\r")?;
    t.wait("the list beside it again", |t| {
        t.shows("drawn-0") && t.shows("canvas line 1.") && t.footer().contains("line 2 of 100")
    })?;
    t.send("\r")?;
    t.wait("the window", |t| !t.shows("drawn-0"))?;
    t.send("h")?;
    t.wait("h to bring the list back, and the keys to it", |t| {
        t.bracketed().as_deref() == Some("drawn-0") && !t.shows("on-top")
    })
}

/// A document has places to go back to on a row, and `h` left it from any of them.
fn h_in_the_pane_is_the_screens_first() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas", |t| t.shows("canvas line 0."))?;
    t.send("l")?;
    t.wait("the keys in the pane", |t| t.footer().contains("line 1 of"))?;
    t.send("zl")?;
    t.wait("zl to reach the screen", |t| t.shows("aside"))?;
    t.send("h")?;
    t.wait("h to be the screen's", |t| !t.shows("aside"))?;
    // Still in the pane: `j` scrolls it and does not move the list's cursor.
    t.send("j")?;
    t.wait("the keys still in the pane", |t| {
        t.footer().contains("line 2 of")
    })?;
    t.send("h")?;
    t.wait("h to leave when the screen has no use for it", |t| {
        t.bracketed().as_deref() == Some("drawn-0")
    })
}

/// There and as wide as its rows, or not there. The footer names the key that
/// does the other one.
fn the_left_column_is_there_or_not() -> Result<(), String> {
    let divider = |t: &Term| t.line(5).chars().position(|c| c == '\u{2502}');
    let mut t = Term::open("plain", 24, 140)?;
    t.wait("as wide as its rows", |t| {
        divider(t) == Some(24) && t.footer().contains("< collapse")
    })?;
    t.send("<")?;
    t.wait("no list, and the keys in the pane", |t| {
        divider(t).is_none()
            && !t.shows("plain-0")
            && t.footer().contains("j/k scroll")
            && t.footer().contains("> expand")
    })?;
    t.send(">")?;
    t.wait("the list, beside the pane with the keys", |t| {
        divider(t) == Some(24) && t.footer().contains("enter full width")
    })?;
    t.send("<")?;
    t.send("/")?; // it filters the list, so the list has to be there
    t.wait("the list being filtered", |t| {
        t.shows("plain-0") && t.footer().contains("filter:")
    })
}

/// The filters put away, the list keeps the keys and the window until `h`.
fn filters_put_away_stay_away() -> Result<(), String> {
    let mut t = Term::open("side", 24, 100)?;
    t.wait("both columns", |t| {
        t.shows("pick-alpha") && t.shows("alpha-0")
    })?;
    t.send("<")?;
    t.wait("the list alone", |t| !t.shows("pick-alpha"))?;
    t.send("j")?;
    t.wait("the keys in it", |t| {
        t.bracketed().as_deref() == Some("alpha-1") && !t.shows("pick-alpha")
    })?;
    t.send("h")?;
    t.wait("the filters, with the keys", |t| {
        t.bracketed().as_deref() == Some("pick-alpha") && t.shows("alpha-1")
    })
}

/// A list keeps its titles, and the filters are a key away.
fn a_narrow_window_keeps_the_filters_one_key_away() -> Result<(), String> {
    let mut t = Term::open("side", 24, 70)?;
    t.wait("the list alone", |t| {
        t.shows("alpha-0") && !t.shows("pick-alpha")
    })?;
    t.send("h")?;
    t.wait("the filters alone", |t| {
        t.shows("pick-alpha") && !t.shows("alpha-0")
    })?;
    t.send("j")?;
    t.send("\r")?;
    t.send("l")?;
    t.wait("the list the pick left", |t| {
        t.shows("bravo-0") && !t.shows("pick-alpha")
    })
}

/// ctrl-c while a detached child has the terminal signals the whole
/// foreground group, this program included, and its default answer was to die.
fn ctrl_c_stops_the_child_and_not_the_tui() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("d")?;
    // Not before the child says it is running: until then the tty may still
    // be raw, and the byte would be a keystroke rather than a signal.
    t.wait("the child to start", |t| t.wrote(b"ready"))?;
    t.send("\x03")?;
    t.wait("the child to be interrupted", |t| t.wrote(b"interrupted"))?;
    if !t.alive() {
        return Err("  the TUI died with its child".into());
    }
    t.grid.clear();
    t.send("\r")?;
    t.wait("the screen to come back", |t| t.shows("plain-0"))
}

/// A program whose terminal is gone has to end by itself: SIGHUP does not reach
/// one that ignores it or that is not in the foreground, and crossterm reads a
/// closed terminal again and again without returning.
///
/// The second case is a key cut short, which holds crossterm inside its read. A
/// check made between keys would pass the first case and miss this one.
fn a_closed_terminal_ends_the_program() -> Result<(), String> {
    for (state, typed) in [
        ("waiting for a key", ""),
        ("part-way through one", "\x1b[1"),
    ] {
        let mut t = Term::open("deaf", 24, 100)?;
        t.wait("the first frame", |t| t.shows("deaf-0"))?;
        t.send(typed)?;
        t.quiet()?;
        t.master = File::open("/dev/null").map_err(|e| format!("  /dev/null: {e}"))?;
        let start = Instant::now();
        while t.alive() {
            if start.elapsed() > DEADLINE {
                return Err(format!("  still running without a terminal, {state}"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

/// `Flow::DetachIn` runs the child in the directory it names, whatever
/// directory this process was started in.
fn a_detached_child_starts_where_it_is_told() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("w")?;
    t.wait("the child to say where it is", |t| {
        t.wrote(b"/\r\n\r\n  done")
    })?;
    t.grid.clear();
    t.send("\r")?;
    t.wait("the screen to come back", |t| t.shows("plain-0"))
}

/// Nothing reads the mouse, so it is not asked for. And because it is not, a
/// middle click pastes -- so pastes are asked to arrive bracketed.
fn the_mouse_is_left_alone_and_pastes_are_bracketed() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    if t.wrote(b"\x1b[?1000h") || t.wrote(b"\x1b[?1003h") {
        return Err("  mouse reporting was requested".into());
    }
    if !t.wrote(b"\x1b[?2004h") {
        return Err("  bracketed paste was not requested".into());
    }
    Ok(())
}

/// Outside a field a paste is dropped: here its `a` would open a question,
/// and the `/` after it would be typed into that instead of opening the
/// filter. Inside a field its first line is typed and the rest is not.
fn a_paste_is_typed_into_a_field_and_dropped_outside_one() -> Result<(), String> {
    let mut t = Term::open("plain", 40, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("\x1b[200~ad\x1b[201~")?;
    t.send("/")?;
    t.wait("the filter field, and no question", |t| {
        t.footer().starts_with("filter: \u{2588}")
    })?;
    // A terminal sends a pasted line break as a carriage return.
    t.send("\x1b[200~plain-2\rG\x1b[201~")?;
    t.wait("the first pasted line, typed", |t| {
        t.footer().starts_with("filter: plain-2\u{2588}") && t.shows("plain-21")
    })
}

/// A terminal a third of a second away. Its replies used to arrive after the
/// probe had stopped listening, and were read as keys: the `a`s in this
/// colour would open a question, and the `/` would be typed into it.
fn a_late_probe_reply_is_not_typed() -> Result<(), String> {
    let mut t = Term::open_unanswered("plain", 24, 100)?;
    std::thread::sleep(Duration::from_millis(300));
    t.send("\x1b]11;rgb:aaaa/aaaa/aaaa\x07\x1b[?65;1c")?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.send("/")?;
    t.wait("the filter field, and no question", |t| {
        t.footer().starts_with("filter: \u{2588}")
    })
}

/// Behind one row, the whole width of it, and gone from the row it left.
fn the_band_is_on_the_row_under_the_cursor() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.wait("the band on the first row", |t| t.banded() == ["plain-0"])?;
    t.send("j")?;
    t.wait("the band on the second row alone", |t| {
        t.banded() == ["plain-1"]
    })
}

/// A symbol with U+FE0F is as wide as THIS terminal drew it, and one cell in a
/// terminal that did not say. The screen prints what `width` believes.
fn a_color_emoji_is_as_wide_as_the_terminal_drew_it() -> Result<(), String> {
    for (col, says) in [
        (Some(3), "cells-2"),
        (Some(2), "cells-1"),
        (None, "cells-1"),
    ] {
        let mut t = Term::open("emoji", 24, 100)?;
        t.shield = col;
        t.wait(&format!("{says} with the cursor at {col:?}"), |t| {
            t.shows(says)
        })?;
    }
    Ok(())
}

/// Time spent waiting for a key was counted as animation time, so the first
/// frame after a pause had already closed most of the way: a single keypress
/// never drew the brackets at the full spread it had just been given.
fn one_keypress_shows_the_brackets_opening() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.quiet()?;
    let from = t.raw.len();
    t.send("j")?;
    t.wait("the cursor to move", |t| {
        t.bracketed().as_deref() == Some("plain-1")
    })?;
    t.quiet()?;
    // The closing bracket, because the opening one has no room to show it. It is
    // drawn `spread` past the label, which here is seven cells after a margin of
    // three, and the escape counts columns from one.
    const END: usize = 3 + "plain-1".len() + 1;
    let widest = bracket_columns(&t.raw[from..])
        .into_iter()
        .map(|col| col.saturating_sub(END))
        .max();
    match widest {
        Some(4) => Ok(()),
        other => Err(format!(
            "  the widest spread drawn was {other:?}, not Some(4)"
        )),
    }
}

/// The property the blocking poll exists for.
fn an_idle_screen_writes_nothing() -> Result<(), String> {
    let mut t = Term::open("plain", 24, 100)?;
    t.wait("the first frame", |t| t.shows("plain-0"))?;
    t.quiet()?;
    let before = t.raw.len();
    t.pump(Duration::from_millis(500))?;
    match t.raw.len() - before {
        0 => Ok(()),
        n => Err(format!("  {n} bytes written while idle")),
    }
}

const CLEAR: &[u8] = b"\x1b[2J";

/// A canvas holds pictures that cost a lot to send, and a clear takes them
/// all. So neither a cursor moving in the list beside it, nor the keys going
/// into it, nor a scroll inside it may clear the screen.
fn a_canvas_stays_on_the_screen_while_the_list_moves() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas under the pane's own line", |t| {
        t.shows("the heading") && t.shows("canvas line 0") && t.wrote(PICTURE)
    })?;
    t.quiet()?;
    let before = t.raw.len();
    t.send("j")?;
    t.wait("the cursor to move", |t| {
        t.bracketed().as_deref() == Some("drawn-1")
    })?;
    t.send("l")?;
    t.wait("the footer to say where the canvas is", |t| {
        t.footer().contains("line 1 of 100")
    })?;
    t.send("j")?;
    t.wait("the canvas to scroll", |t| {
        t.footer().contains("line 2 of 100") && !t.shows("canvas line 0.")
    })?;
    t.quiet()?;
    if !t.shows("the heading") || !t.shows("canvas line 1.") {
        return Err(format!("  the pane lost something:\n{}", t.grid));
    }
    if contains(&t.raw[before..], CLEAR) {
        return Err("  the screen was cleared under the canvas".into());
    }
    Ok(())
}

/// The other half: where the region really was blanked, everything on the
/// canvas is drawn again, pictures included.
fn a_canvas_is_drawn_whole_after_something_covered_it() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas", |t| t.shows("canvas line 0."))?;
    t.send("G")?; // the row whose pane is only lines
    t.wait("the plain pane alone", |t| {
        t.shows("only lines") && !t.shows("canvas line")
    })?;
    let covered = t.raw.len();
    t.send("gg")?;
    t.wait("the canvas again", |t| {
        t.shows("canvas line 0.") && contains(&t.raw[covered..], PICTURE)
    })?;
    t.send("\r")?; // a screen on top
    t.wait("the screen on top", |t| {
        t.shows("on-top-0") && !t.shows("canvas line")
    })?;
    let covered = t.raw.len();
    t.send("-")?;
    t.wait("the canvas after a pop", |t| {
        t.shows("canvas line 0.") && contains(&t.raw[covered..], PICTURE)
    })?;
    t.quiet()?;
    let covered = t.raw.len();
    t.resize(30, 100)?;
    t.wait("the canvas after a resize", |t| {
        contains(&t.raw[covered..], PICTURE)
    })
}

/// The program behind a canvas draws when it likes. The loop is asleep with
/// nothing to wait for but a key, and has to wake for this too.
fn a_canvas_can_draw_without_a_key() -> Result<(), String> {
    let mut t = Term::open("canvas", 24, 100)?;
    t.wait("the canvas", |t| t.shows("canvas line 0."))?;
    t.wait("what it drew by itself", |t| t.shows("drawn by itself"))
}

/// The 1-based columns at which a closing bracket of the reticle was drawn.
fn bracket_columns(raw: &[u8]) -> Vec<usize> {
    const DRAWN: &[u8] = b"H\x1b[38;5;211m]";
    let mut cols = Vec::new();
    for at in 0..raw.len().saturating_sub(DRAWN.len()) {
        if !raw[at..].starts_with(DRAWN) {
            continue;
        }
        // Back over the digits of `CSI row ; col H` to the column.
        let digits = raw[..at]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if let Ok(col) = String::from_utf8_lossy(&raw[at - digits..at]).parse() {
            cols.push(col);
        }
    }
    cols
}

// ─── The terminal ────────────────────────────────────────────────────────

/// In the corner, over nothing, with the keys beside it. As words are added it
/// stays where it is, and the window has nothing left of it when it goes.
fn the_command_is_in_the_corner() -> Result<(), String> {
    let mut t = Term::open("typist", 32, 120)?;
    t.wait("the command", |t| t.shows("$ make"))?;
    // In cells, which is what the line between them is measured in.
    let at = |t: &Term| {
        let line = (28..32).map(|r| t.line(r)).find(|l| l.contains("$ make"))?;
        line.chars().position(|c| c == '$')
    };
    let first = at(&t);
    if first != Some(62) {
        return Err(format!("  it starts in column {first:?}:\n{}", t.grid));
    }
    let beside = |t: &Term, row: usize, key: &str| {
        let line = t.line(row);
        line.contains(key) && line.chars().nth(59) == Some('\u{2502}')
    };
    // Two rows for keys that do not fit one, and none of them lost.
    if !beside(&t, 30, "enter adds a word") || !beside(&t, 31, "ctrl-c quit") {
        return Err(format!("  the keys are not beside it:\n{}", t.grid));
    }
    t.send("\r\r")?;
    t.wait("two words more", |t| t.shows("$ make word-1 word-2"))?;
    if at(&t) != first {
        return Err(format!("  it moved:\n{}", t.grid));
    }
    // Too long for that: the keys give way, and it is on one line still.
    t.send("\r\r\r\r\r\r")?;
    t.wait("the wider box", |t| {
        t.shows("$ make word-1 word-2 word-3 word-4 word-5 word-6 word-7 word-8")
    })?;
    // From the pane too: it is what the screen shows, not what the list does.
    t.send("l")?;
    t.wait("the pane's keys", |t| t.shows("h back to the list"))?;
    if !t.shows("$ make") {
        return Err(format!("  gone with the keys in the pane:\n{}", t.grid));
    }
    // Where there is no room beside it the keys go above.
    t.resize(24, 80)?;
    t.wait("the keys above it", |t| {
        t.line(23).contains("$ make") && t.line(22).contains("ctrl-c quit")
    })?;
    t.send("hn")?;
    t.wait("no command", |t| !t.shows("make"))?;
    t.quiet()?;
    match t.footer().contains("enter adds a word") {
        true => Ok(()),
        false => Err(format!("  the footer is not at the bottom:\n{}", t.grid)),
    }
}

/// The age `Aging` has in the corner, when the first line ends in it one cell
/// from the edge of a window `cols` wide.
fn aged(t: &Term, cols: usize) -> Option<u32> {
    let line = t.line(0);
    let line = line.trim_end().trim_end_matches('\u{256e}').trim_end();
    let (_, age) = line.rsplit_once('@')?;
    let there = tui_core::width::width(line) == cols - 1;
    age.trim().parse().ok().filter(|_| there)
}

/// An age that goes up is a few cells, not a frame: a clear for every second of
/// it would blink, and take the pictures with it.
fn the_corner_counts_without_a_redraw() -> Result<(), String> {
    for screen in ["aging", "aging-tabs"] {
        let mut t = Term::open(screen, 24, 100)?;
        t.wait("the age", |t| aged(t, 100).is_some_and(|n| n > 2))?;
        let (from, was) = (t.raw.len(), aged(&t, 100).unwrap());
        t.wait("it to count", |t| aged(t, 100).is_some_and(|n| n > was + 3))?;
        if contains(&t.raw[from..], CLEAR) {
            return Err(format!("  {screen}: the screen was cleared for it"));
        }
        // Of another width the line around it is another too.
        t.send("w")?;
        t.wait("the wider one", |t| {
            t.line(0).contains("since @") && aged(t, 100).is_some()
        })?;
        t.send("w")?;
        t.wait("the first again, and nothing left of the other", |t| {
            !t.line(0).contains("since") && aged(t, 100).is_some()
        })?;
    }
    Ok(())
}

/// Whatever else is on that line, and however little room it has.
fn the_corner_is_in_the_same_cells_everywhere() -> Result<(), String> {
    for (screen, beside) in [
        ("aging", "aging"),
        ("aging-tabs", "[ One ]"),
        ("aging-heads", "aging"),
        ("aging-cards", "\u{256d}"),
    ] {
        let mut t = Term::open(screen, 24, 120)?;
        for cols in [120u16, 74, 40] {
            t.resize(24, cols)?;
            t.wait(&format!("{screen} at {cols}"), |t| {
                t.line(0).contains(beside) && aged(t, cols.into()).is_some()
            })?;
        }
        // Past half of the line it would be all there is.
        t.resize(24, 12)?;
        t.wait(&format!("{screen} without it"), |t| {
            !t.line(0).contains('@')
        })?;
    }
    Ok(())
}

/// And the letter is the screen's own again where there is nothing to copy.
fn y_copies_the_command() -> Result<(), String> {
    const COPY: &[u8] = b"\x1b]52;c;bWFrZSB3b3JkLTE=\x07";
    let mut t = Term::open("typist", 32, 120)?;
    t.wait("the command", |t| t.shows("$ make"))?;
    t.send("\r")?;
    t.wait("a word", |t| t.shows("word-1"))?;
    t.send("y")?;
    t.wait("that it was copied", |t| t.shows("copied"))?;
    if !t.wrote(COPY) || t.shows("screen got y") {
        return Err(format!("  not copied, or sent on:\n{}", t.grid));
    }
    t.send("ny")?;
    t.wait("the screen's own y", |t| t.shows("screen got y"))
}

/// A screen waiting on `y` to run its command gets the key, and nothing says
/// that `y` would copy.
fn y_is_the_screens_while_it_asks() -> Result<(), String> {
    let mut t = Term::open("typist", 32, 120)?;
    t.wait("the command", |t| t.shows("$ make") && t.shows("y copy"))?;
    t.send("a")?;
    t.wait("the question", |t| t.shows("y runs it"))?;
    if t.shows("y copy") {
        return Err(format!("  y is offered as copy too:\n{}", t.grid));
    }
    t.send("y")?;
    t.wait("the screen's own y", |t| t.shows("screen got y"))?;
    match t.wrote(b"\x1b]52;") {
        true => Err(format!("  copied as well:\n{}", t.grid)),
        false => Ok(()),
    }
}

/// A screen that names its keys has them on a strip of its own from edge to
/// edge, the framework's keys with them, whichever region is speaking. Beside
/// the command's box the strip ends where the box begins.
fn a_footer_of_items_is_a_strip_across_the_window() -> Result<(), String> {
    let strip =
        |t: &Term, row: usize, cols: usize| t.grid.lifted[row][..cols].iter().all(|&lit| lit);
    let mut t = Term::open("keyed", 24, 100)?;
    t.wait("its keys, then the framework's", |t| {
        let footer = t.footer();
        footer.starts_with("enter open \u{b7} c command \u{b7} 3 unread \u{b7} / filter")
            && footer.ends_with("ctrl-c quit")
            && strip(t, 23, 100)
    })?;
    if strip(&t, 22, 100) {
        return Err(format!(
            "  the row over the footer is on it too:\n{}",
            t.grid
        ));
    }
    t.send("l")?;
    // Beside items the framework's keys are in as few words as the screen's.
    t.wait("the pane's keys on the strip", |t| {
        t.footer().starts_with("hjkl navigate") && strip(t, 23, 100)
    })?;
    t.send("h/ab")?;
    t.wait("what is typed on the strip", |t| {
        t.footer().contains("ab\u{2588}") && strip(t, 23, 100)
    })?;
    // Waited for, or the `c` after it is read as alt-c.
    t.send("\x1b")?;
    t.wait("the keys again", |t| t.footer().starts_with("enter open"))?;
    t.resize(24, 120)?;
    // Waited for, or the `c` is sometimes never acted on: a key that arrives
    // with a resize can be lost. Sent back to back, this check failed 4 runs
    // in 40 (2026-12-23); the loss itself is not looked into yet.
    t.wait("the strip as wide as the window now is", |t| {
        strip(t, 23, 120)
    })?;
    t.send("c")?;
    // Too many keys for one row of what the box leaves, and none of them lost.
    t.wait("the strip beside the box", |t| {
        let lined = |row| t.line(row).chars().nth(59) == Some('\u{2502}');
        t.shows("$ make")
            // Two cells in from the edge the strip is drawn to.
            && t.line(22).starts_with("  enter open")
            && t.line(23).contains("ctrl-c quit")
            && (22..24).all(|row| lined(row) && strip(t, row, 59))
    })
}

/// An app says what becomes of the framework's keys that do not fit: left out,
/// or on a line under the footer that the list gives up. The same for a footer
/// of items and for one of a single string.
fn an_app_can_have_its_footer_wrap() -> Result<(), String> {
    for (screen, says) in [("keyed", "3 unread"), ("plain", "answers=")] {
        let mut t = Term::open(screen, 24, 24)?;
        t.wait("cut, as it is unasked", |t| t.shows(says))?;
        if t.shows("ctrl-c") {
            return Err(format!("  {screen}: a key past the line\n{}", t.grid));
        }
        let mut wrapped = Term::open(&format!("{screen}-wraps"), 24, 24)?;
        wrapped.wait("every key, the last one at the bottom", |t| {
            t.shows(says) && t.shows("/ filter") && t.footer().ends_with("ctrl-c quit")
        })?;
        let rows = |t: &Term| {
            (0..24)
                .filter(|&r| t.line(r).contains("row-") || t.line(r).contains("plain-"))
                .count()
        };
        if rows(&wrapped) >= rows(&t) {
            return Err(format!("  {screen}: no row given up\n{}", wrapped.grid));
        }
    }
    Ok(())
}

/// A child on a pty, and what its screen would be showing.
struct Term {
    master: File,
    child: Child,
    grid: Grid,
    /// Everything the child wrote, for the checks that are about bytes.
    raw: Vec<u8>,
    /// Whether to answer the probe, as a terminal does.
    answers: bool,
    /// Whether it says its two colors when asked.
    colored: bool,
    /// The column the cursor is on after the probe's emoji, for a terminal
    /// that says.
    shield: Option<u16>,
}

impl Term {
    fn open(screen: &str, rows: u16, cols: u16) -> Result<Self, String> {
        Self::spawn(screen, rows, cols, true).map_err(|e| format!("  could not start: {e}"))
    }

    /// A terminal that says nothing until the check speaks for it.
    fn open_unanswered(screen: &str, rows: u16, cols: u16) -> Result<Self, String> {
        Self::spawn(screen, rows, cols, false).map_err(|e| format!("  could not start: {e}"))
    }

    /// A terminal that says what its two colors are.
    fn open_colored(screen: &str, rows: u16, cols: u16) -> Result<Self, String> {
        let mut term = Self::open(screen, rows, cols)?;
        term.colored = true;
        Ok(term)
    }

    fn spawn(screen: &str, rows: u16, cols: u16, answers: bool) -> io::Result<Self> {
        let (mut master, mut slave) = (0, 0);
        let mut size = winsize(rows, cols);
        // SAFETY: two valid out-pointers and a valid size; the name and the
        // termios are optional and omitted.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        if opened != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `master` was just opened and is owned by nothing else. The
        // flag keeps it out of the child, which must hold only the slave.
        let master = unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            File::from_raw_fd(master)
        };
        let mut command = Command::new(std::env::current_exe()?);
        command
            .env(SCREEN, screen)
            .env("TERM", "xterm-256color")
            // Inline images are a wezterm escape; nothing here is wezterm.
            .env_remove("TERM_PROGRAM");
        // SAFETY: `login_tty` only makes the slave the child's controlling
        // terminal and its stdio -- setsid, an ioctl, dup2 and close -- which
        // is all that may safely run between fork and exec.
        unsafe {
            command.pre_exec(move || match libc::login_tty(slave) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            });
        }
        let child = command.spawn();
        // SAFETY: the parent's copy, which the child no longer needs open.
        unsafe { libc::close(slave) };
        Ok(Self {
            master,
            child: child?,
            grid: Grid::new(rows, cols),
            raw: Vec::new(),
            answers,
            colored: false,
            shield: None,
        })
    }

    fn send(&mut self, keys: &str) -> Result<(), String> {
        self.master
            .write_all(keys.as_bytes())
            .map_err(|e| format!("  could not type {keys:?}: {e}"))
    }

    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), String> {
        let size = winsize(rows, cols);
        // SAFETY: a valid fd and a valid size. The kernel sends the child its
        // SIGWINCH.
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) } != 0 {
            return Err(format!("  resize: {}", io::Error::last_os_error()));
        }
        self.grid.resize(rows, cols);
        Ok(())
    }

    /// Read for up to `wait`. Returns how many bytes arrived.
    fn pump(&mut self, wait: Duration) -> Result<usize, String> {
        let mut fds = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialised pollfd, count 1.
        if unsafe { libc::poll(&mut fds, 1, wait.as_millis() as i32) } <= 0 {
            return Ok(0);
        }
        let mut chunk = [0u8; 65536];
        // A pty reports the child's exit as an error rather than as an end.
        let n = self.master.read(&mut chunk).unwrap_or(0);
        let chunk = &chunk[..n];
        if let (Some(col), true) = (self.shield, contains(chunk, b"\x1b[6n")) {
            self.send(&format!("\x1b[1;{col}R"))?;
        }
        if self.colored && contains(chunk, b"\x1b[c") {
            self.send("\x1b]11;rgb:1919/1717/2424\x07\x1b]10;rgb:e0e0/dede/f4f4\x07")?;
        }
        if self.answers && contains(chunk, b"\x1b[c") {
            self.send("\x1b[?65;1c")?;
        }
        self.raw.extend_from_slice(chunk);
        self.grid.feed(chunk);
        Ok(n)
    }

    /// Read until `ready`, or fail saying what never happened and what the
    /// screen showed instead.
    fn wait(&mut self, what: &str, ready: impl Fn(&Self) -> bool) -> Result<(), String> {
        let start = Instant::now();
        while !ready(self) {
            if start.elapsed() > DEADLINE {
                return Err(format!(
                    "  waited for {what}; the screen shows:\n{}",
                    self.grid
                ));
            }
            if self.pump(Duration::from_millis(50))? == 0 && !self.alive() {
                return Err(format!("  the TUI exited while waiting for {what}"));
            }
        }
        Ok(())
    }

    /// Read until nothing has arrived for a while: every animation is over.
    fn quiet(&mut self) -> Result<(), String> {
        let start = Instant::now();
        while self.pump(Duration::from_millis(250))? > 0 {
            if start.elapsed() > DEADLINE {
                return Err("  the screen never stopped drawing".into());
            }
        }
        Ok(())
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn shows(&self, text: &str) -> bool {
        self.grid.to_string().contains(text)
    }

    fn wrote(&self, bytes: &[u8]) -> bool {
        contains(&self.raw, bytes)
    }

    fn line(&self, row: usize) -> String {
        self.grid.line(row)
    }

    fn footer(&self) -> String {
        self.line(self.grid.cells.len() - 1).trim().to_string()
    }

    /// The names on the rows with a band behind every cell, up to the divider.
    fn banded(&self) -> Vec<String> {
        let rows = self.grid.cells.iter().zip(&self.grid.lifted);
        rows.filter_map(|(cells, lifted)| {
            let edge = cells.iter().position(|&c| c == '\u{2502}')?;
            lifted[..edge].iter().all(|&l| l).then(|| {
                let text: String = cells[..edge].iter().collect();
                text.replace(['[', ']'], "").trim().to_string()
            })
        })
        .collect()
    }

    /// What is on the rows with a block's bar at their left edge, up to the
    /// divider.
    fn barred(&self) -> Vec<String> {
        let rows = self.grid.cells.iter();
        rows.filter(|cells| cells.get(1) == Some(&'\u{2503}'))
            .map(|cells| {
                let edge = cells.iter().position(|&c| c == '\u{2502}');
                let text: String = cells[2..edge.unwrap_or(cells.len())].iter().collect();
                text.trim().to_string()
            })
            .collect()
    }

    /// What the reticle's brackets are around.
    fn bracketed(&self) -> Option<String> {
        self.grid.to_string().lines().find_map(|l| {
            let (_, rest) = l.split_once("[ ")?;
            let (name, _) = rest.split_once(" ]")?;
            Some(
                name.trim_start_matches(['\u{25b8}', '\u{25be}', ' '])
                    .to_string(),
            )
        })
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn winsize(rows: u16, cols: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// As much of a terminal as this crate draws on: absolute cursor moves, a
/// full clear, text, and whether it has a background colour. The other colours,
/// and the modes, are read and dropped.
///
/// Small because the crate is disciplined about what it emits -- every row is
/// positioned with its own `CSI row ; col H` and nothing scrolls -- and
/// measured with the crate's own `width`, so a wide glyph takes the two cells
/// here that the layout gave it.
struct Grid {
    cells: Vec<Vec<char>>,
    /// Which cells were drawn with a background colour.
    lifted: Vec<Vec<bool>>,
    background: bool,
    /// Which of the 256 colours each cell was written in, if it was one.
    ink: Vec<Vec<Option<u8>>>,
    colour: Option<u8>,
    row: usize,
    col: usize,
    state: State,
    /// The tail of a chunk that ended part-way through a character.
    partial: Vec<u8>,
}

enum State {
    Text,
    Escape,
    Csi(String),
    Osc,
    Apc,
}

/// The second cell of a wide character.
const CONTINUED: char = '\0';

impl Grid {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            cells: vec![vec![' '; cols as usize]; rows as usize],
            lifted: vec![vec![false; cols as usize]; rows as usize],
            background: false,
            ink: vec![vec![None; cols as usize]; rows as usize],
            colour: None,
            row: 0,
            col: 0,
            state: State::Text,
            partial: Vec::new(),
        }
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.cells.resize(rows as usize, Vec::new());
        for line in &mut self.cells {
            line.resize(cols as usize, ' ');
        }
        self.lifted.resize(rows as usize, Vec::new());
        for line in &mut self.lifted {
            line.resize(cols as usize, false);
        }
        self.ink.resize(rows as usize, Vec::new());
        for line in &mut self.ink {
            line.resize(cols as usize, None);
        }
    }

    fn clear(&mut self) {
        for line in &mut self.cells {
            line.fill(' ');
        }
        for line in &mut self.lifted {
            line.fill(false);
        }
        for line in &mut self.ink {
            line.fill(None);
        }
    }

    fn line(&self, row: usize) -> String {
        let Some(line) = self.cells.get(row) else {
            return String::new();
        };
        let text: String = line.iter().filter(|&&c| c != CONTINUED).collect();
        text.trim_end().to_string()
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.partial.extend_from_slice(bytes);
        let pending = std::mem::take(&mut self.partial);
        let whole = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(e) => e.valid_up_to(),
        };
        for c in String::from_utf8_lossy(&pending[..whole]).chars() {
            self.take(c);
        }
        // What is left is either the start of a character still arriving or
        // bytes that are no character at all; only the first is worth keeping.
        let rest = &pending[whole..];
        if rest.len() < 4 {
            self.partial = rest.to_vec();
        }
    }

    fn take(&mut self, c: char) {
        match std::mem::replace(&mut self.state, State::Text) {
            State::Text => match c {
                '\x1b' => self.state = State::Escape,
                '\r' => self.col = 0,
                '\n' => self.row = (self.row + 1).min(self.cells.len().saturating_sub(1)),
                c if c.is_control() => {}
                c => self.put(c),
            },
            State::Escape => match c {
                '[' => self.state = State::Csi(String::new()),
                ']' => self.state = State::Osc,
                '_' => self.state = State::Apc,
                _ => {}
            },
            State::Csi(mut params) => match c {
                'H' => {
                    let mut at = params.split(';').map(|n| n.parse::<usize>().unwrap_or(1));
                    self.row = at.next().unwrap_or(1).saturating_sub(1);
                    self.col = at.next().unwrap_or(1).saturating_sub(1);
                }
                'J' if params == "2" => self.clear(),
                'm' if params.starts_with("48;") => self.background = true,
                'm' => {
                    if params.is_empty() || params.starts_with('0') {
                        self.background = false;
                        self.colour = None;
                    }
                    // `38;5;n`, alone or after a reset or a weight.
                    if let Some((_, n)) = params.split_once("38;5;") {
                        self.colour = n.split(';').next().and_then(|n| n.parse().ok());
                    }
                }
                '\x40'..='\x7e' => {}
                c => {
                    params.push(c);
                    self.state = State::Csi(params);
                }
            },
            // To the bell that ends it. Nothing this crate sends ends an OSC
            // any other way.
            State::Osc if c == '\x07' => {}
            State::Osc => self.state = State::Osc,
            // A picture. The `\` after the ESC that ends it says nothing.
            State::Apc if c == '\x1b' => self.state = State::Escape,
            State::Apc => self.state = State::Apc,
        }
    }

    fn put(&mut self, c: char) {
        let wide = tui_core::width::char_width(c);
        if let Some(line) = self.cells.get_mut(self.row) {
            if wide > 0 && self.col + wide <= line.len() {
                line[self.col] = c;
                for cell in &mut line[self.col + 1..self.col + wide] {
                    *cell = CONTINUED;
                }
                self.lifted[self.row][self.col..self.col + wide].fill(self.background);
                self.ink[self.row][self.col..self.col + wide].fill(self.colour);
            }
        }
        self.col += wide;
    }
}

impl std::fmt::Display for Grid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for row in 0..self.cells.len() {
            writeln!(f, "   |{}", self.line(row))?;
        }
        Ok(())
    }
}

// ─── The screens ─────────────────────────────────────────────────────────

/// The child: put up the named screen and run it. `-wraps` after the name is
/// an app that wants the framework's keys on lines of their own.
fn show(which: &str) {
    let (which, wraps) = match which.strip_suffix("-wraps") {
        Some(which) => (which, true),
        None => (which, false),
    };
    let screen: Box<dyn Screen> = match which {
        "side" => Box::new(Side { mode: 0 }),
        "places" => Box::new(Places::default()),
        "tabs" => Box::new(Host::new(
            Some("host".into()),
            vec![
                (
                    "One".into(),
                    Box::new(Plain::named("one")) as Box<dyn Screen>,
                ),
                ("Two".into(), Box::new(Plain::named("two"))),
            ],
        )),
        "strip-first" => Box::new(
            Host::new(
                None,
                vec![
                    (
                        "One".into(),
                        Box::new(Plain::named("one")) as Box<dyn Screen>,
                    ),
                    ("Two".into(), Box::new(Side { mode: 0 })),
                ],
            )
            .opening_on_strip(),
        ),
        "tree" => Box::new(Tree {
            open: true,
            told: 0,
        }),
        "folders" => Box::new(Folders::default()),
        "folder-tabs" => Box::new(Host::new(
            None,
            vec![
                (
                    "One".into(),
                    Box::new(Folders::default()) as Box<dyn Screen>,
                ),
                ("Two".into(), Box::new(Plain::named("two"))),
            ],
        )),
        "hostile" => Box::new(Hostile { took: None }),
        "jumper" => Box::new(Jumper::default()),
        "diff" => Box::new(Diff::default()),
        "race" => Box::new(Race::new()),
        "shelf" => Box::new(Table { grouped: true }),
        "table" => Box::new(Table { grouped: false }),
        "teams" => Box::new(Teams::default()),
        "canvas" => Box::new(Drawn::new()),
        "emoji" => Box::new(Emoji),
        "keyed" => Box::new(Keyed { command: false }),
        "aging" => Box::new(Aging::new(Chrome::Flat, false)),
        "aging-heads" => Box::new(Aging::new(Chrome::Flat, true)),
        "aging-cards" => Box::new(Aging::new(Chrome::Framed, false)),
        "aging-tabs" => {
            let aging = || Box::new(Aging::new(Chrome::Flat, false)) as Box<dyn Screen>;
            Box::new(Host::new(
                None,
                vec![("One".into(), aging()), ("Two".into(), aging())],
            ))
        }
        "typist" => Box::new(Typist {
            words: 1,
            got_y: false,
            asks: false,
        }),
        "three" => Box::new(ThreePane::new()),
        "boxes" => Box::new(Boxes::default()),
        "headed" => Box::new(Headed::default()),
        "headed-history" => Box::new(Headed {
            history: Some(0),
            on: 1001,
            ..Headed::default()
        }),
        "headed-menu" => Box::new(Headed {
            menu: true,
            ..Headed::default()
        }),
        "headed-long" => Box::new(Headed {
            long: true,
            ..Headed::default()
        }),
        "framed" => Box::new(Headed::framed()),
        "framed-bare" => Box::new(Headed {
            bare: true,
            ..Headed::framed()
        }),
        "framed-plain" => Box::new(Headed {
            strip: Some(false),
            ..Headed::framed()
        }),
        "framed-strip" => {
            let strip = Headed {
                strip: Some(true),
                ..Headed::framed()
            };
            Box::new(Host::new(
                None,
                vec![
                    ("One".into(), Box::new(strip) as Box<dyn Screen>),
                    ("Two".into(), Box::new(Plain::named("two"))),
                ],
            ))
        }
        "framed-tabs" => Box::new(Host::new(
            None,
            vec![
                ("One".into(), Box::new(Headed::framed()) as Box<dyn Screen>),
                ("Two".into(), Box::new(Plain::named("two"))),
            ],
        )),
        "docked" => Box::new(Docked::default()),
        "docked-pane" => Box::new(Docked {
            paned: true,
            ..Docked::default()
        }),
        "docked-quiet" => Box::new(Docked {
            paned: true,
            quiet: true,
            ..Docked::default()
        }),
        "docked-framed" => Box::new(Docked {
            paned: true,
            framed: true,
            ..Docked::default()
        }),
        "headed-ruled" => Box::new(Headed {
            chrome: Chrome::Ruled,
            ..Headed::default()
        }),
        "headed-tabs" => Box::new(Host::new(
            None,
            vec![
                ("One".into(), Box::new(Headed::default()) as Box<dyn Screen>),
                ("Two".into(), Box::new(Plain::named("two"))),
            ],
        )),
        "portrait" => Box::new(Portrait),
        "album" => Box::new(Album),
        "talk" => Box::new(Talk {
            rows: false,
            told: 0,
        }),
        "talk-rows" => Box::new(Talk {
            rows: true,
            told: 0,
        }),
        "deaf" => {
            // SAFETY: `SIG_IGN` is a valid disposition, and no other thread is running.
            unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
            Box::new(Plain::named("deaf"))
        }
        "long" => Box::new(Plain::named(
            "a-label-that-is-much-longer-than-the-left-column-can-possibly-hold",
        )),
        "far-stops" => Box::new(FarStops::default()),
        "late-stops" => Box::new(Plain {
            late_stops: true,
            ..Plain::named("plain")
        }),
        "stop-menu" => Box::new(StopMenu),
        "wide-cursor" => Box::new(Plain {
            wide: true,
            ..Plain::named("plain")
        }),
        _ => Box::new(Plain::named("plain")),
    };
    let settings = tui_core::app::Settings {
        footer_keys: match wraps {
            true => tui_core::app::FooterKeys::Wrap,
            false => tui_core::app::FooterKeys::Cut,
        },
    };
    if let Err(e) = tui_core::app::run_with(vec![screen], settings) {
        eprintln!("pty child: {e}");
        std::process::exit(1);
    }
}

const PICTURE: &[u8] = b"\x1b]1337;File=inline=1:AAAA\x07";

/// A conversation, each message a block: two short ones, the second with a
/// picture no cursor stops on, then one of twenty rows and a row that is
/// nobody's. The footer names the row `focus` was last told.
struct Talk {
    /// Whether `j` and `k` go row by row.
    rows: bool,
    told: usize,
}

impl Screen for Talk {
    fn title(&self) -> String {
        "talk".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut photo = Row::leaf("photo").block(2);
        photo.selectable = false;
        let mut rows = vec![
            Row::rule("Today", 240),
            Row::leaf("mika").block(1),
            Row::leaf("the tide is in").block(1),
            Row::spacer(),
            Row::leaf("ravi").block(2),
            photo,
            Row::leaf("low water at six").block(2),
            Row::spacer(),
        ];
        rows.extend((0..20).map(|i| Row::leaf(format!("long-{i:02}")).block(3)));
        rows.push(Row::spacer());
        rows.push(Row::leaf("after"));
        rows
    }
    fn block_step(&self) -> bool {
        !self.rows
    }
    fn focus(&mut self, sel: usize) {
        self.told = sel;
    }
    fn footer(&self) -> String {
        format!("on row {}.", self.told)
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key('m') => Flow::Menu {
                items: vec!["Copy".into(), "Delete".into()],
                at: 0,
            },
            _ => Flow::Continue,
        }
    }
}

/// A pane something else draws into, for every row but the last.
struct Drawn {
    sel: usize,
    page: Page,
}

/// A hundred lines and a picture, and one more line when a byte arrives.
struct Page {
    top: usize,
    news: File,
    late: bool,
    /// Moved sideways with `zl`.
    aside: bool,
    fresh: bool,
}

impl Drawn {
    fn new() -> Self {
        let mut ends = [0; 2];
        // SAFETY: room for the two descriptors `pipe` writes, each then owned
        // by exactly one `File`.
        let (news, mut writer) = unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1]))
        };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            let _ = writer.write_all(b"!");
            // Kept open: a closed pipe is always readable.
            std::mem::forget(writer);
        });
        Self {
            sel: 0,
            page: Page {
                top: 0,
                news,
                late: false,
                aside: false,
                fresh: false,
            },
        }
    }
}

impl Canvas for Page {
    fn paint(&mut self, whole: bool) -> Vec<Paint> {
        let mut fds = libc::pollfd {
            fd: self.news.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialised pollfd, count 1, no wait.
        if unsafe { libc::poll(&mut fds, 1, 0) } > 0 {
            let _ = self.news.read(&mut [0]);
            (self.late, self.fresh) = (true, true);
        }
        if !whole && !std::mem::take(&mut self.fresh) {
            return Vec::new();
        }
        let mut out: Vec<Paint> = (0..10)
            .map(|row| Paint::Text {
                row,
                col: 0,
                text: format!("canvas line {}.", self.top + row as usize),
            })
            .collect();
        out.push(Paint::Picture {
            row: 2,
            col: 20,
            bytes: PICTURE.to_vec(),
        });
        out.push(Paint::Text {
            row: 11,
            col: 0,
            text: if self.aside { "aside" } else { "     " }.into(),
        });
        if self.late {
            out.push(Paint::Text {
                row: 12,
                col: 0,
                text: "drawn by itself".into(),
            });
        }
        out
    }
    fn scroll(&mut self, action: Action) {
        if action == Action::Down {
            self.top += 1;
            self.fresh = true;
        }
    }
    fn place(&self) -> Option<(usize, usize)> {
        Some((self.top + 1, 100))
    }
    fn fd(&self) -> Option<RawFd> {
        Some(self.news.as_raw_fd())
    }
}

impl Screen for Drawn {
    fn title(&self) -> String {
        "drawn".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..4).map(|i| Row::leaf(format!("drawn-{i}"))).collect()
    }
    fn footer(&self) -> String {
        "drawn keys".into()
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        self.sel = sel;
        Pane {
            image: None,
            lines: vec![if sel == 3 {
                "only lines"
            } else {
                "the heading"
            }
            .into()],
        }
    }
    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        (self.sel != 3).then_some(&mut self.page as &mut dyn Canvas)
    }
    fn on_pane(&mut self, action: Action, _: usize) -> Flow {
        let aside = match action {
            Action::ScrollRight => true,
            Action::Close | Action::ScrollLeft if self.page.aside => false,
            _ => return Flow::Continue,
        };
        (self.page.aside, self.page.fresh) = (aside, true);
        Flow::Dirty
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Activate => Flow::Push(Box::new(Plain::named("on-top"))),
            Action::Key('e') => Flow::Edit {
                title: "over it".into(),
                initial: String::new(),
                multiline: false,
                masked: false,
                max_len: None,
            },
            _ => Flow::Continue,
        }
    }
}

/// Two row regions. Picking in the sidebar changes what the list holds.
struct Side {
    mode: usize,
}

impl Side {
    fn tag(&self) -> &'static str {
        ["alpha", "bravo"][self.mode]
    }
}

/// A sidebar of what there is to open, in groups, the second of them closed.
#[derive(Default)]
struct Places {
    away: bool,
    searched: bool,
    opened: String,
}

impl Places {
    /// What each row of the sidebar is, and whether it is a group.
    fn listed(&self) -> Vec<(&'static str, bool)> {
        let mut out = vec![("Near", true), ("harbor", false), ("hill", false)];
        out.push(("Away", true));
        if self.away || self.searched {
            out.extend([("harvest", false), ("moon", false)]);
        }
        out
    }
}

impl Screen for Places {
    fn title(&self) -> String {
        "places".into()
    }
    fn split(&self) -> Split {
        Split::Sidebar
    }
    fn rows(&mut self) -> Vec<Row> {
        ["note-har", "note-two"].map(Row::leaf).into()
    }
    fn sidebar(&mut self) -> Vec<Row> {
        let row = |(name, group): &(&'static str, bool)| {
            let id = name.bytes().fold(7, |id, b| id * 31 + u64::from(b));
            let mut row = Row::leaf(*name).moves_as(id);
            row.group = *group;
            row.depth = u16::from(!group);
            row.expanded = *name == "Near" || self.away || self.searched;
            row
        };
        self.listed().iter().map(row).collect()
    }
    fn sidebar_filter(&self) -> bool {
        true
    }
    fn sidebar_searched(&mut self, on: bool, keep: Option<usize>) {
        // Of the rows as they are, before the groups are put back.
        self.away |= keep.is_some_and(|row| row > 3);
        self.searched = on;
    }
    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        if action != Action::Activate {
            return Flow::Continue;
        }
        self.opened += self.listed()[sel].0;
        Flow::Dirty
    }
    fn footer(&self) -> String {
        "places footer".into()
    }
    fn status(&self, _: u16) -> String {
        format!("opened={}.", self.opened)
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

impl Screen for Side {
    fn title(&self) -> String {
        "side".into()
    }
    fn split(&self) -> Split {
        Split::Sidebar
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..4)
            .map(|i| Row::leaf(format!("{}-{i}", self.tag())))
            .collect()
    }
    fn sidebar(&mut self) -> Vec<Row> {
        vec![Row::leaf("pick-alpha"), Row::leaf("pick-bravo")]
    }
    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::Activate => {
                self.mode = sel;
                Flow::Dirty
            }
            // As a dropdown closing from one of its options would.
            Action::Close if sel > 0 => Flow::Retarget,
            _ => Flow::Continue,
        }
    }
    fn initial_side_sel(&self) -> Option<usize> {
        Some(0)
    }
    fn footer(&self) -> String {
        "side footer".into()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            // Says which row the SCREEN thinks was opened.
            Action::Activate => Flow::Push(Box::new(Plain::named(format!(
                "opened {}-{sel}",
                self.tag()
            )))),
            _ => Flow::Continue,
        }
    }
}

/// Every string a screen can hand over, each with something in it that a
/// terminal would act on.
struct Hostile {
    took: Option<String>,
}

impl Screen for Hostile {
    fn title(&self) -> String {
        "title\x1b]52;c;aGk=\x07".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![Row::leaf("label\x1b[5n")
            .detail("detail\x1b]52;c;aGk=\x1b\\")
            .badged("badge\x1b[5n", 244)]
    }
    fn footer(&self) -> String {
        match &self.took {
            Some(t) => format!(
                "took {} chars, {} lines",
                t.chars().count(),
                t.lines().count()
            ),
            None => "footer\x1b[5n".into(),
        }
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: vec!["\x1b[38;5;203mred\x1b[0m\rpane line\x1b]52;c;aGk=\x07".into()],
        }
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key('e') => Flow::Edit {
                title: "box title\x1b[5n".into(),
                initial: "body\x1b]52;c;aGk=\x07".into(),
                multiline: true,
                masked: false,
                max_len: None,
            },
            _ => Flow::Continue,
        }
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        self.took = text;
        Flow::Dirty
    }
}

/// A command that gets a word longer with each `enter`, and none after `0`.
struct Typist {
    words: usize,
    got_y: bool,
    /// After `a`: waiting on `y` to run what it shows.
    asks: bool,
}

impl Screen for Typist {
    fn title(&self) -> String {
        "typist".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..40).map(|i| Row::leaf(format!("row-{i}"))).collect()
    }
    fn footer(&self) -> String {
        match (self.got_y, self.asks) {
            (true, _) => "screen got y".into(),
            (false, true) => "y runs it".into(),
            (false, false) => "enter adds a word".into(),
        }
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn command(&self) -> Option<CommandLine> {
        let word = |i| match i {
            0 => "make".to_string(),
            i => format!("word-{i}"),
        };
        (self.words > 0).then(|| CommandLine::new((0..self.words).map(word)).asks(self.asks))
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Activate => self.words += 1,
            Action::Key('n') => self.words = 0,
            Action::Key('a') => self.asks = true,
            Action::Key('y') => self.got_y = true,
            _ => return Flow::Continue,
        }
        Flow::Dirty
    }
}

/// A screen that says how old it is in the corner, in tenths of a second so that
/// a check of it is short. `w` makes it wider and back.
struct Aging {
    since: Instant,
    chrome: Chrome,
    heads: bool,
    wide: bool,
}

impl Aging {
    fn new(chrome: Chrome, heads: bool) -> Self {
        Self {
            since: Instant::now(),
            chrome,
            heads,
            wide: false,
        }
    }
}

impl Screen for Aging {
    fn title(&self) -> String {
        "aging, with a title that goes on for longer than the window is wide".into()
    }
    fn status(&self, _: u16) -> String {
        let age = self.since.elapsed().as_millis() / 100;
        let more = if self.wide { "since " } else { "" };
        format!("{more}@{age:>4}")
    }
    fn chrome(&self) -> Chrome {
        self.chrome
    }
    fn header(&self, column: Column) -> Option<Header> {
        let right = vec![HeaderItem::text("the end of the pane's own line")];
        (self.heads && column == Column::Pane).then(|| Header {
            right,
            ..Header::default()
        })
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..40).map(|i| Row::leaf(format!("row-{i}"))).collect()
    }
    fn footer(&self) -> String {
        "w wider".into()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn tick(&mut self) -> Tick {
        Tick::Wake(Duration::from_millis(100))
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key('w') => self.wide = !self.wide,
            _ => return Flow::Continue,
        }
        Flow::Dirty
    }
}

/// A screen that names its keys one by one, and after `c` a command too.
struct Keyed {
    command: bool,
}

impl Screen for Keyed {
    fn title(&self) -> String {
        "keyed".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..40).map(|i| Row::leaf(format!("row-{i}"))).collect()
    }
    fn footer(&self) -> String {
        "the footer of one string".into()
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        Some(vec![
            FooterItem::new("enter", "open"),
            FooterItem::new("c", "command"),
            FooterItem::note("3 unread"),
        ])
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: vec![format!("pane {sel}")],
        }
    }
    fn command(&self) -> Option<CommandLine> {
        self.command.then(|| CommandLine::new(["make"]))
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key('c') => self.command = true,
            _ => return Flow::Continue,
        }
        Flow::Dirty
    }
}

/// Two tabs, and a key after which `tick` is what switches them.
#[derive(Default)]
struct Jumper {
    asked: bool,
    there: bool,
    opened: Option<usize>,
}

impl Screen for Jumper {
    fn title(&self) -> String {
        "jumper".into()
    }
    fn tabs(&self) -> Option<Tabs> {
        Some(Tabs {
            names: vec!["From".into(), "To".into()],
            active: usize::from(self.there),
            label: None,
            pinned: 0,
        })
    }
    fn rows(&mut self) -> Vec<Row> {
        let name = if self.there { "to" } else { "from" };
        (0..4).map(|i| Row::leaf(format!("{name}-{i}"))).collect()
    }
    fn footer(&self) -> String {
        self.opened
            .map_or("jumper keys".into(), |i| format!("opened to-{i}"))
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn initial_sel(&self) -> usize {
        if self.there {
            2
        } else {
            0
        }
    }
    fn tick(&mut self) -> Tick {
        if std::mem::take(&mut self.asked) {
            self.there = true;
            return Tick::Retarget;
        }
        Tick::Idle
    }
    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        match action {
            Action::Key('x') => self.asked = true,
            Action::Activate => self.opened = Some(sel),
            _ => return Flow::Continue,
        }
        Flow::Dirty
    }
}

/// A hundred lines in four files. `n` and `N` go to the next one and the one
/// before; `t` is `n`, answered by `tick`.
#[derive(Default)]
struct Diff {
    on: usize,
    asked: bool,
}

impl Diff {
    const FILES: [usize; 4] = [0, 30, 60, 97];

    fn next(&mut self) {
        let next = Self::FILES.iter().find(|&&f| f > self.on);
        self.on = *next.unwrap_or(&self.on);
    }
}

impl Screen for Diff {
    fn title(&self) -> String {
        "diff".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..100)
            .map(|i| match Self::FILES.contains(&i) {
                true => Row::leaf(format!("file-{i:02}")),
                false => Row::leaf(format!("line-{i:02}")),
            })
            .collect()
    }
    fn footer(&self) -> String {
        "diff keys".into()
    }
    fn split(&self) -> Split {
        Split::Full
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn focus(&mut self, sel: usize) {
        self.on = sel;
    }
    fn initial_sel(&self) -> usize {
        self.on
    }
    fn tick(&mut self) -> Tick {
        if std::mem::take(&mut self.asked) {
            self.next();
            return Tick::Retarget;
        }
        Tick::Idle
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key('n') => self.next(),
            Action::Key('N') => {
                let before = Self::FILES.iter().rfind(|&&f| f < self.on);
                self.on = *before.unwrap_or(&self.on);
            }
            Action::Key('t') => {
                self.asked = true;
                return Flow::Dirty;
            }
            _ => return Flow::Continue,
        }
        Flow::Retarget
    }
}

/// Forty rows that change places by themselves once a key has asked for it.
struct Race {
    cars: Vec<u64>,
    on: u64,
    next: Option<char>,
}

impl Race {
    fn new() -> Self {
        Self {
            cars: (0..40).collect(),
            on: 0,
            next: None,
        }
    }
}

impl Screen for Race {
    fn title(&self) -> String {
        "race".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let row = |&c: &u64| Row::leaf(format!("car-{c:02}")).moves_as(c);
        self.cars.iter().map(row).collect()
    }
    fn footer(&self) -> String {
        format!("on car-{:02}", self.on)
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        let mut lines = vec![String::new(); 60];
        lines[3] = format!("about car-{:02}", self.cars[sel]);
        Pane { image: None, lines }
    }
    fn focus(&mut self, sel: usize) {
        self.on = self.cars[sel];
    }
    fn initial_sel(&self) -> usize {
        let at = self.cars.iter().position(|&c| c == self.on);
        at.unwrap_or(0)
    }
    fn tick(&mut self) -> Tick {
        match self.next.take() {
            Some('m') => {
                let car = self.cars.remove(30);
                self.cars.insert(0, car);
                Tick::Changed
            }
            Some(_) => {
                let at = self.initial_sel();
                let car = self.cars.remove(at);
                self.cars.insert(at + 10, car);
                Tick::Retarget
            }
            None => Tick::Idle,
        }
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            Action::Key(c @ ('m' | 'f')) => self.next = Some(c),
            _ => return Flow::Continue,
        }
        Flow::Dirty
    }
}

/// Two groups of three that change places when asked to.
#[derive(Default)]
struct Teams {
    swapped: bool,
    asked: bool,
    searched: bool,
    open: [bool; 2],
    shown: Vec<(usize, u64)>,
    on: (usize, u64),
}

impl Screen for Teams {
    fn title(&self) -> String {
        if self.swapped { "swapped" } else { "teams" }.into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.shown.clear();
        for team in if self.swapped { [1, 0] } else { [0, 1] } {
            let name = ["red", "blue"][team];
            let open = self.searched || self.open[team];
            let mut head = Row::leaf(name).moves_as(team as u64 * 10);
            (head.group, head.expanded) = (true, open);
            rows.push(head);
            self.shown.push((team, 0));
            for car in (1..4).filter(|_| open) {
                let mut row = Row::leaf(format!("{name}-{car}")).moves_as(team as u64 * 10 + car);
                row.depth = 1;
                rows.push(row);
                self.shown.push((team, car));
            }
        }
        rows
    }
    fn footer(&self) -> String {
        "teams".into()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn focus(&mut self, sel: usize) {
        self.on = self.shown[sel];
    }
    fn initial_sel(&self) -> usize {
        self.shown.iter().position(|&s| s == self.on).unwrap_or(0)
    }
    fn searched(&mut self, on: bool, keep: Option<usize>) -> bool {
        self.searched = on;
        if let Some(row) = keep {
            self.open[self.shown[row].0] = true;
        }
        true
    }
    fn tick(&mut self) -> Tick {
        if std::mem::take(&mut self.asked) {
            self.swapped = true;
            return Tick::Retarget;
        }
        Tick::Idle
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        if action == Action::Key('m') {
            self.asked = true;
            return Flow::Dirty;
        }
        Flow::Continue
    }
}

/// A row that says how wide a color emoji is taken to be.
struct Emoji;

impl Screen for Emoji {
    fn title(&self) -> String {
        "emoji".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let cells = tui_core::width::width("\u{1f6e1}\u{fe0f}");
        vec![Row::leaf(format!("cells-{cells}"))]
    }
    fn footer(&self) -> String {
        String::new()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: Vec::new(),
        }
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// Forty rows under a heading that is a line of text, or a group.
struct Table {
    grouped: bool,
}

impl Screen for Table {
    fn title(&self) -> String {
        "table".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut head = Row::leaf(if self.grouped { "shelf" } else { "NAME" });
        head.group = self.grouped;
        head.expanded = self.grouped;
        head.selectable = self.grouped;
        let name = if self.grouped { "book" } else { "row" };
        let mut rows = vec![head];
        rows.extend((0..40).map(|i| {
            let mut row = Row::leaf(format!("{name}-{i:02}"));
            row.depth = u16::from(self.grouped);
            row
        }));
        if !self.grouped {
            let mut foot = Row::leaf("40 in all");
            foot.selectable = false;
            rows.push(foot);
        }
        rows
    }
    fn split(&self) -> Split {
        Split::Full
    }
    fn footer(&self) -> String {
        "table keys".into()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// One group over a blank row and a leaf. `h` on a child closes the group.
struct Tree {
    open: bool,
    /// The row `focus` last named.
    told: usize,
}

impl Screen for Tree {
    fn title(&self) -> String {
        "tree".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut head = Row::leaf("group");
        head.group = true;
        head.expanded = self.open;
        let mut rows = vec![head];
        if self.open {
            rows.extend((0..2).map(|i| {
                let mut child = Row::leaf(format!("child-{i}"));
                child.depth = 1;
                child
            }));
        }
        rows.push(Row::spacer());
        rows.push(Row::leaf("after"));
        rows
    }
    fn footer(&self) -> String {
        format!("told {}", self.told)
    }
    fn focus(&mut self, sel: usize) {
        self.told = sel;
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        if action == Action::Close && self.open {
            self.open = false;
            return Flow::Dirty;
        }
        Flow::Continue
    }
}

/// Two groups, closed, of rows with a field.
#[derive(Default)]
struct Folders {
    open: [bool; 2],
    told: usize,
    left: Option<usize>,
}

impl Screen for Folders {
    fn title(&self) -> String {
        "folders".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        let groups: [(&str, &[(&str, &str)]); 2] = [
            ("private", &[("ledger", "sam-dev")]),
            (
                "public",
                &[
                    ("lighthouse", "sam-dev"),
                    ("tide-clock", "sam-dev"),
                    ("ripgrep", "BurntSushi"),
                ],
            ),
        ];
        let mut rows = Vec::new();
        for ((name, repos), open) in groups.into_iter().zip(self.open) {
            let mut head = Row::leaf(name);
            head.group = true;
            head.expanded = open;
            rows.push(head);
            for (repo, owner) in repos.iter().filter(|_| open) {
                let mut row = Row::leaf(*repo).field("owner", *owner);
                row.depth = 1;
                rows.push(row);
            }
        }
        rows
    }
    fn folds(&mut self) -> Vec<&mut bool> {
        self.open.iter_mut().collect()
    }
    fn narrowed(&mut self, left: Option<&[usize]>) -> bool {
        self.left = left.map(<[usize]>::len);
        false
    }
    fn footer(&self) -> String {
        let sees = self.left.map_or("all".into(), |n| n.to_string());
        format!("told {} sees {sees}", self.told)
    }
    fn focus(&mut self, sel: usize) {
        self.told = sel;
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane::default()
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// Two rows whose panes are longer than the window, with one stop and with two.
/// What they are is found while the pane is built.
#[derive(Default)]
struct FarStops {
    built: usize,
    stops: Vec<usize>,
}

impl Screen for FarStops {
    fn title(&self) -> String {
        "far stops".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![Row::leaf("row 0"), Row::leaf("row 1")]
    }
    fn footer(&self) -> String {
        "enter opens".into()
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        self.built = sel;
        self.stops = [vec![40], vec![30, 50]][sel].clone();
        Pane {
            image: None,
            lines: (0..60).map(|i| format!("  row {sel} line {i}")).collect(),
        }
    }
    fn pane_stops(&self) -> Vec<usize> {
        self.stops.clone()
    }
    fn pane_stop_keys(&self, stop: usize) -> Option<Vec<FooterItem>> {
        let sets = format!("sets {stop} of row {}", self.built);
        Some(vec![FooterItem::new("space", sets)])
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// A pane with one stop, which `space` opens a menu from, and keys and a
/// command that take the footer to two rows.
struct StopMenu;

impl Screen for StopMenu {
    fn title(&self) -> String {
        "stop menu".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![Row::leaf("one")]
    }
    fn footer(&self) -> String {
        "enter opens".into()
    }
    fn command(&self) -> Option<CommandLine> {
        Some(CommandLine::new(["show", "one"]))
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: vec!["a heading".into(), "  a stop".into()],
        }
    }
    fn pane_stops(&self) -> Vec<usize> {
        vec![1]
    }
    fn pane_stop_keys(&self, _: usize) -> Option<Vec<FooterItem>> {
        Some(vec![
            FooterItem::new("space", "opens the menu"),
            FooterItem::new("enter/h", "back to the list"),
        ])
    }
    fn on_pane_stop(&mut self, _: usize, _: usize, action: Action) -> Flow {
        match action {
            Action::Key(' ') => Flow::Menu {
                items: vec!["first item".into(), "second item".into()],
                at: 0,
            },
            _ => Flow::Continue,
        }
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// A list and a pane. `d` detaches a child; `a` asks two questions in a row.
struct Plain {
    name: String,
    asked: u8,
    answers: Vec<String>,
    /// Asks for `Screen::wide_cursor`.
    wide: bool,
    /// Has a stop in its pane, known only once the pane has been built: as for a
    /// screen that finds its stops where its lines wrap.
    late_stops: bool,
    built: bool,
}

impl Plain {
    fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            asked: 0,
            answers: Vec::new(),
            wide: false,
            late_stops: false,
            built: false,
        }
    }
}

impl Screen for Plain {
    fn wide_cursor(&self) -> bool {
        self.wide
    }
    fn title(&self) -> String {
        self.name.clone()
    }
    fn rows(&mut self) -> Vec<Row> {
        (0..30)
            .map(|i| Row::leaf(format!("{}-{i}", self.name)))
            .collect()
    }
    fn footer(&self) -> String {
        format!("answers={}", self.answers.join(","))
    }
    fn pane_stops(&self) -> Vec<usize> {
        match self.late_stops && self.built {
            true => vec![1],
            false => Vec::new(),
        }
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        self.built = true;
        Pane {
            image: None,
            lines: (0..60).map(|i| format!("pane {sel} line {i}")).collect(),
        }
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        match action {
            // Says when it is running, so a check knows the terminal is the
            // child's before it presses ctrl-c.
            Action::Key('d') => Flow::Detach(vec![
                "sh".into(),
                "-c".into(),
                "echo ready; exec sleep 30".into(),
            ]),
            Action::Key('w') => Flow::DetachIn {
                dir: "/".into(),
                argv: vec!["pwd".into()],
            },
            Action::Key('a') => {
                self.asked = 1;
                Flow::Ask {
                    label: "first".into(),
                    initial: String::new(),
                }
            }
            _ => Flow::Continue,
        }
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        let Some(text) = text else {
            return Flow::Dirty;
        };
        self.answers.push(text);
        if self.asked == 1 {
            self.asked = 2;
            return Flow::Ask {
                label: "second".into(),
                initial: String::new(),
            };
        }
        Flow::Dirty
    }
}

/// Thirty lines, and a picture three rows tall near the end.
struct Album;

/// Held for the life of the child, as `image::tiles` asks.
static ALBUM: std::sync::LazyLock<std::sync::Arc<Vec<u8>>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(b"a picture".to_vec()));

impl Screen for Album {
    fn title(&self) -> String {
        "album".into()
    }
    fn split(&self) -> Split {
        Split::Full
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut rows: Vec<Row> = (0..30).map(|n| Row::leaf(format!("line-{n}"))).collect();
        let picture = tui_core::image::tiles(&ALBUM, 8, 3).unwrap_or_default();
        rows.splice(26..26, picture.into_iter().map(Row::leaf));
        rows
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
}

/// A picture in the title, and something at its right end.
struct Portrait;

impl Screen for Portrait {
    fn title(&self) -> String {
        let picture = tui_core::image::tiles(&ALBUM, 2, 1).unwrap_or_default();
        format!("{} somebody", picture.concat())
    }
    fn title_end(&self) -> String {
        "END".into()
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![Row::leaf("row")]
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
}

/// Two boxes of cards, four in the first, between a sidebar and a pane.
#[derive(Default)]
struct Boxes {
    /// The last thing picked in the pane.
    did: Option<String>,
}

impl Screen for Boxes {
    fn title(&self) -> String {
        "boxes".into()
    }
    fn boxes(&self) -> bool {
        true
    }
    fn chrome(&self) -> Chrome {
        Chrome::Framed
    }
    fn split(&self) -> Split {
        Split::SidebarListPane
    }
    fn sidebar(&mut self) -> Vec<Row> {
        vec![Row::leaf("side-one")]
    }
    fn rows(&mut self) -> Vec<Row> {
        let head = |name: &str| {
            let mut row = Row::leaf(name).badged("up", 150);
            (row.group, row.expanded) = (true, true);
            row
        };
        let card = |name: &str, says: &str| {
            let mut row = Row::leaf(name).carded(Card {
                lines: vec![
                    (says.into(), "4m".into()),
                    ("since dawn".into(), String::new()),
                ],
                edge: None,
            });
            row.depth = 1;
            row
        };
        let under = |text: &str, selectable| {
            let mut row = Row::leaf(text);
            (row.depth, row.selectable) = (1, selectable);
            row
        };
        vec![
            head("north"),
            card("ada", "reading"),
            card("brook", "asleep"),
            card("cove", "reading"),
            card("dune", "rowing"),
            under("2 more", true),
            head("south"),
            card("elm", "asleep"),
            under("nothing else", false),
        ]
    }
    fn initial_sel(&self) -> usize {
        1
    }
    fn footer(&self) -> String {
        match &self.did {
            Some(did) => did.clone(),
            None => "enter opens it".into(),
        }
    }
    fn pane(&mut self, sel: usize, _: u16, _: u16) -> Pane {
        let mut lines = vec![format!("about row {sel}")];
        lines.extend((0..20).map(|i| format!("fact {i}")));
        lines.extend(["   open".into(), "   stop".into()]);
        Pane { image: None, lines }
    }
    fn pane_stops(&self) -> Vec<usize> {
        vec![21, 22]
    }
    fn on_pane_stop(&mut self, sel: usize, stop: usize, action: Action) -> Flow {
        if action != Action::Activate {
            return Flow::Continue;
        }
        self.did = Some(format!("did {stop} to row {sel}"));
        Flow::Dirty
    }
    fn on_action(&mut self, _: Action, _: usize) -> Flow {
        Flow::Continue
    }
}

/// Three columns with a header each. The sidebar's has a stop at either end,
/// the list's and the pane's a name and one stop. The list's says what was
/// last done, because the footer is the header's while it has the keys.
///
/// `strip` names the footer's keys as items, on the darker strip or not.
///
/// `chrome` puts each column in a card, `long` gives the list more rows than a
/// window holds, `bare` takes the headers away, and `menu` has the first stop
/// open one.
#[derive(Default)]
struct Headed {
    picked: String,
    chrome: Chrome,
    /// Rows from before `msg-one`, two more of which are listed each time the
    /// cursor is on the first. Without it the rows are the same two.
    history: Option<usize>,
    /// The row under the cursor, by `Row::moves_as`.
    on: u64,
    long: bool,
    bare: bool,
    menu: bool,
    strip: Option<bool>,
}

impl Headed {
    /// The first row's identity: `msg-one` is 1000, and what is before it less.
    fn first(&self) -> u64 {
        1000 - self.history.unwrap_or(0) as u64
    }

    fn framed() -> Self {
        Self {
            chrome: Chrome::Framed,
            long: true,
            ..Self::default()
        }
    }
}

impl Screen for Headed {
    fn title(&self) -> String {
        "headed".into()
    }
    fn split(&self) -> Split {
        Split::SidebarListPane
    }
    fn chrome(&self) -> Chrome {
        self.chrome
    }
    fn header(&self, column: Column) -> Option<Header> {
        if self.bare {
            return None;
        }
        let (name, stop) = match column {
            Column::Sidebar => (HeaderItem::stop("Acme"), "new"),
            Column::List => (
                HeaderItem::text(format!("#general {}", self.picked)),
                "find",
            ),
            Column::Pane => (HeaderItem::text("Thread"), "close"),
        };
        Some(Header {
            left: vec![name],
            right: vec![HeaderItem::stop(stop)],
        })
    }
    fn on_header(&mut self, column: Column, stop: usize, action: Action) -> Flow {
        if action != Action::Activate {
            return Flow::Continue;
        }
        if self.menu && (column, stop) == (Column::Sidebar, 0) {
            return Flow::Menu {
                items: ["Acme", "Globex", "Initech"].map(String::from).into(),
                at: 1,
            };
        }
        if self.menu && (column, stop) == (Column::Sidebar, 1) {
            return Flow::Grid {
                title: "Pick one".into(),
                names: (0..40).map(|i| format!("item{i} alias{i}")).collect(),
            };
        }
        self.picked = format!("{column:?}:{stop}");
        Flow::Dirty
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        self.strip.map(|_| vec![FooterItem::new("x", "press")])
    }
    fn footer_strip(&self) -> bool {
        self.strip != Some(false)
    }
    fn tile(&self, item: usize) -> String {
        format!("t{}", item % 10)
    }
    fn chosen(&mut self, item: Option<usize>) -> Flow {
        self.picked = format!("chose {item:?}");
        Flow::Dirty
    }
    fn sidebar(&mut self) -> Vec<Row> {
        vec![Row::leaf("side-one"), Row::leaf("side-two")]
    }
    fn rows(&mut self) -> Vec<Row> {
        let older = (self.first()..1000).map(|id| (id, format!("old-{}", 1000 - id)));
        let new = [(1000, "msg-one".into()), (1001, "msg-two".into())];
        let more = (3..=40).map(|n| (999 + n, format!("row-{n}")));
        let more = more.filter(|_| self.long);
        let named = older.chain(new).chain(more);
        named
            .map(|(id, name)| Row::leaf(name).moves_as(id))
            .collect()
    }
    fn focus(&mut self, sel: usize) {
        self.on = self.first() + sel as u64;
    }
    fn initial_sel(&self) -> usize {
        self.on.saturating_sub(self.first()) as usize
    }
    fn tick(&mut self) -> Tick {
        if self.on != self.first() {
            return Tick::Idle;
        }
        match &mut self.history {
            Some(older) => *older += 2,
            None => return Tick::Idle,
        }
        Tick::Retarget
    }
    fn footer(&self) -> String {
        String::new()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: vec!["reply".into()],
        }
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        if action != Action::Key('x') {
            return Flow::Continue;
        }
        self.picked = "x on a row".into();
        Flow::Dirty
    }
}

/// A list with a box under it, and with `paned` a pane with another. Its
/// rows say what it was last told and the draft it has kept for each room:
/// the footer is the box's while that has the keys.
#[derive(Default)]
struct Docked {
    paned: bool,
    /// Each column in a card.
    framed: bool,
    /// One box at a time (`Dock::quiet`).
    quiet: bool,
    /// Which room's draft the list's box is for: its `Dock::key`.
    room: usize,
    kept: [String; 2],
    said: String,
    edit: Option<DockEdit>,
    /// How many messages came after the first four rows, and after the first
    /// two lines of the pane: five for each `r` pressed in a box.
    came: usize,
}

impl Screen for Docked {
    fn title(&self) -> String {
        "docked".into()
    }
    fn split(&self) -> Split {
        match self.paned {
            true => Split::ListPane,
            false => Split::Full,
        }
    }
    fn rows(&mut self) -> Vec<Row> {
        let kept = self.kept.clone().map(|draft| draft.replace('\n', "/"));
        let mut rows = vec![
            Row::leaf("msg-one"),
            Row::leaf(format!("said {}", self.said)),
            Row::leaf(format!("kept {:?} {:?}", kept[0], kept[1])),
            Row::leaf("msg-three"),
        ];
        rows.extend((1..=self.came).map(|n| Row::leaf(format!("came-{n}"))));
        let named = rows.into_iter().zip(0..);
        named.map(|(row, id)| row.moves_as(id)).collect()
    }
    fn footer(&self) -> String {
        "the list's keys".into()
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        let mut lines = vec!["thread-one".into(), "thread-two".into()];
        lines.extend((1..=self.came).map(|n| format!("reply-{n}")));
        Pane { image: None, lines }
    }
    fn chrome(&self) -> Chrome {
        match self.framed {
            true => Chrome::Framed,
            false => Chrome::Flat,
        }
    }
    fn dock(&self, column: Column) -> Option<Dock> {
        match column {
            Column::List => Some(Dock {
                key: self.room as u64,
                text: self.kept[self.room].clone(),
                placeholder: format!("Message #room-{}", self.room),
                max_lines: 4,
                shown: Vec::new(),
                tools: Header {
                    left: vec![HeaderItem::text("md"), HeaderItem::stop("emoji")],
                    right: vec![HeaderItem::stop("Send")],
                },
                raised: false,
                stands: vec![("<ada>".into(), "@Ada Lovelace".into())],
                quiet: self.quiet.then(|| match self.kept[self.room].as_str() {
                    "" => format!("Message #room-{}", self.room),
                    draft => format!("DRAFT {draft}"),
                }),
            }),
            Column::Pane if self.paned => Some(Dock {
                key: 7,
                placeholder: "Reply in thread".into(),
                max_lines: 3,
                tools: Header {
                    left: Vec::new(),
                    right: vec![HeaderItem::stop("Reply")],
                },
                raised: false,
                quiet: self.quiet.then(|| "Reply in thread".into()),
                ..Dock::default()
            }),
            _ => None,
        }
    }
    fn on_dock(&mut self, column: Column, event: DockEvent) -> Flow {
        let kept = self.kept[self.room].replace('\n', "/");
        match event {
            // Nothing to draw for it: the box is the framework's.
            DockEvent::Changed(text) => {
                if column == Column::List {
                    self.kept[self.room] = text;
                }
                return Flow::Continue;
            }
            DockEvent::Tool(0) if column == Column::Pane => {
                self.said = "tool 0 in the pane".into();
            }
            DockEvent::Tool(0) => self.edit = Some(DockEdit::Insert(":tada:".into())),
            // The last stop is Send, and what was sent is not left in the box.
            DockEvent::Tool(stop) => {
                self.said = format!("tool {stop} with {kept}");
                self.edit = Some(DockEdit::Replace(String::new()));
            }
            DockEvent::Key(Action::Key('n')) => self.room = 1 - self.room,
            DockEvent::Key(Action::Key('r')) => self.came += 5,
            DockEvent::Key(_) => return Flow::Continue,
        }
        Flow::Dirty
    }
    /// Two names after an `@`, by their first letters.
    fn offers(&self, column: Column, before: &str) -> Option<Offers> {
        let from = before.rfind('@').filter(|_| column == Column::List)?;
        let items = ["ada", "alan"].into_iter();
        let items = items.filter(|name| name.starts_with(&before[from + 1..]));
        Some(Offers {
            from,
            items: items
                .map(|name| Offer {
                    label: format!("offer-{name}"),
                    text: format!("<{name}>"),
                })
                .collect(),
        })
    }
    fn dock_edit(&mut self, column: Column) -> Option<DockEdit> {
        match column {
            Column::List => self.edit.take(),
            _ => None,
        }
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        if action != Action::Key('x') {
            return Flow::Continue;
        }
        self.said = "x on a row".into();
        Flow::Dirty
    }
}

struct ThreePane {
    drawer: bool,
    unread_added: bool,
    draft: String,
    tmp: std::path::PathBuf,
}

impl ThreePane {
    fn new() -> Self {
        let tmp =
            std::env::temp_dir().join(format!("tui-core-pty-modal-{}.txt", std::process::id()));
        Self {
            drawer: true,
            unread_added: false,
            draft: String::new(),
            tmp,
        }
    }
}

impl Drop for ThreePane {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.tmp);
    }
}

impl Screen for ThreePane {
    fn title(&self) -> String {
        "three".into()
    }
    fn split(&self) -> Split {
        if self.drawer {
            Split::SidebarListPane
        } else {
            Split::Sidebar
        }
    }
    fn sidebar(&mut self) -> Vec<Row> {
        let mut out = Vec::new();
        if self.unread_added {
            out.push(Row::leaf("side-unread").moves_as(99));
        }
        out.push(Row::leaf("side-chan").moves_as(1));
        out.push(Row::leaf("side-second").moves_as(2));
        out
    }
    fn on_sidebar(&mut self, action: Action, _: usize) -> Flow {
        if action == Action::Key('u') {
            self.unread_added = true;
            return Flow::Dirty;
        }
        Flow::Continue
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![Row::leaf("chat-msg")]
    }
    fn footer(&self) -> String {
        format!("draft={}", self.draft)
    }
    fn pane(&mut self, _: usize, _: u16, _: u16) -> Pane {
        Pane {
            image: None,
            lines: vec!["thread-reply".into()],
        }
    }
    fn on_pane(&mut self, action: Action, _: usize) -> Flow {
        if action == Action::Cancel && self.drawer {
            self.drawer = false;
            return Flow::Dirty;
        }
        Flow::Continue
    }
    fn on_action(&mut self, action: Action, _: usize) -> Flow {
        if action == Action::Key('i') {
            return Flow::EditPty {
                title: "Edit draft".into(),
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    "printf 'inside-modal\\n'; IFS= read -r line; printf '%s' \"$line\" > \"$1\""
                        .into(),
                    "--".into(),
                    self.tmp.display().to_string(),
                ],
                result_path: Some(self.tmp.clone()),
            };
        }
        if let Action::Key(key @ ('f' | 'n')) = action {
            let fails = ["sh", "-c", "echo 'no such tool' >&2; exit 1"];
            return Flow::EditPty {
                title: "Fails".into(),
                argv: match key {
                    'f' => fails.map(String::from).into(),
                    _ => vec!["no-such-program-here".into()],
                },
                result_path: None,
            };
        }
        if action == Action::Key('u') {
            return Flow::EditPty {
                title: "Reads late".into(),
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    "stty raw -echo; printf '\\033[?2004hreads-late'; sleep 1; head -c \"$2\" > \"$1\""
                        .into(),
                    "--".into(),
                    self.tmp.display().to_string(),
                    (long_paste().len() + 1).to_string(),
                ],
                result_path: Some(self.tmp.clone()),
            };
        }
        Flow::Continue
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        if let Some(t) = text {
            self.draft = if t == format!("{}z", long_paste()) {
                "whole".into()
            } else {
                t.trim().chars().take(40).collect()
            };
        }
        Flow::Dirty
    }
}
