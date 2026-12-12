//! What the pick overlay draws, and the modifier the user held to
//! choose what happens to the picked element.

use crate::action::Action;
use crate::model::{Bounds, Element};

/// One pickable thing on screen. The renderer treats `bounds` as a
/// screen-space anchor and places the label badge at the top-left of that
/// rect (subject to collision-resolution shifting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    /// Anchor rectangle in screen coordinates (the badge appears at its
    /// top-left). For elements this is the element's bounding rect; for
    /// windows it's the window's frame rect.
    pub bounds: Bounds,
    /// Lowercase home-row label produced by [`crate::HintEngine`]. This is
    /// what the user types to select.
    pub label: String,
    /// Optional non-matchable text drawn in a secondary pill beside the
    /// badge. Used by the window picker to show window titles so the user
    /// can disambiguate two windows whose badges would otherwise be at
    /// the same pixel.
    pub extra: Option<String>,
}

/// One hint per element, pairing each with the label at the same
/// index. Extra elements (more elements than labels) get no hint.
pub fn element_hints(elements: &[Element], labels: &[String]) -> Vec<Hint> {
    elements
        .iter()
        .zip(labels)
        .map(|(el, label)| Hint {
            bounds: el.bounds,
            label: label.clone(),
            extra: None,
        })
        .collect()
}

/// Modifier key held at the moment the user pressed the final
/// hint-completing letter. Routed to the caller so it can pick the
/// right [`crate::Action`] variant (Invoke / RightClick / DoubleClick)
/// without the overlay itself needing to know what each modifier maps
/// to.
///
/// Only one modifier is reported per pick — Ctrl wins over Shift if
/// both happen to be held when the matching key fires, which keeps the
/// caller's match arm trivial and matches the typical "I held Ctrl
/// because I wanted a double-click" intent. Modifier state is sampled
/// *only* on the keystroke that completes the label; intermediate
/// prefix characters don't have to be modified, so the user can press
/// Ctrl just before the last letter and still get a double-click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickModifier {
    /// No modifier was held when the hint completed — perform the
    /// element's primary action via UIA invoke / mouse fallback.
    None,
    /// Control was held — caller should synthesize a double-click.
    Ctrl,
    /// Shift was held — caller should synthesize a right-click (context
    /// menu).
    Shift,
}

impl PickModifier {
    /// The modifier for Ctrl / Shift being held. Ctrl wins over Shift.
    pub fn from_held(ctrl: bool, shift: bool) -> Self {
        if ctrl {
            Self::Ctrl
        } else if shift {
            Self::Shift
        } else {
            Self::None
        }
    }

    /// What to do to a picked element: Ctrl double-clicks, Shift
    /// right-clicks (context menu), nothing invokes.
    pub fn element_action(self) -> Action {
        match self {
            Self::Ctrl => Action::DoubleClick,
            Self::Shift => Action::RightClick,
            Self::None => Action::Invoke,
        }
    }

    /// Telemetry's `modifier` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Shift => "shift",
            Self::None => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ElementId, Role};

    #[test]
    fn ctrl_wins_over_shift() {
        assert_eq!(PickModifier::from_held(true, true), PickModifier::Ctrl);
        assert_eq!(PickModifier::from_held(false, true), PickModifier::Shift);
        assert_eq!(PickModifier::from_held(false, false), PickModifier::None);
    }

    #[test]
    fn modifiers_choose_the_action() {
        assert_eq!(PickModifier::Ctrl.element_action(), Action::DoubleClick);
        assert_eq!(PickModifier::Shift.element_action(), Action::RightClick);
        assert_eq!(PickModifier::None.element_action(), Action::Invoke);
    }

    #[test]
    fn hints_pair_elements_with_labels_in_order() {
        let el = |x| Element {
            id: ElementId(0),
            role: Role::Button,
            name: None,
            bounds: Bounds {
                x,
                y: 0,
                width: 1,
                height: 1,
            },
        };
        let hints = element_hints(&[el(5), el(9)], &["a".into(), "s".into()]);
        assert_eq!(hints.len(), 2);
        assert_eq!((hints[0].bounds.x, hints[0].label.as_str()), (5, "a"));
        assert_eq!((hints[1].bounds.x, hints[1].label.as_str()), (9, "s"));
        assert!(hints.iter().all(|h| h.extra.is_none()));
    }
}
