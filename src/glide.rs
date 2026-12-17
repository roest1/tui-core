//! Rows changing places where they can be followed, as on the timing tower of a
//! race: the one that gained goes up over the others, and they close up behind.
//!
//! A terminal moves things by whole rows, so two rows on the way past each
//! other cannot overlap: one would be hidden, and where it came from would be a
//! hole. So every step is the WHOLE list in some order. The rows that moved
//! stand where they have got to, and the others fill what is left, in the order
//! they have both before and after.
//!
//! Only a change of ORDER counts. A row pushed down because a group opened
//! above it has passed nobody.

use std::collections::HashMap;
use std::time::Duration;

const TRAVEL: Duration = Duration::from_millis(350);
/// How long a row stays lifted once it is there: a swap with the next row is
/// over in one step, and this is what says it happened.
const LAND: Duration = Duration::from_millis(350);

/// How a row is drawn while it changes places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lift {
    /// On its way up, over the others. The share of the full lift, in percent,
    /// in a few steps: each is a row sent again.
    Over(u32),
    /// On its way down, under them.
    Under,
}

/// The id of the row at each position of the visible list.
pub(crate) type Places = Vec<Option<u64>>;

pub(crate) struct Glide {
    age: Duration,
    /// The list this ends on. With any other on the screen it means nothing.
    now: Places,
    /// The positions, in `now`, of the rows that were there before too. A row's
    /// rank is its place among these.
    slots: Vec<usize>,
    /// The ranks, before and after, of each row that passed others.
    movers: Vec<(usize, usize)>,
}

impl Glide {
    /// From one list to the next, or `None` if nobody passed anybody.
    pub fn between(before: &Places, now: Places) -> Option<Self> {
        let found = |of: &Places| -> HashMap<u64, usize> {
            let ids = of.iter().enumerate();
            ids.filter_map(|(at, id)| Some(((*id)?, at))).collect()
        };
        let (had, has) = (found(before), found(&now));
        let mut stayed: Vec<(u64, usize)> = had
            .iter()
            .filter(|(id, _)| has.contains_key(id))
            .map(|(&id, &at)| (id, at))
            .collect();
        stayed.sort_by_key(|&(_, at)| at);
        let rank: HashMap<u64, usize> = stayed
            .iter()
            .enumerate()
            .map(|(rank, &(id, _))| (id, rank))
            .collect();
        let mut slots = Vec::new();
        let mut was = Vec::new();
        for (at, id) in now.iter().enumerate() {
            // An id given twice has one place, the last.
            let Some(id) = id.filter(|id| has[id] == at) else {
                continue;
            };
            if let Some(&r) = rank.get(&id) {
                slots.push(at);
                was.push(r);
            }
        }
        let kept = in_order(&was);
        let movers: Vec<_> = (0..was.len())
            .filter(|to| !kept.contains(to))
            .map(|to| (was[to], to))
            .collect();
        (!movers.is_empty()).then_some(Self {
            age: Duration::ZERO,
            now,
            slots,
            movers,
        })
    }

    /// Move on by `dt`. False once there is nothing left to show.
    pub fn step(&mut self, dt: Duration) -> bool {
        self.age += dt;
        self.age < TRAVEL + LAND
    }

    /// Whether this still describes the list on the screen.
    pub fn is_of(&self, list: &Places) -> bool {
        &self.now == list
    }

    /// For each position of the list, the position whose row is drawn there,
    /// and how.
    pub fn order(&self) -> Vec<(usize, Option<Lift>)> {
        let done = (self.age.as_secs_f32() / TRAVEL.as_secs_f32()).min(1.0);
        // Off at once and gently in.
        let done = 1.0 - (1.0 - done).powi(3);
        let left = (TRAVEL + LAND).saturating_sub(self.age).as_secs_f32() / LAND.as_secs_f32();
        let lift = (left.min(1.0) * 4.0).ceil() as u32 * 25;

        let mut at: Vec<Option<(usize, Option<Lift>)>> = vec![None; self.slots.len()];
        for &(from, to) in &self.movers {
            let reached = from as f32 + (to as f32 - from as f32) * done;
            let want = reached.round() as usize;
            let how = if to < from {
                Some(Lift::Over(lift))
            } else {
                (done < 1.0).then_some(Lift::Under)
            };
            // Two can have got to the same place: the next free one, then.
            let free = (0..at.len())
                .filter(|&i| at[i].is_none())
                .min_by_key(|i| i.abs_diff(want));
            if let Some(i) = free {
                at[i] = Some((to, how));
            }
        }
        let moved = |rank: &usize| self.movers.iter().any(|(_, to)| to == rank);
        let mut rest = (0..self.slots.len()).filter(|r| !moved(r));
        let mut out: Vec<_> = (0..self.now.len()).map(|i| (i, None)).collect();
        for (i, here) in at.into_iter().enumerate() {
            if let Some((rank, how)) = here.or_else(|| Some((rest.next()?, None))) {
                out[self.slots[i]] = (self.slots[rank], how);
            }
        }
        out
    }
}

