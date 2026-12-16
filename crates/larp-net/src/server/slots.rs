//! Who a full server keeps a slot for.
//!
//! - A player who left or dropped keeps their slot for a while
//!   ([`SlotOptions::keep_left`], [`SlotOptions::keep_dropped`]), so a crash
//!   or a restart of the game doesn't cost them their place.
//! - A queue run elsewhere (`sixm-server` asks its hub) names the keys it
//!   let in: each has a slot held. It also says how many still wait: each of
//!   those is owed the next free slot, so a player who connects without a
//!   place can't take it.
//! - Staff have a few slots of their own above the most players
//!   ([`SlotOptions::staff_slots`]).
//!
//! With the defaults (nothing kept, no queue, no staff slots) a server lets
//! players in up to its most, as it always did.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// How a server keeps slots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotOptions {
    /// Slots above the most players that only admins (and the keys a queue
    /// names as staff) may take.
    pub staff_slots: usize,
    /// How long the slot of a player who closed the game is kept for them.
    pub keep_left: Duration,
    /// And the slot of one whose game crashed or whose connection went.
    pub keep_dropped: Duration,
    /// What a player without a place is told while others wait in a queue
    /// (`None`: "the server is full", as without a queue).
    pub queue_text: Option<String>,
}

/// How a player went.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leave {
    /// They closed the game or left the server.
    Left,
    /// Their game crashed, hung, or the connection went.
    Dropped,
    /// The server sent them away: nothing is kept.
    Removed,
}

/// What a queue is told of a server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotCount {
    /// Slots nobody is in and that are kept for nobody who left. A slot held
    /// for a player the queue let in still counts as free: the queue knows.
    pub free: usize,
    /// The keys of everyone in.
    pub players: Vec<String>,
}

pub const FULL: &str = "the server is full";

#[derive(Default)]
pub(crate) struct Slots {
    pub options: SlotOptions,
    /// Kept for a player who left or dropped, until then.
    kept: HashMap<String, Instant>,
    /// Held for a player the queue let in, until then.
    queue: HashMap<String, Instant>,
    /// Players waiting in the queue.
    waiting: usize,
    /// Keys the queue names as staff.
    staff: HashSet<String>,
}

impl Slots {
    pub fn new(options: SlotOptions) -> Slots {
        Slots { options, ..Slots::default() }
    }

    fn held(&self, key: &str, now: Instant) -> bool {
        [&self.kept, &self.queue].iter().any(|m| m.get(key).is_some_and(|until| *until > now))
    }

    /// Whether `key` is one the queue names as staff.
    pub fn staff(&self, key: &str) -> bool {
        self.staff.contains(key)
    }

    /// Slots taken out of `max` by `others` (each: staff or not): staff use
    /// their own slots first.
    fn occupied(&self, others: &[(&str, bool)]) -> usize {
        let staff = others.iter().filter(|o| o.1).count();
        others.len() - staff.min(self.options.staff_slots)
    }

    /// Slots kept or held for players who aren't among `others`, but for `key`.
    fn spoken(&self, key: &str, others: &[(&str, bool)], queue: bool, now: Instant) -> usize {
        let away = |k: &&String, until: &&Instant| **until > now && k.as_str() != key && !others.iter().any(|o| o.0 == k.as_str());
        let kept = self.kept.iter().filter(|(k, u)| away(k, u)).count();
        // One key may be both kept and let in by the queue: one slot.
        let held = if queue { self.queue.iter().filter(|(k, u)| away(k, u) && !self.kept.get(*k).is_some_and(|u| *u > now)).count() } else { 0 };
        kept + held
    }

    /// Whether `key` may come in, with `others` (key, staff) in already and
    /// `max` the most players: `Err` is what they are told.
    pub fn admit(&self, key: &str, staff: bool, others: &[(&str, bool)], max: usize, now: Instant) -> Result<(), String> {
        let hard = max + self.options.staff_slots;
        // Staff, and a player whose slot was kept free for them.
        if staff || self.held(key, now) {
            return if others.len() < hard { Ok(()) } else { Err(FULL.into()) };
        }
        let waiting = self.waiting + self.spoken(key, others, true, now);
        if self.occupied(others) + waiting < max {
            return Ok(());
        }
        let queued = self.waiting > 0 || self.queue.values().any(|until| *until > now);
        Err(self.options.queue_text.clone().filter(|_| queued).unwrap_or_else(|| FULL.into()))
    }

    /// `key` is in: its slot is no longer kept apart.
    pub fn joined(&mut self, key: &str) {
        self.kept.remove(key);
        self.queue.remove(key);
    }

    /// `key` went: its slot is kept a while, depending on how.
    pub fn left(&mut self, key: &str, how: Leave, now: Instant) {
        let keep = match how {
            Leave::Left => self.options.keep_left,
            Leave::Dropped => self.options.keep_dropped,
            Leave::Removed => Duration::ZERO,
        };
        if keep > Duration::ZERO {
            self.kept.insert(key.to_owned(), now + keep);
        }
    }

    /// What the queue says: the keys it let in with the time each has left,
    /// how many wait, and its staff (`None`: as before).
    pub fn set_queue(&mut self, admit: &[(String, Duration)], waiting: usize, staff: Option<HashSet<String>>, now: Instant) {
        self.queue = admit.iter().map(|(k, left)| (k.clone(), now + *left)).collect();
        self.waiting = waiting;
        if let Some(staff) = staff {
            self.staff = staff;
        }
        self.kept.retain(|_, until| *until > now);
    }

