//! Rebindable keys: which key does what in a mode.
//!
//! Platform-free, so it is tested on Linux too. Scroll mode is the first
//! user; menu mode (roadmap step 7) is meant to reuse [`Keymap`] and
//! [`key_named`].
//!
//! Keys are stored as physical positions ([`PhysKey`]), which is what the
//! keyboard hook reports. Users name them by the **character the key types
//! in their layout** (owner decision, 2026-12-13): on Dvorak, `"j"` is the
//! key that types j, not the key where j sits on QWERTY. The layout is the
//! one hint labels use (the `layout` setting; `auto` follows Windows).
//! Anything shown to the user names keys the same way ([`key_label`]).
//!
//! Built-in defaults stay physical positions, so a Dvorak user keeps the
//! home-row `h j k l` cluster (shown to them as `d h t n`).

use std::fmt;

use crate::config::{KeyList, ScrollKeyNames};
use crate::input::Key;
use crate::keyboard::{Layout, PhysKey, Row};
use crate::scroll::Dir;

/// Keys bound to actions of type `A`. A key has at most one action; an
/// action may have several keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap<A> {
    bindings: Vec<(PhysKey, A)>,
}

impl<A: Copy + Eq> Keymap<A> {
    /// The action bound to `key`, if any.
    pub fn action_for(&self, key: Key) -> Option<A> {
        let Key::Phys(p) = key else { return None };
        self.bindings.iter().find(|(k, _)| *k == p).map(|(_, a)| *a)
    }

    /// The keys bound to `action`, in the order they were given.
    pub fn keys_for(&self, action: A) -> impl Iterator<Item = PhysKey> + '_ {
        self.bindings
            .iter()
            .filter(move |(_, a)| *a == action)
            .map(|(k, _)| *k)
    }
}

/// Why a key name couldn't be turned into a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyNameError {
    /// Not exactly one character (`"Tab"`, `""`, `"Shift+g"`).
    NotOneCharacter,
    /// The layout has no key that types this character.
    NotInLayout(char),
}

/// The key that types `name` (one character, any case) in `layout`.
pub fn key_named(name: &str, layout: &Layout) -> Result<PhysKey, KeyNameError> {
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(KeyNameError::NotOneCharacter);
    };
    layout.key_of(c).ok_or(KeyNameError::NotInLayout(c))
}

/// How to show `key` to the user: the character it types in `layout`,
/// else its QWERTY character, else `?`.
pub fn key_label(key: PhysKey, layout: &Layout) -> char {
    layout
        .char_at(key)
        .or_else(|| Layout::qwerty_ref().char_at(key))
        .unwrap_or('?')
}

// ---------------------------------------------------------------------------
// Scroll mode
// ---------------------------------------------------------------------------

/// The scroll mode actions a user can rebind (`[scroll.keys]`). Esc, Tab,
/// the arrows, `g g` / `G`, `1`–`9` and Ctrl+N / Ctrl+P stay fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum ScrollAction {
    Left,
    Down,
    Up,
    Right,
    HalfDown,
    HalfUp,
}

impl ScrollAction {
    /// Every action, in config order.
    pub const ALL: [ScrollAction; 6] = [
        Self::Left,
        Self::Down,
        Self::Up,
        Self::Right,
        Self::HalfDown,
        Self::HalfUp,
    ];