/// The most places of `was` whose values already rise, which are the rows that
/// can stand still while the others pass. Of two that swapped it is the one
/// that fell, so the one that gained is seen to move.
fn in_order(was: &[usize]) -> Vec<usize> {
    // The end of the best run of each length, and what came before each.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; was.len()];
    for i in 0..was.len() {
        let len = ends.partition_point(|&e| was[e] < was[i]);
        before[i] = len.checked_sub(1).map(|l| ends[l]);
        if len == ends.len() {
            ends.push(i);
        } else {
            ends[len] = i;
        }
    }
    let mut out = Vec::new();
    let mut at = ends.last().copied();
    while let Some(i) = at {
        out.push(i);
        at = before[i];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(ids: &str) -> Places {
        let id = |c: char| (c != ' ').then_some(c as u64);
        ids.chars().map(id).collect()
    }

    /// The list drawn at `ms`, as the ids read down the screen.
    fn drawn(before: &str, now: &str, ms: u64) -> String {
        let mut g = Glide::between(&places(before), places(now)).expect("somebody moved");
        g.step(Duration::from_millis(ms));
        let ids: Vec<char> = now.chars().collect();
        g.order().iter().map(|&(i, _)| ids[i]).collect()
    }

    #[test]
    fn it_starts_as_it_was_and_ends_as_it_is() {
        for (before, now) in [
            ("abcdef", "eabcdf"),
            ("abcdef", "fedcba"),
            (" ab cd", " ba dc"),
        ] {
            assert_eq!(drawn(before, now, 0), before);
            assert_eq!(drawn(before, now, 350), now);
        }
    }

    /// Nobody is hidden and no row is empty, whatever the moment.
    #[test]
    fn every_step_is_the_whole_list() {
        for ms in 0..700 {
            let mut step: Vec<char> = drawn("abcdefgh", "hcabgfed", ms).chars().collect();
            step.sort_unstable();
            assert_eq!(step.iter().collect::<String>(), "abcdefgh", "at {ms} ms");
        }
    }

    #[test]
    fn one_that_gained_passes_the_others_on_the_way() {
        let seen: Vec<String> = (0..350).map(|ms| drawn("abcde", "eabcd", ms)).collect();
        for step in ["abcde", "abced", "abecd", "aebcd", "eabcd"] {
            assert!(seen.iter().any(|s| s == step), "never {step}");
        }
    }

    #[test]
    fn only_the_one_that_passed_is_lifted() {
        let lifts = |before: &str, now: &str| {
            let g = Glide::between(&places(before), places(now)).expect("somebody moved");
            let ids: Vec<char> = now.chars().collect();
            let all = g.order().into_iter();
            all.filter_map(|(i, l)| Some((ids[i], l?)))
                .collect::<Vec<_>>()
        };
        assert_eq!(lifts("abcde", "eabcd"), [('e', Lift::Over(100))]);
        assert_eq!(lifts("abcde", "bcdea"), [('a', Lift::Under)]);
        assert_eq!(lifts("ab", "ba"), [('b', Lift::Over(100))]);
    }

    /// A group opened, a row that ended, a new one: nobody passed anybody.
    #[test]
    fn rows_that_come_and_go_move_nobody() {
        for (before, now) in [("abc", "axybc"), ("abc", "ac"), ("abc", "abc"), ("", "ab")] {
            assert!(Glide::between(&places(before), places(now)).is_none());
        }
        // And one that came is simply there while others change places.
        assert_eq!(drawn("abc", "cxab", 0), "axbc");
    }

    #[test]
    fn it_ends() {
        let mut g = Glide::between(&places("ab"), places("ba")).unwrap();
        assert!(g.step(Duration::from_millis(600)));
        assert!(!g.step(Duration::from_millis(100)));
    }
}
