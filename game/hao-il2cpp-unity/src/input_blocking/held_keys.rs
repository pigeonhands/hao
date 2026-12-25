//! Which of the held keys the game knows are down.

use std::{collections::HashMap, hash::Hash};

/// The keys and buttons that are down, each with whether the game saw it go
/// down. That is settled once, as the key is pressed, so the game sees both
/// ends of a press or neither, wherever the pointer is by the time of the
/// release.
#[derive(Debug)]
pub(super) struct HeldKeys<K>(HashMap<K, bool>);

impl<K: Eq + Hash> HeldKeys<K> {
    pub(super) fn new() -> Self {
        Self(HashMap::new())
    }

    /// Takes in whether `key` is down now, and returns whether the game may
    /// see it down. A key that wasn't down before is withheld from the game
    /// when the UI has `captured` it.
    pub(super) fn update(&mut self, key: K, down: bool, captured: bool) -> bool {
        if down {
            *self.0.entry(key).or_insert(!captured)
        } else {
            self.0.remove(&key);
            false
        }
    }

    /// Whether the game saw `key` go down; `None` when it isn't held.
    pub(super) fn seen(&self, key: &K) -> Option<bool> {
        self.0.get(key).copied()
    }

    /// Whether a held key that `matches` has been withheld (`seen` false) or
    /// shown (`seen` true).
    pub(super) fn any(&self, seen: bool, matches: impl Fn(&K) -> bool) -> bool {
        self.0
            .iter()
            .any(|(key, &key_seen)| key_seen == seen && matches(key))
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_keeps_the_answer_it_started_with() {
        let mut held = HeldKeys::new();
        // Pressed beside the UI, then dragged over it.
        assert!(held.update('a', true, false));
        assert!(held.update('a', true, true));
        // Pressed on the UI, then dragged off it.
        assert!(!held.update('b', true, true));
        assert!(!held.update('b', true, false));
        assert_eq!(
            (held.seen(&'a'), held.seen(&'b')),
            (Some(true), Some(false))
        );
        assert!(held.any(false, |&key| key == 'b') && !held.any(false, |&key| key == 'a'));
        // The next press is settled anew.
        assert!(!held.update('b', false, false));
        assert_eq!(held.seen(&'b'), None);
        assert!(held.update('b', true, false));
    }
}