    /// The action's name in `[scroll.keys]`.
    pub fn config_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Down => "down",
            Self::Up => "up",
            Self::Right => "right",
            Self::HalfDown => "half_down",
            Self::HalfUp => "half_up",
        }
    }

    /// The scroll direction, for the four direction actions.
    pub fn dir(self) -> Option<Dir> {
        match self {
            Self::Left => Some(Dir::Left),
            Self::Down => Some(Dir::Down),
            Self::Up => Some(Dir::Up),
            Self::Right => Some(Dir::Right),
            Self::HalfDown | Self::HalfUp => None,
        }
    }

    /// The built-in key: the positions of QWERTY `h j k l d u`.
    pub fn default_key(self) -> PhysKey {
        match self {
            Self::Left => PhysKey::new(Row::Home, 5),
            Self::Down => PhysKey::new(Row::Home, 6),
            Self::Up => PhysKey::new(Row::Home, 7),
            Self::Right => PhysKey::new(Row::Home, 8),
            Self::HalfDown => PhysKey::new(Row::Home, 2),
            Self::HalfUp => PhysKey::new(Row::Top, 6),
        }
    }

    fn names(self, cfg: &ScrollKeyNames) -> Option<&KeyList> {
        match self {
            Self::Left => cfg.left.as_ref(),
            Self::Down => cfg.down.as_ref(),
            Self::Up => cfg.up.as_ref(),
            Self::Right => cfg.right.as_ref(),
            Self::HalfDown => cfg.half_down.as_ref(),
            Self::HalfUp => cfg.half_up.as_ref(),
        }
    }
}

/// The `g` key (`g g` top, `G` bottom), which isn't rebindable.
pub const SCROLL_KEY_G: PhysKey = PhysKey::new(Row::Home, 4);

/// `1`–`9` on the number row, which pick areas.
fn is_area_digit(key: PhysKey) -> bool {
    key.row == Row::Number && (0..=8).contains(&key.col)
}

/// Scroll mode's rebindable keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollKeymap(Keymap<ScrollAction>);

impl Default for ScrollKeymap {
    /// Today's keys: `h j k l`, `d` / `u` (physical positions).
    fn default() -> Self {
        Self(Keymap {
            bindings: ScrollAction::ALL
                .iter()
                .map(|a| (a.default_key(), *a))
                .collect(),
        })
    }
}

/// Why `[scroll.keys]` can't be used. Each names keys by the character
/// they type in the user's layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollKeysError {
    /// A name that isn't one character.
    BadName {
        /// The action it was given for.
        action: ScrollAction,
        /// The name as written.
        name: String,
    },
    /// A character the layout has no key for.
    NotInLayout {
        /// The action it was given for.
        action: ScrollAction,
        /// The character.
        ch: char,
    },
    /// An empty list.
    NoKeys {
        /// The action with no keys.
        action: ScrollAction,
    },
    /// A key scroll mode already uses for something fixed (`g`, `1`–`9`).
    Fixed {
        /// The action it was given for.
        action: ScrollAction,
        /// How the key is shown.
        key: char,
        /// What the key does instead.
        used_for: &'static str,
    },
    /// One key given to two actions.
    Clash {
        /// How the key is shown.
        key: char,
        /// The first action holding it.
        first: ScrollAction,
        /// Whether `first` holds it only by default.
        first_is_default: bool,
        /// The second action.
        second: ScrollAction,
        /// Whether `second` holds it only by default.
        second_is_default: bool,
    },
}

impl fmt::Display for ScrollKeysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadName { action, name } => write!(
                f,
                "[scroll.keys] {} = \"{name}\": a key is one character, like \"j\".",
                action.config_name()
            ),
            Self::NotInLayout { action, ch } => write!(
                f,
                "[scroll.keys] {} = \"{ch}\": your keyboard layout has no key that types {ch}.",
                action.config_name()
            ),
            Self::NoKeys { action } => write!(
                f,
                "[scroll.keys] {} is an empty list: give it at least one key.",
                action.config_name()
            ),
            Self::Fixed {
                action,
                key,
                used_for,
            } => write!(
                f,
                "[scroll.keys] {} = \"{key}\": {key} already {used_for} in scroll mode.",
                action.config_name()
            ),
            Self::Clash {
                key,
                first,
                first_is_default,
                second,
                second_is_default,
            } => {
                let side = |a: &ScrollAction, default: bool| {
                    if default {
                        format!("{} (its default)", a.config_name())
                    } else {
                        a.config_name().to_string()
                    }
                };
                write!(
                    f,
                    "[scroll.keys]: \"{key}\" is used by both {} and {}. ",
                    side(first, *first_is_default),
                    side(second, *second_is_default)
                )?;
                let to_move = if *second_is_default { second } else { first };
                write!(f, "Give {} another key.", to_move.config_name())
            }
        }
    }
}

