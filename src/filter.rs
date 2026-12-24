//! Type to narrow the list.
//!
//! ## What is ported from fzf, and what deliberately is not
//!
//! fzf gave fuzzy-filter-as-you-type for free, and it did two things: it
//! MATCHED loosely, and it REORDERED by score. The matching is what people mean
//! by "type to filter". The reordering is not portable here, and dropping it is
//! the one real difference:
//!
//! these lists have meaningful order. Workflow runs are newest-first because
//! that is the question being asked; branches are grouped default-then-yours;
//! an org's repos are sorted by last push. A filter that reordered by match
//! score would answer "which of these matched best" over "what is going on
//! here", and the second is why the screen exists. So rows keep their order and
//! the non-matching ones simply go away.
//!
//! Matching is therefore case-insensitive SUBSTRING rather than subsequence.
//! Without ranking, a subsequence match is worse than useless on short lists --
//! `rb` matching `README` via r…b is noise you cannot sort out of the way.
//!
//! ## `author:mika`
//!
//! A row can say what it is in named fields (`Row::field`), and a list whose
//! rows do is asked the way GitHub's own search box is: `author:mika tide`.
//! Every word has to match, in any order; a comma inside a field is OR
//! (`label:bug,docs`); a `-` in front turns one round (`-is:draft`); quotes hold
//! a space (`label:"good first issue"`). A name no row has a field of is text
//! like any other, so there is no query that is an error.
//!
//! A list with no fields is looked through for exactly what was typed. Those are
//! the diffs and the logs, where `-1`, `"` and `x: u32` are what is being looked
//! for.
//!
//! ## Why it lives in the framework
//!
//! Because then every screen already has it. `app` filters the rows a screen
//! returned; what the screen may add is its fields, which groups it can open
//! (`Screen::folds`), and what it makes of being told (`Screen::narrowed`).
//!
//! ## Trees
//!
//! A matching leaf whose group header does not match would otherwise float
//! free, under whatever heading happened to survive above it. So a group is
//! kept when anything beneath it matches, which is computed from `depth`: a row
//! at depth `d` owns the following rows of greater depth, until the next row at
//! `d` or less.
//!
//! Spacers drop out entirely while a filter is active. They exist to group
//! things visually, and three blank lines between two surviving rows is not
//! grouping.

use std::sync::Arc;

use crate::screen::Row;
use crate::width::unstyled;

/// The row to put the cursor on once a filter is applied: the first LEAF, or
/// the first anything if there are no leaves.
///
/// Preferring a leaf is the difference between the filter finding something and
/// the filter looking like it found something. Landing on the group heading
/// above the match meant the next `enter` collapsed that group rather than
/// opening what had just been searched for.
pub fn first_leaf(rows: &[Row], vis: &[usize]) -> usize {
    vis.iter()
        .position(|&r| rows[r].selectable && !rows[r].group)
        .or_else(|| vis.iter().position(|&r| rows[r].selectable))
        .unwrap_or(0)
}

/// Where the cursor goes as something is typed: the first row that has it
/// itself, and not one that is listed because its group does. In a program
/// found by its name that was the shell it was started from, and the next key
/// would have been about the shell.
pub(crate) fn first_found(rows: &[Row], vis: &[usize], typed: &str) -> usize {
    let terms = read(typed, &keys(rows));
    let found = |&i: &usize| {
        let text = says(&rows[i]);
        !rows[i].group && terms.iter().all(|t| t.met(&rows[i], &text))
    };
    let at = vis.iter().position(found);
    at.unwrap_or_else(|| first_leaf(rows, vis))
}

/// Lowercased a character at a time, so both sides of the comparison fold the
/// same way whatever surrounds a letter.
fn fold(s: &str) -> String {
    // The same answer for ASCII, which is nearly every row, at a quarter of
    // the cost -- and this runs for every row on every frame a filter is up.
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.chars().flat_map(char::to_lowercase).collect()
}

/// The names of the fields these rows have, as they come.
fn keys(rows: &[Row]) -> Vec<&'static str> {
    let mut keys = Vec::new();
    for (key, _) in rows.iter().flat_map(|r| &r.fields) {
        if !keys.contains(key) {
            keys.push(*key);
        }
    }
    keys
}