    /// How many wait in the queue.
    pub fn waiting(&self) -> usize {
        self.waiting
    }

    /// Slots free for the queue, with `players` (key, staff) in.
    pub fn free(&self, players: &[(&str, bool)], max: usize, now: Instant) -> usize {
        max.saturating_sub(self.occupied(players) + self.spoken("", players, false, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn slots(staff_slots: usize) -> Slots {
        Slots::new(SlotOptions { staff_slots, keep_left: 120 * S, keep_dropped: 180 * S, queue_text: Some("queue up".into()) })
    }

    #[test]
    fn a_server_with_no_options_fills_to_its_most() {
        let s = Slots::default();
        let now = Instant::now();
        assert_eq!(s.admit("c", false, &[("a", false)], 2, now), Ok(()));
        assert_eq!(s.admit("c", false, &[("a", false), ("b", false)], 2, now), Err(FULL.into()));
        // An admin has no slot of their own unless the host gave some.
        assert_eq!(s.admit("c", true, &[("a", false), ("b", false)], 2, now), Err(FULL.into()));
        let mut s = s;
        s.left("a", Leave::Dropped, now);
        assert_eq!(s.admit("c", false, &[("b", false)], 2, now), Ok(()), "nothing is kept");
        assert_eq!(s.free(&[("b", false)], 2, now), 1);
    }

    #[test]
    fn a_slot_is_kept_for_who_left_longer_for_a_crash_not_for_a_kick() {
        let mut s = slots(0);
        let now = Instant::now();
        let in_now = [("b", false)];
        s.left("a", Leave::Left, now);
        assert_eq!(s.admit("c", false, &in_now, 2, now + 119 * S), Err(FULL.into()), "no queue: the plain words");
        assert_eq!(s.admit("a", false, &in_now, 2, now + 119 * S), Ok(()));
        assert_eq!(s.free(&in_now, 2, now + 119 * S), 0);
        assert_eq!(s.admit("c", false, &in_now, 2, now + 120 * S), Ok(()), "two minutes after leaving");
        s.left("a", Leave::Dropped, now);
        assert!(s.admit("c", false, &in_now, 2, now + 179 * S).is_err());
        assert_eq!((s.admit("c", false, &in_now, 2, now + 180 * S), s.free(&in_now, 2, now + 180 * S)), (Ok(()), 1));
        // Back in: the slot is theirs like anyone's, and not counted twice.
        s.joined("a");
        assert_eq!(s.free(&[("a", false)], 2, now), 1);
        s.left("a", Leave::Removed, now);
        assert_eq!(s.admit("c", false, &in_now, 2, now), Ok(()), "a kick keeps nothing");
    }

    #[test]
    fn a_queue_holds_slots_and_those_waiting_are_owed_the_next() {
        let mut s = slots(0);
        let now = Instant::now();
        let one = [("a", false)];
        // One is in of three; the queue let "q" in and two more wait.
        s.set_queue(&[("q".into(), 180 * S)], 2, None, now);
        assert_eq!(s.waiting(), 2);
        assert_eq!(s.free(&one, 3, now), 2, "a slot the queue holds is still free to the queue");
        assert_eq!(s.admit("x", false, &one, 3, now), Err("queue up".into()), "every free slot is spoken for");
        assert_eq!(s.admit("q", false, &one, 3, now), Ok(()));
        // Nobody waits any more: the slot beside the held one is anyone's.
        s.set_queue(&[("q".into(), 100 * S)], 0, None, now);
        assert_eq!(s.admit("x", false, &one, 3, now), Ok(()));
        assert_eq!(s.admit("y", false, &[("a", false), ("x", false)], 3, now), Err("queue up".into()));
        assert_eq!(s.admit("y", false, &[("a", false), ("x", false)], 3, now + 100 * S), Ok(()), "the hold ran out");
        // What the queue says replaces what it said: a key it no longer names has no slot.
        s.set_queue(&[], 0, None, now);
        assert_eq!(s.admit("y", false, &[("a", false), ("x", false)], 3, now), Ok(()));
        // A key both kept and let in is one slot.
        s.left("q", Leave::Dropped, now);
        s.set_queue(&[("q".into(), 180 * S)], 0, None, now);
        assert_eq!(s.admit("y", false, &one, 3, now), Ok(()));
        assert!(s.admit("z", false, &[("a", false), ("y", false)], 3, now).is_err());
    }

    #[test]
    fn staff_have_slots_of_their_own() {
        let mut s = slots(2);
        let now = Instant::now();
        let full = [("a", false), ("b", false)];
        assert!(s.admit("c", false, &full, 2, now).is_err());
        assert_eq!(s.admit("boss", true, &full, 2, now), Ok(()));
        // Staff in their own slots take none of the players'.
        let with_staff = [("a", false), ("boss", true)];
        assert_eq!(s.free(&with_staff, 2, now), 1);
        assert_eq!(s.admit("c", false, &with_staff, 2, now), Ok(()));
        // A third staff member takes a player's slot; a fifth body doesn't fit.
        let three = [("s1", true), ("s2", true), ("s3", true)];
        assert_eq!(s.free(&three, 2, now), 1);
        assert_eq!(s.admit("s5", true, &[("s1", true), ("s2", true), ("s3", true), ("a", false)], 2, now), Err(FULL.into()));
        // The queue names staff the server doesn't know yet.
        assert!(!s.staff("k"));
        s.set_queue(&[], 0, Some(["k".to_owned()].into()), now);
        assert!(s.staff("k"));
        s.set_queue(&[], 0, None, now);
        assert!(s.staff("k"), "not said again: as before");
    }
}