impl std::error::Error for ScrollKeysError {}

impl ScrollKeymap {
    /// Build the keymap from `[scroll.keys]`, naming keys through `layout`.
    /// Actions left out keep their default key.
    pub fn from_config(cfg: &ScrollKeyNames, layout: &Layout) -> Result<Self, ScrollKeysError> {
        // (key, action, given in the config)
        let mut bindings: Vec<(PhysKey, ScrollAction, bool)> = Vec::new();
        for action in ScrollAction::ALL {
            let Some(list) = action.names(cfg) else {
                bindings.push((action.default_key(), action, false));
                continue;
            };
            let names = list.names();
            if names.is_empty() {
                return Err(ScrollKeysError::NoKeys { action });
            }
            for name in names {
                let key = key_named(name, layout).map_err(|e| match e {
                    KeyNameError::NotOneCharacter => ScrollKeysError::BadName {
                        action,
                        name: name.clone(),
                    },
                    KeyNameError::NotInLayout(ch) => ScrollKeysError::NotInLayout { action, ch },
                })?;
                let used_for = if key == SCROLL_KEY_G {
                    Some("goes to the top (g g) and bottom (G)")
                } else if is_area_digit(key) {
                    Some("picks an area")
                } else {
                    None
                };
                if let Some(used_for) = used_for {
                    return Err(ScrollKeysError::Fixed {
                        action,
                        key: key_label(key, layout),
                        used_for,
                    });
                }
                if !bindings.iter().any(|(k, a, _)| *k == key && *a == action) {
                    bindings.push((key, action, true));
                }
            }
        }
        for (i, (key, first, first_given)) in bindings.iter().enumerate() {
            if let Some((_, second, second_given)) =
                bindings[i + 1..].iter().find(|(k, _, _)| k == key)
            {
                return Err(ScrollKeysError::Clash {
                    key: key_label(*key, layout),
                    first: *first,
                    first_is_default: !first_given,
                    second: *second,
                    second_is_default: !second_given,
                });
            }
        }
        Ok(Self(Keymap {
            bindings: bindings.into_iter().map(|(k, a, _)| (k, a)).collect(),
        }))
    }

    /// The action bound to `key`, if any.
    pub fn action_for(&self, key: Key) -> Option<ScrollAction> {
        self.0.action_for(key)
    }