/// One thing a row has to say, or with `not`, has not to.
struct Term {
    not: bool,
    /// The field to look in. `None` is anywhere.
    key: Option<&'static str>,
    /// Any of these will do. Folded.
    any: Vec<String>,
}

impl Term {
    fn met(&self, row: &Row, text: &str) -> bool {
        let found = match self.key {
            None => self.any.iter().any(|a| text.contains(a)),
            Some(key) => row.fields.iter().any(|(k, value)| {
                let value = fold(value);
                *k == key && self.any.iter().any(|a| value.contains(a))
            }),
        };
        found != self.not
    }
}

/// What was typed, read once for the whole list.
fn read(typed: &str, keys: &[&'static str]) -> Vec<Term> {
    if keys.is_empty() {
        return vec![Term {
            not: false,
            key: None,
            any: vec![fold(typed)],
        }];
    }
    let mut terms = Vec::new();
    for word in words(typed, keys) {
        let (not, body) = minus(&word);
        let (key, any) = match keyed(body, keys) {
            Some((key, value)) => (
                Some(key),
                value.split(|&c| c == (',', false)).map(plain).collect(),
            ),
            None => (None, vec![plain(body).trim_end_matches(',').to_string()]),
        };
        // `author:` with nothing after it yet asks for nothing yet, so the list
        // is not emptied on the way to the name.
        let any: Vec<String> = any.into_iter().filter(|a| !a.is_empty()).collect();
        if !any.is_empty() {
            terms.push(Term { not, key, any });
        }
    }
    terms
}

/// A character, and whether it was inside quotes, where nothing is special.
type Typed = (char, bool);

/// `typed` at its spaces, the quotes gone. A comma with a field after it is
/// another word as well: `author:mika,label:bug` says two things.
fn words(typed: &str, keys: &[&'static str]) -> Vec<Vec<Typed>> {
    let mut quoted = false;
    let mut chars: Vec<Typed> = Vec::new();
    for c in typed.chars() {
        match c {
            '"' => quoted = !quoted,
            c => chars.push((c, quoted)),
        }
    }
    let mut out = Vec::new();
    for word in chars.split(|&(c, quoted)| c.is_whitespace() && !quoted) {
        let mut from = 0;
        for at in 0..word.len() {
            if word[at] == (',', false) && keyed(minus(&word[at + 1..]).1, keys).is_some() {
                out.push(word[from..at].to_vec());
                from = at + 1;
            }
        }
        out.push(word[from..].to_vec());
    }
    out
}

fn plain(word: &[Typed]) -> String {
    fold(&word.iter().map(|(c, _)| c).collect::<String>())
}

fn minus(word: &[Typed]) -> (bool, &[Typed]) {
    match word {
        [('-', false), rest @ ..] if !rest.is_empty() => (true, rest),
        _ => (false, word),
    }
}

/// `author:mika` as its field and what it is asked to be.
fn keyed<'a>(word: &'a [Typed], keys: &[&'static str]) -> Option<(&'static str, &'a [Typed])> {
    let colon = word.iter().position(|&c| c == (':', false))?;
    let name = plain(&word[..colon]);
    let key = keys.iter().find(|k| **k == name)?;
    Some((key, &word[colon + 1..]))
}

/// Everything a row says, folded: its label, its detail, its badges, and what
/// its fields hold. As it is read, without its colors: `38` and `m` are in
/// every colored row there is.
///
/// A field is on a line of its own, so no two run together into a match. One
/// that starts with `@` is another name for something, found by its field only.
fn says(row: &Row) -> String {
    let mut text = String::from(row.whole.as_deref().unwrap_or(&row.label));
    for part in row.detail.iter().chain(row.badges.iter().map(|(b, _)| b)) {
        text.push(' ');
        text.push_str(part);
    }
    for (left, right) in row.card.iter().flat_map(|c| &c.lines) {
        for part in [left, right] {
            text.push(' ');
            text.push_str(part);
        }
    }
    for (_, value) in row.fields.iter().filter(|(_, v)| !v.starts_with('@')) {
        text.push('\n');
        text.push_str(value);
    }
    fold(&unstyled(&text))
}

/// The rows a group owns: those after it at a greater depth, up to the next
/// row at its own depth or less.
fn owned(rows: &[Row], i: usize) -> std::ops::Range<usize> {
    let n = rows[i + 1..]
        .iter()
        .take_while(|r| r.depth > rows[i].depth)
        .count();
    i + 1..i + 1 + n
}

/// Indices of the rows to draw, in the order the screen gave them.
///
/// With an empty filter this is every row, which is what keeps the unfiltered
/// path identical to not having a filter at all.
pub fn visible(rows: &[Row], typed: &str) -> Vec<usize> {
    if typed.is_empty() {
        return (0..rows.len()).collect();
    }
    let terms = read(typed, &keys(rows));
    let met = |row: &Row, text: &str| terms.iter().all(|t| t.met(row, text));
    // The names of the groups a row is in count as the row's own: typing the
    // name of a group asks for what is in it, and `public tide` for the one
    // there. Without it a heading came back alone, open and empty, and `enter`
    // on it closed it.
    let mut under: Vec<(u16, String)> = Vec::new();
    // The line the last row was a piece of, and whether it matched. Looked at
    // once and not once a piece: this runs on every frame, and a minified file
    // is one line in thousands of them.
    let mut line: Option<(&Arc<str>, bool)> = None;
    let mut keep: Vec<bool> = Vec::with_capacity(rows.len());
    for r in rows {
        under.retain(|(depth, _)| *depth < r.depth);
        if r.group {
            let name = fold(&unstyled(&r.label));
            under.push((r.depth, name));
            let names: Vec<&str> = under.iter().map(|(_, n)| n.as_str()).collect();
            // Asked for by name, and not merely left over by a `-`.
            let asked = terms.iter().any(|t| t.key.is_none() && !t.not);
            keep.push(r.selectable && asked && met(r, &names.join("\n")));
            continue;
        }
        let whole = r.whole.as_ref().filter(|_| r.detail.is_none());
        let found = match (line, whole) {
            (Some((last, found)), Some(whole)) if Arc::ptr_eq(last, whole) => found,
            _ => {
                let mut text = says(r);
                for (_, name) in &under {
                    text.push('\n');
                    text.push_str(name);
                }
                met(r, &text)
            }
        };
        line = whole.map(|whole| (whole, found));
        // A block's picture is a row of it like any other.
        keep.push((r.selectable || r.block.is_some()) && found);
    }
    // What a heading says BESIDE its name counts for what is under it too, but
    // only where nothing there matched without: a folder's heading names
    // everybody with a repository in it, and looking for one of them is not
    // asking for the rest.
    for i in 0..rows.len() {
        if rows[i].group && !keep[i] && !owned(rows, i).any(|j| keep[j]) {
            let head = says(&rows[i]);
            for j in owned(rows, i).filter(|&j| rows[j].selectable) {
                keep[j] = met(&rows[j], &format!("{}\n{head}", says(&rows[j])));
            }
        }
    }
    // A block is found whole (`Row::block`): the line that matched without the
    // name over it does not say whose it is.
    let mut i = 0;
    while i < rows.len() {
        let n = match rows[i].block {
            Some(id) => rows[i..].iter().take_while(|r| r.block == Some(id)).count(),
            None => 1,
        };
        if rows[i].block.is_some() && keep[i..i + n].contains(&true) {
            keep[i..i + n].fill(true);
        }
        i += n;
    }
    // A COLLAPSED group always survives, whatever the needle. Its children are
    // not in `rows` at all -- the screen never emitted them -- so the filter
    // cannot know whether a match is inside, and dropping it asserts there is
    // not one. That was not a theoretical worry: collapsing a group while a
    // filter was in force emptied the screen, with nothing on it to say why.
    //
    // Surviving is the honest answer. The row is still there, still marked
    // closed, and `l` looks inside.
    for i in 0..rows.len() {
        if rows[i].group && !rows[i].expanded {
            keep[i] = true;
        }
    }
    // A group survives if anything it owns survives. Walked from the END so a
    // nested group is already resolved by the time its parent is considered.
    for i in (0..rows.len()).rev() {
        if rows[i].group && !keep[i] {
            keep[i] = owned(rows, i).any(|j| keep[j]);
        }
    }
    (0..rows.len())
        .filter(|&i| keep[i] && (rows[i].selectable || rows[i].group || rows[i].block.is_some()))
        .collect()
}

/// How many of the list's rows are left, and of how many. Headings are not
/// counted, and a list with no fields has no count: it is lines of text.
pub(crate) fn counted(rows: &[Row], vis: &[usize]) -> Option<(usize, usize)> {
    let leaf = |r: &Row| r.selectable && !r.group;
    rows.iter().any(|r| !r.fields.is_empty()).then(|| {
        (
            vis.iter().filter(|&&i| leaf(&rows[i])).count(),
            rows.iter().filter(|r| leaf(r)).count(),
        )
    })
}

/// What the last word could go on to be: all of what was typed with it filled
/// in, and the part to show. The names of the fields, or what one of them holds.
pub(crate) fn completions(rows: &[Row], typed: &str) -> Vec<(String, String)> {
    let keys = keys(rows);
    // Where the last word starts, and the last thing in it after a comma.
    let (mut word, mut part, mut quoted) = (0, 0, false);
    for (i, c) in typed.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && c.is_whitespace() {
            word = i + c.len_utf8();
            part = word;
        } else if !quoted && c == ',' {
            part = i + 1;
        }
    }
    let last = |from: usize| words(&typed[from..], &keys).pop().unwrap_or_default();
    let (whole, piece) = (last(word), last(part));
    // `label:bug`, or the `do` of `label:bug,do`.
    let asked = match keyed(minus(&piece).1, &keys) {
        Some((key, value)) => {
            let colon = typed[part..].find(':').unwrap_or(0);
            Some((key, plain(value), part + colon + 1))
        }
        None => keyed(minus(&whole).1, &keys).map(|(key, _)| (key, plain(&piece), part)),
    };
    let Some((key, sought, from)) = asked else {
        let name = typed[word..].strip_prefix('-').unwrap_or(&typed[word..]);
        let before = &typed[..typed.len() - name.len()];
        let name = fold(name);
        return keys
            .iter()
            .filter(|k| k.starts_with(&name))
            .map(|k| (format!("{before}{k}:"), format!("{k}:")))
            .collect();
    };
    let mut values: Vec<&str> = Vec::new();
    for (_, v) in rows.iter().flat_map(|r| &r.fields).filter(|f| f.0 == key) {
        let folded = fold(v);
        if folded.contains(&sought) && folded != sought && !values.contains(&v.as_str()) {
            values.push(v);
        }
    }
    values.sort_by_key(|v| !fold(v).starts_with(&sought));
    values
        .into_iter()
        .map(|v| {
            let spaced = v.contains(|c: char| c.is_whitespace() || c == ',');
            let quote = if spaced { "\"" } else { "" };
            let filled = format!("{}{quote}{v}{quote}", &typed[..from]);
            (filled, v.to_string())
        })
        .collect()
}

/// Where a row is in a list whose groups open and close: by the group it is in
/// or after, which stays where it is among the groups.
pub(crate) struct Place {
    group: Option<usize>,
    inside: bool,
    by: usize,
}

impl Place {
    pub(crate) fn of(rows: &[Row], row: usize) -> Self {
        let heads = (0..rows.len().min(row + 1)).filter(|&i| rows[i].group);
        let Some(head) = heads.clone().next_back() else {
            return Self {
                group: None,
                inside: false,
                by: row,
            };
        };
        let held = owned(rows, head).len();
        let by = row - head;
        Self {
            group: Some(heads.count() - 1),
            inside: by <= held,
            by: if by <= held { by } else { by - held },
        }
    }

    /// The group that has to be open for the row to be listed.
    pub(crate) fn needs(&self) -> Option<usize> {
        self.group.filter(|_| self.inside && self.by > 0)
    }

    pub(crate) fn row(&self, rows: &[Row]) -> usize {
        let at = match self.group {
            None => self.by,
            Some(g) => {
                let head = (0..rows.len()).filter(|&i| rows[i].group).nth(g);
                let Some(head) = head else { return 0 };
                let held = owned(rows, head).len();
                match self.inside {
                    true => head + self.by.min(held),
                    false => head + held + self.by,
                }
            }
        };
        at.min(rows.len().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Vec<Row> {
        let group = |label: &str| {
            let mut r = Row::leaf(label);
            r.group = true;
            r.expanded = true;
            r
        };
        let leaf = |label: &str, detail: &str| {
            let mut r = Row::leaf(label).detail(detail);
            r.depth = 1;
            r
        };
        vec![
            group("default"),
            leaf("main", "Merge pull request #85"),
            Row::spacer(),
            group("your branches"),
            leaf("feat/dots", "the dotfiles console"),
            leaf("feat/github-tui", "the root screen"),
            Row::spacer(),
        ]
    }

    #[test]
    fn the_cursor_goes_to_what_was_found_itself() {
        let mut group = Row::leaf("train.py");
        (group.group, group.expanded) = (true, true);
        let under = |name: &str| {
            let mut row = Row::leaf(name).field("pid", "1");
            row.depth = 1;
            row
        };
        let rows = [group, under("bash"), under("train.py")];
        let at = |typed: &str| {
            let vis = visible(&rows, typed);
            vis[first_found(&rows, &vis, typed)]
        };
        assert_eq!(visible(&rows, "train"), [0, 1, 2]);
        assert_eq!(at("train"), 2);
        // Found by what it is in and what it is, so by neither alone.
        assert_eq!(at("train bash"), 1);
    }

    #[test]
    fn an_empty_filter_shows_everything_including_spacers() {
        let rows = tree();
        assert_eq!(visible(&rows, ""), (0..rows.len()).collect::<Vec<_>>());
    }

    #[test]
    fn it_matches_the_detail_as_well_as_the_label() {
        let rows = tree();
        // "dotfiles" appears only in feat/dots' subject.
        let v = visible(&rows, "dotfiles");
        let labels: Vec<&str> = v.iter().map(|&i| rows[i].label.as_str()).collect();
        assert!(labels.contains(&"feat/dots"), "{labels:?}");
        assert!(!labels.contains(&"main"), "{labels:?}");
    }

    #[test]
    fn it_ignores_case() {
        let rows = tree();
        assert_eq!(visible(&rows, "FEAT").len(), visible(&rows, "feat").len());
        assert!(visible(&rows, "MERGE")
            .iter()
            .any(|&i| rows[i].label == "main"));
    }

    /// A surviving leaf keeps its heading, or it floats under whatever
    /// happened to remain above it -- which on this screen would file your
    /// branch under "default".
    #[test]
    fn a_matching_leaf_keeps_its_group() {
        let rows = tree();
        let v = visible(&rows, "github-tui");
        let labels: Vec<&str> = v.iter().map(|&i| rows[i].label.as_str()).collect();
        assert_eq!(labels, vec!["your branches", "feat/github-tui"]);
    }

    /// And a group with nothing left under it goes away, rather than sitting
    /// there as an empty heading.
    #[test]
    fn a_group_with_no_survivors_disappears() {
        let rows = tree();
        let labels: Vec<&str> = visible(&rows, "feat")
            .iter()
            .map(|&i| rows[i].label.as_str())
            .collect();
        assert!(!labels.contains(&"default"), "{labels:?}");
        assert!(labels.contains(&"your branches"), "{labels:?}");
    }

    /// A group whose own name matches brings its children with it, because
    /// that is what typing the name of a group means.
    #[test]
    fn matching_a_group_keeps_what_is_under_it() {
        let rows = tree();
        let labels: Vec<&str> = visible(&rows, "your")
            .iter()
            .map(|&i| rows[i].label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec!["your branches", "feat/dots", "feat/github-tui"]
        );
    }

    /// Spacers are a grouping device. Three blank lines between two surviving
    /// rows is not grouping, and navigation already has to skip them.
    #[test]
    fn spacers_drop_out_while_filtering() {
        let rows = tree();
        for &i in &visible(&rows, "feat") {
            assert!(rows[i].selectable || rows[i].group, "a spacer survived");
        }
    }

    #[test]
    fn nothing_matching_yields_nothing() {
        let rows = tree();
        assert!(visible(&rows, "zzzz").is_empty());
    }

    /// The bug that emptied the screen: a collapsed group's children are not
    /// in `rows`, so dropping it claims there is no match inside when the
    /// filter cannot possibly know.
    #[test]
    fn a_collapsed_group_survives_any_filter() {
        let mut rows = tree();
        rows[3].expanded = false;
        rows.truncate(4); // collapsed, so its children were never emitted
        let labels: Vec<&str> = visible(&rows, "zzzz")
            .iter()
            .map(|&i| rows[i].label.as_str())
            .collect();
        assert_eq!(labels, vec!["your branches"], "the screen went blank");
    }

    /// And the cursor lands on what was searched for, not on the heading above
    /// it -- where the next `enter` would collapse the group.
    #[test]
    fn the_cursor_prefers_a_leaf_over_its_heading() {
        let rows = tree();
        let vis = visible(&rows, "github-tui");
        assert!(rows[vis[0]].group, "the heading comes first in the list");
        let at = first_leaf(&rows, &vis);
        assert_eq!(rows[vis[at]].label, "feat/github-tui");
    }

    /// With only headings left there is nothing better to land on, and the
    /// answer must still be a real position.
    #[test]
    fn with_no_leaves_the_cursor_takes_a_heading() {
        let mut rows = tree();
        rows[3].expanded = false;
        rows.truncate(4);
        let vis = visible(&rows, "zzzz");
        assert_eq!(first_leaf(&rows, &vis), 0);
    }

    /// Order is preserved, which is the whole argument for substring over
    /// fzf's ranked fuzzy match: a run list must stay chronological.
    #[test]
    fn order_survives_the_filter() {
        let rows = tree();
        let v = visible(&rows, "feat");
        assert!(v.windows(2).all(|w| w[0] < w[1]), "{v:?}");
    }

    /// The ASCII shortcut in `fold` must not be a different answer from the
    /// general path, only a cheaper one.
    #[test]
    fn folding_is_the_same_with_and_without_ascii() {
        assert_eq!(fold("Feat/GitHub-TUI"), "feat/github-tui");
        assert_eq!(fold("\u{c9}t\u{c9}"), "\u{e9}t\u{e9}");
        let rows = vec![Row::leaf("\u{c9}t\u{e9} 2026")];
        assert_eq!(visible(&rows, "\u{e9}T\u{c9}"), vec![0]);
    }

    /// A color is not something anybody reads, so it is not something to find,
    /// and it does not come between two letters that are side by side.
    #[test]
    fn a_color_is_not_text() {
        let rows = vec![
            Row::leaf("\x1b[38;5;203m+let\x1b[0m\x1b[1m ter\x1b[0mm = 1;"),
            Row::leaf("plain").detail("\x1b[2mdim\x1b[0m"),
        ];
        for needle in ["38", "[", "203", "0m"] {
            assert!(visible(&rows, needle).is_empty(), "{needle}");
        }
        assert_eq!(visible(&rows, "let term"), vec![0]);
        assert_eq!(visible(&rows, "plain dim"), vec![1]);
    }

    /// A line in two rows is found by a word the cut went through, and found
    /// whole.
    #[test]
    fn a_block_is_found_whole() {
        let photo = || {
            let mut r = Row::leaf("photo").block(2);
            r.selectable = false;
            r
        };
        let rows = vec![
            Row::leaf("mika").block(1),
            Row::leaf("the tide is in").block(1),
            Row::leaf("ravi").block(2),
            photo(),
            Row::leaf("low water at six").block(2),
            Row::leaf("a plain row"),
        ];
        assert_eq!(visible(&rows, "tide"), [0, 1]);
        // The picture too, which no cursor stops on.
        assert_eq!(visible(&rows, "water"), [2, 3, 4]);
        assert_eq!(visible(&rows, "photo"), [2, 3, 4]);
        assert_eq!(visible(&rows, "plain"), [5]);
        assert!(visible(&rows, "nobody").is_empty());
    }

    #[test]
    fn a_line_in_pieces_is_found_whole() {
        let line: Arc<str> = "\x1b[32malpha beta\x1b[0m".into();
        let rows = vec![
            Row::leaf("other"),
            Row::leaf("\x1b[32malpha b\x1b[0m").part_of(line.clone()),
            Row::leaf("\x1b[32meta\x1b[0m").part_of(line),
        ];
        for needle in ["beta", "alpha", "ETA"] {
            assert_eq!(visible(&rows, needle), vec![1, 2], "{needle}");
        }
        assert!(visible(&rows, "32").is_empty());

        // The next line is looked at for itself, whatever the last one said.
        let pieces = |text: &str| {
            let whole: Arc<str> = text.into();
            [0, 1].map(|_| Row::leaf("piece").part_of(whole.clone()))
        };
        let rows = [pieces("one"), pieces("two"), pieces("one")].concat();
        assert_eq!(visible(&rows, "one"), vec![0, 1, 4, 5]);
        assert_eq!(visible(&rows, "two"), vec![2, 3]);
    }

    /// A needle longer than the row is simply no match.
    #[test]
    fn a_needle_longer_than_the_row_is_simply_no_match() {
        let rows = vec![Row::leaf("ab")];
        assert!(visible(&rows, "abcdef").is_empty());
    }

    fn pr(n: u32, title: &str, fields: &[(&'static str, &str)]) -> Row {
        let mut row = Row::leaf(format!("#{n} {title}")).badged("\u{274c} fail", 1);
        for (key, value) in fields {
            row = row.field(key, *value);
        }
        row
    }

    fn prs() -> Vec<Row> {
        vec![
            pr(
                1,
                "Keep the beam level, always",
                &[("author", "sam-dev"), ("author", "@me"), ("label", "bug")],
            ),
            pr(
                2,
                "Read tide tables",
                &[("author", "mika-ito"), ("label", "good first issue")],
            ),
            pr(
                3,
                "Level the tide gauge",
                &[("author", "mika-ito"), ("label", "docs"), ("is", "draft")],
            ),
        ]
    }

    fn found(typed: &str) -> Vec<usize> {
        visible(&prs(), typed).iter().map(|i| i + 1).collect()
    }

    /// GitHub's own rules, since those are the ones people know.
    #[test]
    fn a_field_is_asked_for_by_name() {
        for (typed, rows) in [
            ("author:mika", &[2, 3][..]),
            ("AUTHOR:Mika", &[2, 3]),
            // Every word, in any order.
            ("author:mika tide", &[2, 3]),
            ("gauge author:mika level", &[3]),
            ("level tide", &[3]),
            // A comma is or, and a minus turns it round.
            ("label:bug,docs", &[1, 3]),
            ("-label:bug,docs", &[2]),
            ("author:mika -is:draft", &[2]),
            ("-tide", &[1]),
            // Quotes hold a space.
            ("label:\"first issue\"", &[2]),
            ("\"beam level\"", &[1]),
            ("\"level beam\"", &[]),
            // Commas between two questions, for whoever types them.
            ("author:mika,label:docs", &[3]),
            ("author:mika, label:docs", &[3]),
            ("tide, gauge", &[3]),
            // Half typed is not yet asking for anything.
            ("author:", &[1, 2, 3]),
            ("author:mika label:", &[2, 3]),
            // Not a field, so text. Nothing says it, and that is the answer.
            ("autor:mika", &[]),
            ("author:@me", &[1]),
        ] {
            assert_eq!(found(typed), rows, "{typed}");
        }
    }

    /// A bare word finds what a field holds, and what a badge says, but `me` is
    /// not in everything of yours.
    #[test]
    fn a_word_looks_in_all_a_row_says() {
        assert_eq!(found("docs"), [3]);
        assert_eq!(found("fail"), [1, 2, 3]);
        assert!(found("me").is_empty());
        // Two fields side by side do not make a word.
        assert!(found("\"mika-ito docs\"").is_empty());
    }

    /// A list with no fields is lines of text, and code is full of what a query
    /// is made of.
    #[test]
    fn a_list_without_fields_is_looked_in_for_what_was_typed() {
        let rows = vec![
            Row::leaf("-fn foo(x: u32, author: &str)"),
            Row::leaf("let s = \"a b\";"),
        ];
        for (typed, at) in [("-fn", 0), ("x: u32,", 0), ("author: &", 0), ("\"a b\"", 1)] {
            assert_eq!(visible(&rows, typed), vec![at], "{typed}");
        }
        assert!(visible(&rows, "foo fn").is_empty());
        assert!(completions(&rows, "").is_empty());
        assert_eq!(counted(&rows, &[0]), None);
    }

    /// The folder's heading says who has something in it. Looking for one of
    /// them brought back everybody's.
    #[test]
    fn a_heading_brings_its_rows_only_when_none_matched() {
        let mut head = Row::leaf("public").detail("sam-dev, BurntSushi \u{b7} 3 repos");
        head.group = true;
        head.expanded = true;
        let repo = |name: &str, detail: &str, is: &str| {
            let mut r = Row::leaf(name).detail(detail).field("is", is);
            r.depth = 1;
            r
        };
        let rows = vec![
            head,
            repo("lighthouse", "", "mine"),
            repo("ripgrep", "BurntSushi/ripgrep", "theirs"),
            repo("tide-clock", "", "mine"),
        ];
        assert_eq!(visible(&rows, "burnt"), [0, 2]);
        assert_eq!(visible(&rows, "3 repos"), [0, 1, 2, 3]);
        assert_eq!(visible(&rows, "public"), [0, 1, 2, 3]);
        // The name of the folder and of something in it.
        assert_eq!(visible(&rows, "public tide"), [0, 3]);
        // What was turned away does not come back with the heading.
        assert_eq!(visible(&rows, "repos -is:mine"), [0, 2]);
        assert!(visible(&rows, "-is:mine,theirs").is_empty());
    }

    #[test]
    fn the_last_word_is_completed() {
        let rows = prs();
        let whole = |typed: &str| -> Vec<String> {
            completions(&rows, typed)
                .into_iter()
                .map(|(all, _)| all)
                .collect()
        };
        assert_eq!(whole(""), ["author:", "label:", "is:"]);
        assert_eq!(whole("tide l"), ["tide label:"]);
        assert_eq!(whole("-l"), ["-label:"]);
        assert_eq!(whole("-"), ["-author:", "-label:", "-is:"]);
        assert_eq!(whole("author:mi"), ["author:mika-ito"]);
        assert!(whole("author:mika-ito").is_empty(), "nothing left to add");
        assert_eq!(
            whole("author:mika-ito label:"),
            [
                "author:mika-ito label:bug",
                "author:mika-ito label:\"good first issue\"",
                "author:mika-ito label:docs"
            ]
        );
        assert_eq!(whole("label:bug,do"), ["label:bug,docs"]);
        assert_eq!(whole("label:\"good f"), ["label:\"good first issue\""]);
        assert_eq!(whole("author:mika,is:"), ["author:mika,is:draft"]);
        // What starts that way before what only has it inside.
        assert_eq!(whole("label:i"), ["label:\"good first issue\""]);
        assert!(whole("tide").is_empty());
    }

    /// Groups opened and closed around a row leave it the same row.
    #[test]
    fn a_row_is_found_again_when_other_groups_close() {
        let open = tree();
        let mut shut = vec![open[0].clone(), open[2].clone()];
        shut[0].expanded = false;
        shut.extend(open[3..].iter().cloned());
        shut.push(Row::leaf("after"));
        let mut open = open;
        open.push(Row::leaf("after"));
        for (was, is) in [(0, 0), (3, 2), (5, 4), (7, 6)] {
            let place = Place::of(&open, was);
            assert_eq!(place.row(&shut), is, "{was}");
            assert_eq!(open[was].label, shut[is].label);
        }
        assert_eq!(Place::of(&open, 5).needs(), Some(1));
        assert_eq!(
            Place::of(&open, 3).needs(),
            None,
            "a heading is always there"
        );
        assert_eq!(Place::of(&open, 1).row(&shut), 0, "its group was closed");
    }
}
