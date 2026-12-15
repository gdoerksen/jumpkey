//! The contract a backend implements to take part in a pick, and the
//! neutral types it speaks.
//!
//! [`ElementSource`] replaces the old `Backend` trait. Its handles
//! travel inside a [`Snapshot`], so there is no ID table on the backend
//! for an element id to go stale against (issue #22).

use crate::action::Action;
use crate::config::ScopeMode;
use crate::model::Bounds;

use super::snapshot::{Chosen, SlotTable, Snapshot};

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
    /// Search again rather than serve a cached result: a re-search after
    /// the picked element was gone or had moved, where the cache would
    /// hand back the same stale elements.
    pub fresh: bool,
    /// Look for a menu open in the target's app first, and label only
    /// that menu if there is one (roadmap step 7b, the experimental
    /// `label_only_menu` setting). See [`super::menu`].
    pub menus: bool,
    /// When a pick opens a submenu, label the submenu (`[menus]
    /// auto_reshow`). Only with [`Self::menus`].
    pub follow_submenus: bool,
    /// A search that follows a step through the menus: wait until the
    /// open menu is no longer [`MenuWait::from`], then label it (see
    /// [`super::menu::search_for_pick`]). `None` for a pick's own search.
    pub menu_wait: Option<MenuWait>,
}

/// Identifies an open menu by what is on screen: its items' bounds. Two
/// searches of the same open menu give the same value; its submenu, or
/// the menu it came from, a different one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MenuSig(pub u64);

/// A step through the menus a search waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuWait {
    /// The menu whose labels showed before the step (`None`: they were
    /// not on a menu, as when a menu-bar item was picked). The search
    /// waits for the open menu to be another one.
    pub from: Option<MenuSig>,
    /// Close the innermost menu first (Backspace with nothing typed):
    /// see [`ElementSource::close_menu_level`].
    pub close_level: bool,
    /// Set when it isn't known that a menu will open: a menu item
    /// outside any menu (a menu-bar item) was invoked, and VS Code's
    /// report no submenu. The search waits a shorter while
    /// ([`MenuTiming::tentative_cap`](super::menu::MenuTiming)), and if
    /// no menu opens it finds nothing, so the pick ends as this action.
    pub tentative: Option<ActionPath>,
}

/// What [`ElementSource::perform`] checks before acting: that the
/// element still exists and, optionally, is still where its label was
/// drawn (issue #22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreCheck {
    /// Act without checking.
    Skip,
    /// Report [`Outcome::Stale`] if the element is gone. A moved element
    /// is the same element, so it is acted on (and the move recorded):
    /// labels from a search done for this pick were drawn where the
    /// elements were, so the user picked the element, not the spot.
    Exists,
    /// Report [`Outcome::Stale`] if the element is gone or has moved.
    /// For labels from the cache, which may have been drawn where the
    /// element used to be, over something else.
    InPlace,
}

impl PreCheck {
    /// The check for labels from a search the cache served
    /// (`from_cache`) or that ran for this pick.
    pub fn for_labels(from_cache: bool) -> Self {
        if from_cache {
            Self::InPlace
        } else {
            Self::Exists
        }
    }
}

/// How far, in pixels at 100 % scaling, an edge may move before the
/// element counts as moved.
pub const MOVE_TOLERANCE_PX: i32 = 4;

/// [`MOVE_TOLERANCE_PX`] for a monitor at `dpi` (96 = 100 %; 0 = unknown,
/// taken as 96).
pub fn move_tolerance(dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { i64::from(dpi) };
    ((i64::from(MOVE_TOLERANCE_PX) * dpi + 48) / 96) as i32
}

/// Whether an element whose label was drawn from `drawn` is still
/// there, given where it is `now` (`None`: it no longer exists). Each
/// edge may be off by `tolerance` pixels.
pub fn still_there(drawn: Bounds, now: Option<Bounds>, tolerance: i32) -> Result<(), StaleReason> {
    let Some(now) = now else {
        return Err(StaleReason::Gone);
    };
    if now.width <= 0 || now.height <= 0 {
        return Err(StaleReason::Gone);
    }
    let edges = |b: Bounds| {
        let (l, t) = (i64::from(b.x), i64::from(b.y));
        [l, t, l + i64::from(b.width), t + i64::from(b.height)]
    };
    let moved = edges(drawn)
        .into_iter()
        .zip(edges(now))
        .any(|(a, b)| (a - b).abs() > i64::from(tolerance));
    if moved {
        Err(StaleReason::Moved)
    } else {
        Ok(())
    }
}

/// Why a checked element wasn't acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReason {
    /// The element no longer exists (or has no size).
    Gone,
    /// The element exists but is no longer where its label was drawn.
    Moved,
}