    /// The keys of `action`, shown through `layout`, joined by `/`.
    pub fn label(&self, action: ScrollAction, layout: &Layout) -> String {
        self.0
            .keys_for(action)
            .map(|k| key_label(k, layout).to_string())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// One line describing the keys, for the Settings tooltip:
    /// `h j k l scroll (…), d / u half a page`.
    pub fn describe(&self, layout: &Layout) -> String {
        let l = |a| self.label(a, layout);
        format!(
            "{} {} {} {} scroll (hold to glide, Shift for fast), {} / {} half a page",
            l(ScrollAction::Left),
            l(ScrollAction::Down),
            l(ScrollAction::Up),
            l(ScrollAction::Right),
            l(ScrollAction::HalfDown),
            l(ScrollAction::HalfUp),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(&str, &str)]) -> ScrollKeyNames {
        let mut cfg = ScrollKeyNames::default();
        for (action, key) in pairs {
            let v = Some(KeyList::One(key.to_string()));
            match *action {
                "left" => cfg.left = v,
                "down" => cfg.down = v,
                "up" => cfg.up = v,
                "right" => cfg.right = v,
                "half_down" => cfg.half_down = v,
                "half_up" => cfg.half_up = v,
                _ => unreachable!(),
            }
        }
        cfg
    }

    fn qwerty() -> Layout {
        Layout::qwerty()
    }

    fn at(layout: &Layout, c: char) -> Key {
        Key::Phys(layout.key_of(c).unwrap())
    }

    #[test]
    fn key_names_are_one_character_in_the_layout() {
        let q = qwerty();
        assert_eq!(key_named("j", &q), Ok(PhysKey::new(Row::Home, 6)));
        assert_eq!(key_named("J", &q), Ok(PhysKey::new(Row::Home, 6)));
        assert_eq!(key_named(";", &q), Ok(PhysKey::new(Row::Home, 9)));
        for bad in ["", "Tab", "Shift+g", "g g"] {
            assert_eq!(
                key_named(bad, &q),
                Err(KeyNameError::NotOneCharacter),
                "{bad}"
            );
        }
        assert_eq!(key_named("ß", &q), Err(KeyNameError::NotInLayout('ß')));
        // Dvorak: "j" is the key that types j there, not QWERTY's j.
        let d = Layout::dvorak();
        assert_eq!(key_named("j", &d), Ok(PhysKey::new(Row::Bottom, 2)));
    }

    #[test]
    fn an_empty_table_is_the_default_map() {
        for layout in [qwerty(), Layout::dvorak()] {
            let km = ScrollKeymap::from_config(&ScrollKeyNames::default(), &layout).unwrap();
            assert_eq!(km, ScrollKeymap::default());
        }
        let km = ScrollKeymap::default();
        let q = qwerty();
        for (c, a) in [
            ('h', ScrollAction::Left),
            ('j', ScrollAction::Down),
            ('k', ScrollAction::Up),
            ('l', ScrollAction::Right),
            ('d', ScrollAction::HalfDown),
            ('u', ScrollAction::HalfUp),
        ] {
            assert_eq!(km.action_for(at(&q, c)), Some(a), "{c}");
        }
        assert_eq!(km.action_for(at(&q, 'g')), None);
        assert_eq!(km.action_for(Key::Named(crate::input::NamedKey::Esc)), None);
    }

    #[test]
    fn defaults_are_shown_in_the_users_layout() {
        let km = ScrollKeymap::default();
        assert_eq!(
            km.describe(&qwerty()),
            "h j k l scroll (hold to glide, Shift for fast), d / u half a page"
        );
        assert_eq!(
            km.describe(&Layout::dvorak()),
            "d h t n scroll (hold to glide, Shift for fast), e / g half a page"
        );
    }

    #[test]
    fn yuio_with_half_up_moved() {
        let q = qwerty();
        let cfg = names(&[
            ("left", "y"),
            ("down", "u"),
            ("up", "i"),
            ("right", "o"),
            ("half_up", "p"),
        ]);
        let km = ScrollKeymap::from_config(&cfg, &q).unwrap();
        assert_eq!(km.action_for(at(&q, 'y')), Some(ScrollAction::Left));
        assert_eq!(km.action_for(at(&q, 'u')), Some(ScrollAction::Down));
        assert_eq!(km.action_for(at(&q, 'i')), Some(ScrollAction::Up));
        assert_eq!(km.action_for(at(&q, 'o')), Some(ScrollAction::Right));
        assert_eq!(km.action_for(at(&q, 'd')), Some(ScrollAction::HalfDown));
        assert_eq!(km.action_for(at(&q, 'p')), Some(ScrollAction::HalfUp));
        // The old keys are free.
        for c in ['h', 'j', 'k', 'l'] {
            assert_eq!(km.action_for(at(&q, c)), None, "{c}");
        }
        assert_eq!(
            km.describe(&q),
            "y u i o scroll (hold to glide, Shift for fast), d / p half a page"
        );
    }

    #[test]
    fn a_direction_on_the_default_half_up_key_clashes() {
        let q = qwerty();
        let cfg = names(&[("left", "y"), ("down", "u"), ("up", "i"), ("right", "o")]);
        let err = ScrollKeymap::from_config(&cfg, &q).unwrap_err();
        assert_eq!(
            err,
            ScrollKeysError::Clash {
                key: 'u',
                first: ScrollAction::Down,
                first_is_default: false,
                second: ScrollAction::HalfUp,
                second_is_default: true,
            }
        );
        assert_eq!(
            err.to_string(),
            "[scroll.keys]: \"u\" is used by both down and half_up (its default). \
             Give half_up another key."
        );
    }

    #[test]
    fn two_given_actions_on_one_key_clash() {
        let err = ScrollKeymap::from_config(&names(&[("left", "y"), ("right", "y")]), &qwerty())
            .unwrap_err();
        assert!(
            matches!(err, ScrollKeysError::Clash { key: 'y', .. }),
            "{err:?}"
        );
    }

    #[test]
    fn swapping_keys_is_fine() {
        let q = qwerty();
        let km = ScrollKeymap::from_config(&names(&[("down", "k"), ("up", "j")]), &q).unwrap();
        assert_eq!(km.action_for(at(&q, 'k')), Some(ScrollAction::Down));
        assert_eq!(km.action_for(at(&q, 'j')), Some(ScrollAction::Up));
    }

    #[test]
    fn fixed_keys_are_refused() {
        let q = qwerty();
        let err = ScrollKeymap::from_config(&names(&[("down", "g")]), &q).unwrap_err();
        assert!(
            matches!(err, ScrollKeysError::Fixed { key: 'g', .. }),
            "{err:?}"
        );
        let err = ScrollKeymap::from_config(&names(&[("down", "3")]), &q).unwrap_err();
        assert!(
            matches!(err, ScrollKeysError::Fixed { key: '3', .. }),
            "{err:?}"
        );
        // 0 doesn't pick an area, so it's free.
        assert!(ScrollKeymap::from_config(&names(&[("down", "0")]), &q).is_ok());
    }

    #[test]
    fn bad_names_and_empty_lists_are_refused() {
        let q = qwerty();
        let err = ScrollKeymap::from_config(&names(&[("left", "Tab")]), &q).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[scroll.keys] left = \"Tab\": a key is one character, like \"j\"."
        );
        let err = ScrollKeymap::from_config(&names(&[("left", "ß")]), &q).unwrap_err();
        assert!(matches!(err, ScrollKeysError::NotInLayout { ch: 'ß', .. }));
        let cfg = ScrollKeyNames {
            left: Some(KeyList::Many(vec![])),
            ..ScrollKeyNames::default()
        };
        let err = ScrollKeymap::from_config(&cfg, &q).unwrap_err();
        assert_eq!(
            err,
            ScrollKeysError::NoKeys {
                action: ScrollAction::Left
            }
        );
    }

