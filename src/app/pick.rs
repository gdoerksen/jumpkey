//! Matching typed keys against the labels on screen.
//!
//! [`PickSession`] is the overlay's key handler with the Win32 parts
//! taken out: the caller turns a key press into a [`PickKey`] (the
//! characters the key produces on the active layout and on QWERTY) and
//! passes the modifier the user holds, and gets back a [`PickStep`].
//! The rules are exactly those the overlay has always used.

use super::hints::PickModifier;

/// A key press, as the matcher sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKey {
    /// Escape: cancel the pick.
    Esc,
    /// Backspace: remove the last typed character.
    Backspace,
    /// Any other key, by the characters it produces: `os` on the active
    /// keyboard layout, `qwerty` on US QWERTY (the same physical key).
    /// Either is `None` for keys that produce no character (Shift,
    /// F-keys, arrows).
    Char {
        /// Character on the active layout.
        os: Option<char>,
        /// Character on US QWERTY.
        qwerty: Option<char>,
    },
}

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickStep {
    /// Nothing: a key outside the labels that isn't a letter.
    Unchanged,
    /// A character was typed and still prefixes at least one label.
    Typed,
    /// A character was typed that prefixes no label, so what was typed
    /// was cleared ("wrong letter resets").
    Reset,
    /// Backspace (counted even with nothing typed).
    Erased,
    /// A label was completed.
    Complete {
        /// Index of the completed label (in label order).
        index: usize,
        /// The modifier held on the completing key.
        modifier: PickModifier,
    },
    /// Escape.
    Cancel,
}

impl PickStep {
    /// True when the key typed a character (telemetry's key count).
    pub fn typed_a_char(self) -> bool {
        matches!(self, Self::Typed | Self::Reset | Self::Complete { .. })
    }
}

/// The labels on screen and what has been typed so far.
#[derive(Debug, Clone)]
pub struct PickSession {
    labels: Vec<String>,
    typed: String,
}

impl PickSession {
    /// A session over `labels`, in label order.
    pub fn new(labels: Vec<String>) -> Self {
        Self {
            labels,
            typed: String::new(),
        }
    }

    /// What has been typed towards a label.
    pub fn typed(&self) -> &str {
        &self.typed
    }