impl StaleReason {
    /// Telemetry `precheck` value when the element wasn't acted on
    /// (a moved element that was acted on records `moved_acted`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gone => "gone",
            Self::Moved => "moved",
        }
    }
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
    /// A menu item with a submenu: the submenu was opened (expanded)
    /// rather than the item invoked. The pick goes on into the submenu
    /// when [`SearchRequest::follow_submenus`] is set.
    Submenu,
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
                | Self::Submenu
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
    /// The [`PreCheck`] found the element gone (or moved); nothing was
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
    type Handle: SlotTable + Default + Send + 'static;

    /// Search for elements. An empty snapshot is not an error.
    fn search(&mut self, req: &SearchRequest) -> anyhow::Result<Snapshot<Self::Handle>>;

    /// Carry out `action` on the chosen element.
    fn perform(&self, chosen: &Chosen<Self::Handle>, action: &Action, check: PreCheck) -> Outcome;

    /// Look for a menu open in the app of `ctx.target` in its own popup
    /// window, and if there is one, its items (never from the cache: a
    /// menu's items exist only while it is open). Asked before the
    /// search, so it must be cheap when no menu is open. Backends
    /// without menu support keep the default, which finds none.
    fn find_open_menu(&mut self, ctx: &PickContext) -> anyhow::Result<MenuProbe<Self::Handle>> {
        let _ = ctx;
        Ok(MenuProbe::None)
    }

    /// The items of a menu drawn inside the target's window (VS Code's),
    /// if one is open. Asked when [`Self::find_open_menu`] found no popup
    /// menu, before the search, so it too must be cheap when no menu is
    /// open (the Windows backend keeps track of the focus in the
    /// background to answer that without asking the app).
    fn find_in_window_menu(
        &mut self,
        ctx: &PickContext,
    ) -> anyhow::Result<Option<Snapshot<Self::Handle>>> {
        let _ = ctx;
        Ok(None)
    }

    /// Close the innermost open menu of `ctx.target`'s app (a submenu,
    /// or the menu itself when it has none open), the way the user would
    /// with Esc. Returns before the menu has closed; the search that
    /// follows waits for it. The default does nothing.
    fn close_menu_level(&mut self, ctx: &PickContext) -> anyhow::Result<()> {
        let _ = ctx;
        Ok(())
    }
}

/// Where an open menu was found (telemetry `menu_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    /// Its own top-level popup window: Win32 (`#32768`), Chromium,
    /// XAML and WinUI menus.
    Popup,
    /// Drawn inside the app's window, reached from the focused element
    /// (VS Code's menus).
    InWindow,
}

impl MenuKind {
    /// Whitelist-friendly telemetry string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Popup => "popup",
            Self::InWindow => "in_window",
        }
    }
}

/// What [`ElementSource::find_open_menu`] found.
#[derive(Debug)]
pub enum MenuProbe<H> {
    /// No menu is open.
    None,
    /// A menu is open, but its items couldn't be read yet (a Win32 menu
    /// the first time it opens can take a moment to fill in). Worth
    /// asking again shortly.
    Empty,
    /// An open menu and its items; the snapshot is tagged with `kind`
    /// (see [`Snapshot::menu`]).
    Found(Snapshot<H>),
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
            fresh: false,
            menus: false,
            follow_submenus: false,
            menu_wait: None,
        }
    }

    fn at(x: i32, y: i32, width: i32, height: i32) -> Bounds {
        Bounds {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn still_there_allows_the_tolerance_on_every_edge() {
        let drawn = at(100, 200, 50, 20);
        assert_eq!(still_there(drawn, Some(drawn), 4), Ok(()));
        assert_eq!(still_there(drawn, Some(at(104, 196, 50, 20)), 4), Ok(()));
        // Grown by 4 on the right and bottom: within.
        assert_eq!(still_there(drawn, Some(at(100, 200, 54, 24)), 4), Ok(()));
        for moved in [
            at(105, 200, 50, 20),
            at(100, 195, 50, 20),
            at(100, 200, 55, 20),
            at(100, 200, 50, 25),
            at(460, 200, 50, 20),
        ] {
            assert_eq!(
                still_there(drawn, Some(moved), 4),
                Err(StaleReason::Moved),
                "{moved:?}"
            );
        }
    }

    #[test]
    fn still_there_calls_a_missing_or_empty_element_gone() {
        let drawn = at(0, 0, 10, 10);
        assert_eq!(still_there(drawn, None, 4), Err(StaleReason::Gone));
        assert_eq!(
            still_there(drawn, Some(at(0, 0, 0, 10)), 4),
            Err(StaleReason::Gone)
        );
        assert_eq!(
            still_there(drawn, Some(at(0, 0, 10, 0)), 4),
            Err(StaleReason::Gone)
        );
    }

    #[test]
    fn still_there_handles_far_off_coordinates() {
        let drawn = at(i32::MAX - 10, i32::MIN, 10, 10);
        assert_eq!(still_there(drawn, Some(drawn), 0), Ok(()));
        assert_eq!(
            still_there(drawn, Some(at(i32::MIN, i32::MIN, 10, 10)), 4),
            Err(StaleReason::Moved)
        );
    }

    #[test]
    fn the_tolerance_scales_with_dpi() {
        assert_eq!(move_tolerance(96), 4);
        assert_eq!(move_tolerance(0), 4);
        assert_eq!(move_tolerance(120), 5);
        assert_eq!(move_tolerance(144), 6);
        assert_eq!(move_tolerance(192), 8);
    }

    #[test]
    fn cached_labels_check_the_position_and_fresh_ones_only_existence() {
        assert_eq!(PreCheck::for_labels(true), PreCheck::InPlace);
        assert_eq!(PreCheck::for_labels(false), PreCheck::Exists);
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
