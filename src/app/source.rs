//! The contract a backend implements to take part in a pick, and the
//! neutral types it speaks.
//!
//! [`ElementSource`] replaces the old `Backend` trait. Its handles
//! travel inside a [`Snapshot`], so there is no ID table on the backend
//! for an element id to go stale against (issue #22).

use crate::action::Action;
use crate::config::ScopeMode;
use crate::model::Bounds;

use super::snapshot::{Chosen, Snapshot};

/// A top-level window, as the platform names it (an `HWND` on Windows).
/// Opaque to the core: only compared and passed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowRef(pub u64);

/// Where the user is, captured once when a pick starts, so the search
/// and the label order can't disagree if focus or the cursor moves
/// while the search runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PickContext {
    /// The window the pick is for (the foreground window). `None` when
    /// there was none.
    pub target: Option<WindowRef>,
    /// The target's visible frame, if it could be read. Anchors labels
    /// for [`HintOrder::Center`](crate::HintOrder::Center) in
    /// active-window scope.
    pub target_frame: Option<Bounds>,
    /// The cursor, in physical screen pixels, if it could be read.
    pub cursor: Option<(i32, i32)>,
    /// The monitor [`ScopeMode::ActiveMonitor`] targets (see
    /// [`resolve_active_monitor`](super::anchor::resolve_active_monitor)).
    /// `None` means no monitor constraint.
    pub active_monitor: Option<Bounds>,
}

/// What to search, and from where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchRequest {
    /// Which windows to search.
    pub scope: ScopeMode,
    /// Where the user was when the pick started.
    pub ctx: PickContext,
}

/// Whether [`ElementSource::perform`] should first check that the
/// element is still where its label was drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreCheck {
    /// Act without checking.
    Skip,
    /// Check first; report [`Outcome::Stale`] if the element is gone or
    /// has moved.
    Verify,
}

/// Why a checked element wasn't acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReason {
    /// The element no longer exists (or has no size).
    Gone,
    /// The element exists but is no longer where its label was drawn.
    Moved,
}

/// How an action was carried out. For [`Action::Invoke`] the first six
/// name the step of the invoke cascade that worked; their `Debug` names
/// are what telemetry records as `invoke_path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPath {
    /// The element's invoke pattern.
    Invoke,
    /// The toggle pattern (checkboxes, toggle buttons).
    Toggle,
    /// The selection-item pattern (tabs, radios, list items).
    SelectionItem,
    /// The expand pattern (combo boxes, tree expanders).
    ExpandCollapse,
    /// The legacy MSAA default action.
    LegacyDefaultAction,
    /// No pattern worked; a synthesized mouse click did.
    MouseFallback,
    /// Synthesized pointer input (click, right-click, double-click).
    Pointer,
    /// Keyboard focus moved to the element.
    Focus,
    /// Text typed into the element.
    Typed,
    /// The element's container scrolled.
    Scrolled,
}

impl ActionPath {
    /// True for the steps of the invoke cascade (what telemetry's
    /// `invoke_path` records).
    pub fn is_invoke_cascade(self) -> bool {
        matches!(
            self,
            Self::Invoke
                | Self::Toggle
                | Self::SelectionItem
                | Self::ExpandCollapse
                | Self::LegacyDefaultAction
                | Self::MouseFallback
        )
    }
}

/// What [`ElementSource::perform`] did.
///
/// Plain data (`Clone`, `PartialEq`) so it can travel in the pick
/// machine's events and be compared in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The action ran.
    Done(ActionPath),
    /// [`PreCheck::Verify`] found the element gone or moved; nothing was
    /// done.
    Stale(StaleReason),
    /// The action failed. Holds the error with its causes, one line
    /// (see [`Outcome::failed`]).
    Failed(String),
}

impl Outcome {
    /// A failure, keeping the error's whole cause chain as text.
    pub fn failed(error: &anyhow::Error) -> Self {
        Self::Failed(format!("{error:#}"))
    }

    /// True when the action ran.
    pub fn is_done(&self) -> bool {
        matches!(self, Self::Done(_))
    }
}

/// A provider of pickable elements: searches, and acts on what a search
/// found.
///
/// The Windows backend implements it over UI Automation; tests use a
/// fake. Each search returns a fresh [`Snapshot`] that owns its handles,
/// and [`Self::perform`] only accepts an element chosen from one.
pub trait ElementSource {
    /// The backend's handle table for one snapshot. Sent to whichever
    /// thread performs the action, so it must be `Send`.
    type Handle: Send + 'static;