    /// The labels, in label order.
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Handle one key press. `modifier` is the Ctrl / Shift state on
    /// this key (only used when it completes a label).
    pub fn on_key(&mut self, key: PickKey, modifier: PickModifier) -> PickStep {
        let (os, qwerty) = match key {
            PickKey::Esc => return PickStep::Cancel,
            PickKey::Backspace => {
                self.typed.pop();
                return PickStep::Erased;
            }
            PickKey::Char { os, qwerty } => (os, qwerty),
        };
        // The QWERTY character of the same physical key is accepted too,
        // for alphabets that fell back to QWERTY on keys the layout can't
        // render, but only when the OS character isn't used by any label,
        // so a mistyped key on Dvorak resets instead of silently matching
        // its QWERTY twin.
        let in_labels = |c: char| self.labels.iter().any(|l| l.contains(c));
        let ch = match os {
            Some(c) if in_labels(c) => Some(c),
            _ => qwerty.filter(|c| in_labels(*c)).or(os),
        };
        // Keys outside the alphabet are ignored, except letters, which
        // reset the prefix. So a stray `,` mid-label doesn't throw away
        // what was typed.
        let Some(ch) = ch.filter(|c| in_labels(*c) || c.is_alphabetic()) else {
            return PickStep::Unchanged;
        };
        self.typed.push(ch);
        if let Some(index) = self.labels.iter().position(|l| *l == self.typed) {
            return PickStep::Complete { index, modifier };
        }
        if self.labels.iter().any(|l| l.starts_with(&self.typed)) {
            PickStep::Typed
        } else {
            self.typed.clear();
            PickStep::Reset
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(labels: &[&str]) -> PickSession {
        PickSession::new(labels.iter().map(|s| s.to_string()).collect())
    }

    /// A key whose character is the same on both layouts.
    fn key(c: char) -> PickKey {
        PickKey::Char {
            os: Some(c),
            qwerty: Some(c),
        }
    }

    fn none() -> PickModifier {
        PickModifier::None
    }

    #[test]
    fn a_single_char_label_completes() {
        let mut s = session(&["a", "s", "d"]);
        assert_eq!(
            s.on_key(key('s'), none()),
            PickStep::Complete {
                index: 1,
                modifier: PickModifier::None
            }
        );
    }

    #[test]
    fn a_two_char_label_completes_on_the_second_key() {
        let mut s = session(&["aa", "as", "sa"]);
        assert_eq!(s.on_key(key('a'), none()), PickStep::Typed);
        assert_eq!(s.typed(), "a");
        assert_eq!(
            s.on_key(key('s'), PickModifier::Shift),
            PickStep::Complete {
                index: 1,
                modifier: PickModifier::Shift
            }
        );
    }

    #[test]
    fn the_modifier_comes_from_the_completing_key_only() {
        let mut s = session(&["aa", "as"]);
        assert_eq!(s.on_key(key('a'), PickModifier::Ctrl), PickStep::Typed);
        assert_eq!(
            s.on_key(key('s'), none()),
            PickStep::Complete {
                index: 1,
                modifier: PickModifier::None
            }
        );
    }

    #[test]
    fn a_wrong_letter_resets_the_prefix() {
        let mut s = session(&["aa", "as"]);
        s.on_key(key('a'), none());
        // `d` is a letter in no label.
        assert_eq!(s.on_key(key('d'), none()), PickStep::Reset);
        assert_eq!(s.typed(), "");
    }

    #[test]
    fn a_label_char_that_breaks_the_prefix_resets() {
        let mut s = session(&["aa", "sd"]);
        s.on_key(key('a'), none());
        // `s` is in the labels, but "as" prefixes nothing.
        assert_eq!(s.on_key(key('s'), none()), PickStep::Reset);
        assert_eq!(s.typed(), "");
        // Reset throws the char away too: `d` alone prefixes nothing.
        assert_eq!(s.on_key(key('d'), none()), PickStep::Reset);
    }

    #[test]
    fn a_stray_non_letter_is_ignored() {
        let mut s = session(&["aa", "as"]);
        s.on_key(key('a'), none());
        assert_eq!(s.on_key(key(','), none()), PickStep::Unchanged);
        assert_eq!(s.typed(), "a");
    }

    #[test]
    fn a_label_digit_types() {
        let mut s = session(&["1a", "2a"]);
        assert_eq!(s.on_key(key('2'), none()), PickStep::Typed);
    }

    #[test]
    fn keys_without_a_character_are_ignored() {
        let mut s = session(&["aa"]);
        let shift = PickKey::Char {
            os: None,
            qwerty: None,
        };
        assert_eq!(s.on_key(shift, none()), PickStep::Unchanged);
    }

    #[test]
    fn backspace_erases_and_counts_even_when_empty() {
        let mut s = session(&["aa", "as"]);
        assert_eq!(s.on_key(PickKey::Backspace, none()), PickStep::Erased);
        s.on_key(key('a'), none());
        assert_eq!(s.on_key(PickKey::Backspace, none()), PickStep::Erased);
        assert_eq!(s.typed(), "");
    }

    #[test]
    fn esc_cancels() {
        let mut s = session(&["a"]);
        assert_eq!(s.on_key(PickKey::Esc, none()), PickStep::Cancel);
    }

    #[test]
    fn the_os_char_wins_when_a_label_uses_it() {
        // Dvorak key that types `o` where QWERTY has `s`; labels use both.
        let mut s = session(&["o", "s"]);
        let k = PickKey::Char {
            os: Some('o'),
            qwerty: Some('s'),
        };
        assert_eq!(
            s.on_key(k, none()),
            PickStep::Complete {
                index: 0,
                modifier: PickModifier::None
            }
        );
    }

    #[test]
    fn the_qwerty_twin_is_used_when_no_label_has_the_os_char() {
        // A Cyrillic layout: the key types `ф`, which no label uses; its
        // QWERTY twin `a` is.
        let mut s = session(&["a", "s"]);
        let k = PickKey::Char {
            os: Some('ф'),
            qwerty: Some('a'),
        };
        assert_eq!(
            s.on_key(k, none()),
            PickStep::Complete {
                index: 0,
                modifier: PickModifier::None
            }
        );
    }

    #[test]
    fn an_os_letter_in_no_label_without_a_usable_twin_resets() {
        // Dvorak `e` sits on QWERTY `d`; neither is in a label, and the
        // OS char is a letter, so the prefix resets.
        let mut s = session(&["aa", "as"]);
        s.on_key(key('a'), none());
        let k = PickKey::Char {
            os: Some('e'),
            qwerty: Some('d'),
        };
        assert_eq!(s.on_key(k, none()), PickStep::Reset);
    }

    #[test]
    fn a_key_with_only_a_qwerty_char_can_match() {
        let mut s = session(&["a"]);
        let k = PickKey::Char {
            os: None,
            qwerty: Some('a'),
        };
        assert!(matches!(s.on_key(k, none()), PickStep::Complete { .. }));
    }

    #[test]
    fn the_first_equal_label_wins() {
        let mut s = session(&["a", "a"]);
        assert_eq!(
            s.on_key(key('a'), none()),
            PickStep::Complete {
                index: 0,
                modifier: PickModifier::None
            }
        );
    }

    #[test]
    fn typed_a_char_matches_the_old_key_count() {
        assert!(PickStep::Typed.typed_a_char());
        assert!(PickStep::Reset.typed_a_char());
        assert!(PickStep::Complete {
            index: 0,
            modifier: PickModifier::None
        }
        .typed_a_char());
        assert!(!PickStep::Unchanged.typed_a_char());
        assert!(!PickStep::Erased.typed_a_char());
        assert!(!PickStep::Cancel.typed_a_char());
    }
}