    #[test]
    fn a_list_binds_every_key() {
        let q = qwerty();
        let cfg = ScrollKeyNames {
            down: Some(KeyList::Many(vec!["n".into(), "N".into(), "m".into()])),
            ..ScrollKeyNames::default()
        };
        let km = ScrollKeymap::from_config(&cfg, &q).unwrap();
        assert_eq!(km.action_for(at(&q, 'n')), Some(ScrollAction::Down));
        assert_eq!(km.action_for(at(&q, 'm')), Some(ScrollAction::Down));
        assert_eq!(km.action_for(at(&q, 'j')), None, "replaced, not added");
        assert_eq!(km.label(ScrollAction::Down, &q), "n/m");
    }

    #[test]
    fn the_same_config_follows_the_layout() {
        // "b" is a different physical key on QWERTY and Dvorak.
        let (q, d) = (qwerty(), Layout::dvorak());
        assert_ne!(q.key_of('b'), d.key_of('b'));
        let cfg = names(&[("down", "b")]);
        let on_q = ScrollKeymap::from_config(&cfg, &q).unwrap();
        let on_d = ScrollKeymap::from_config(&cfg, &d).unwrap();
        assert_eq!(on_q.action_for(at(&q, 'b')), Some(ScrollAction::Down));
        assert_eq!(on_d.action_for(at(&d, 'b')), Some(ScrollAction::Down));
        assert_eq!(on_d.label(ScrollAction::Down, &d), "b");
        // Dvorak's n sits where right's default key is, so it clashes there
        // but not on QWERTY.
        let cfg = names(&[("down", "n")]);
        assert!(ScrollKeymap::from_config(&cfg, &q).is_ok());
        let err = ScrollKeymap::from_config(&cfg, &d).unwrap_err();
        assert!(
            matches!(err, ScrollKeysError::Clash { key: 'n', .. }),
            "{err:?}"
        );
    }
}