    /// Search for elements. An empty snapshot is not an error.
    fn search(&mut self, req: &SearchRequest) -> anyhow::Result<Snapshot<Self::Handle>>;

    /// Carry out `action` on the chosen element.
    fn perform(&self, chosen: &Chosen<Self::Handle>, action: &Action, check: PreCheck) -> Outcome;
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;
    use crate::app::snapshot::{id_for_slot, slot_of};
    use crate::model::{Element, Role};

    /// A fake source: each window has named buttons; a search returns
    /// them with a fresh handle table; perform records which name it
    /// reached.
    struct Fake {
        windows: HashMap<WindowRef, Vec<(&'static str, Bounds)>>,
        performed: RefCell<Vec<(&'static str, Action)>>,
    }

    impl ElementSource for Fake {
        type Handle = Vec<&'static str>;

        fn search(&mut self, req: &SearchRequest) -> anyhow::Result<Snapshot<Self::Handle>> {
            let found = req
                .ctx
                .target
                .and_then(|w| self.windows.get(&w))
                .cloned()
                .unwrap_or_default();
            let elements = found
                .iter()
                .enumerate()
                .map(|(slot, (_, bounds))| Element {
                    id: id_for_slot(slot),
                    role: Role::Button,
                    name: None,
                    bounds: *bounds,
                })
                .collect();
            let names = found.iter().map(|(n, _)| *n).collect();
            Ok(Snapshot::new(elements, names, false))
        }

        fn perform(&self, chosen: &Chosen<Self::Handle>, action: &Action, _: PreCheck) -> Outcome {
            let name = chosen.handle()[slot_of(chosen.element().id)];
            self.performed.borrow_mut().push((name, action.clone()));
            Outcome::Done(ActionPath::Invoke)
        }
    }

    fn b(x: i32) -> Bounds {
        Bounds {
            x,
            y: 0,
            width: 10,
            height: 10,
        }
    }

    fn req(window: u64) -> SearchRequest {
        SearchRequest {
            scope: ScopeMode::ActiveWindow,
            ctx: PickContext {
                target: Some(WindowRef(window)),
                ..PickContext::default()
            },
        }
    }

    #[test]
    fn an_older_snapshot_still_acts_on_its_own_window() {
        // Issue #22: a later search must not change what an earlier
        // snapshot's elements refer to.
        let mut fake = Fake {
            windows: HashMap::from([
                (WindowRef(1), vec![("a-ok", b(0)), ("a-cancel", b(20))]),
                (WindowRef(2), vec![("b-delete", b(0)), ("b-keep", b(20))]),
            ]),
            performed: RefCell::new(Vec::new()),
        };
        let first = fake.search(&req(1)).unwrap();
        let _second = fake.search(&req(2)).unwrap();
        let chosen = first.choose(0).unwrap();
        assert!(fake
            .perform(&chosen, &Action::Invoke, PreCheck::Skip)
            .is_done());
        assert_eq!(fake.performed.borrow()[0].0, "a-ok");
    }

    #[test]
    fn a_failure_keeps_the_cause_chain() {
        let e = anyhow::anyhow!("no pattern").context("invoking element failed");
        assert_eq!(
            Outcome::failed(&e),
            Outcome::Failed("invoking element failed: no pattern".into())
        );
        assert!(!Outcome::failed(&e).is_done());
    }

    #[test]
    fn invoke_cascade_paths_are_flagged() {
        assert!(ActionPath::Invoke.is_invoke_cascade());
        assert!(ActionPath::MouseFallback.is_invoke_cascade());
        assert!(!ActionPath::Pointer.is_invoke_cascade());
        assert!(!ActionPath::Focus.is_invoke_cascade());
    }

    #[test]
    fn invoke_path_names_match_the_telemetry_values() {
        // Telemetry records `invoke_path` with `Debug`; these strings
        // are in the schema and must not change.
        let names: Vec<String> = [
            ActionPath::Invoke,
            ActionPath::Toggle,
            ActionPath::SelectionItem,
            ActionPath::ExpandCollapse,
            ActionPath::LegacyDefaultAction,
            ActionPath::MouseFallback,
        ]
        .iter()
        .map(|p| format!("{p:?}"))
        .collect();
        assert_eq!(
            names,
            [
                "Invoke",
                "Toggle",
                "SelectionItem",
                "ExpandCollapse",
                "LegacyDefaultAction",
                "MouseFallback"
            ]
        );
    }
}
