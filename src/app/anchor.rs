//! Where the shortest labels radiate from, and which monitor
//! active-monitor scope searches.
//!
//! Moved out of the Windows backend so the rules are platform-free; the
//! backend only reads the window frame, cursor and monitors into a
//! [`PickContext`].

use crate::config::ScopeMode;
use crate::layout_order::{union_center, HintOrder};
use crate::model::{Bounds, Element};

use super::source::PickContext;

/// Pick the monitor [`ScopeMode::ActiveMonitor`] should target.
///
/// The focused window's monitor wins, so picking a window on another
/// screen (window picker, Alt+Tab, a click) moves the scope with it
/// even though the mouse stayed put. When the desktop shell has focus
/// (e.g. after Win+D) there is no meaningful focused window, so the
/// monitor under the cursor is used instead, as it is when the
/// foreground monitor can't be resolved at all.
pub fn resolve_active_monitor(
    fg_monitor: Option<Bounds>,
    fg_is_shell: bool,
    cursor_monitor: Option<Bounds>,
) -> Option<Bounds> {
    if fg_is_shell {
        return cursor_monitor;
    }
    fg_monitor.or(cursor_monitor)
}

/// Center of `b`, rounded the way the Win32 `RECT` version always was:
/// `(left + right) / 2`, truncating toward zero. (`Bounds::center`
/// rounds differently for negative coordinates, i.e. monitors left of
/// or above the primary one.)
fn rect_center(b: &Bounds) -> (i32, i32) {
    let mid = |lo: i32, len: i32| ((2 * lo as i64 + len as i64) / 2) as i32;
    (mid(b.x, b.width), mid(b.y, b.height))
}

/// `point` if it lies inside `rect` (right/bottom exclusive), else the
/// center of `rect`. Keeps cursor-ordered labels on the active monitor
/// when the pointer has been left on another screen.
fn anchor_in_or_center(point: (i32, i32), rect: &Bounds) -> (i32, i32) {
    let (x, y) = (point.0 as i64, point.1 as i64);
    let (left, top) = (rect.x as i64, rect.y as i64);
    let (right, bottom) = (left + rect.width as i64, top + rect.height as i64);
    if x >= left && x < right && y >= top && y < bottom {
        point
    } else {
        rect_center(rect)
    }
}

/// The point the element picker's shortest labels should radiate out
/// from. `None` for [`HintOrder::Reading`] (keep search order). Anything
/// the context couldn't capture falls back to the center of the
/// elements' combined bounding box.
pub fn hint_anchor(
    order: HintOrder,
    scope: ScopeMode,
    ctx: &PickContext,
    elements: &[Element],
) -> Option<(i32, i32)> {
    let resolved = match order {
        HintOrder::Reading => return None,
        HintOrder::Cursor => match (scope, ctx.active_monitor) {
            // The pointer may still be on another screen (e.g. after
            // the window picker moved focus); radiate from the active
            // monitor's center instead of its nearest edge.
            (ScopeMode::ActiveMonitor, Some(m)) => Some(
                ctx.cursor
                    .map_or_else(|| rect_center(&m), |p| anchor_in_or_center(p, &m)),
            ),
            _ => ctx.cursor,
        },
        HintOrder::Center => match scope {
            ScopeMode::ActiveWindow => ctx
                .target_frame
                .filter(|b| b.is_visible())
                .map(|b| b.center()),
            ScopeMode::ActiveMonitor => ctx.active_monitor.as_ref().map(rect_center),
            ScopeMode::AllWindows => None,
        },
    };
    resolved.or_else(|| union_center(elements))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::source::WindowRef;
    use crate::model::{ElementId, Role};

    /// Bounds from `RECT`-style edges, to keep the cases readable.
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Bounds {
        Bounds {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    fn primary() -> Bounds {
        rect(0, 0, 1920, 1080)
    }

    fn secondary() -> Bounds {
        rect(1920, 0, 3840, 1080)
    }

    fn el(x: i32, y: i32, w: i32, h: i32) -> Element {
        Element {
            id: ElementId(0),
            role: Role::Button,
            name: None,
            bounds: Bounds {
                x,
                y,
                width: w,
                height: h,
            },
        }
    }

    #[test]
    fn active_monitor_prefers_foreground_monitor() {
        assert_eq!(
            resolve_active_monitor(Some(secondary()), false, Some(primary())),
            Some(secondary())
        );
    }

    #[test]
    fn active_monitor_uses_cursor_when_shell_focused() {
        assert_eq!(
            resolve_active_monitor(Some(secondary()), true, Some(primary())),
            Some(primary())
        );
        assert_eq!(resolve_active_monitor(Some(secondary()), true, None), None);
    }

    #[test]
    fn active_monitor_uses_cursor_without_foreground() {
        assert_eq!(
            resolve_active_monitor(None, false, Some(primary())),
            Some(primary())
        );
    }

    #[test]
    fn active_monitor_none_when_nothing_resolves() {
        assert_eq!(resolve_active_monitor(None, false, None), None);
    }

    #[test]
    fn anchor_keeps_point_inside_rect() {
        assert_eq!(anchor_in_or_center((100, 200), &primary()), (100, 200));
        assert_eq!(anchor_in_or_center((0, 0), &primary()), (0, 0));
    }

    #[test]
    fn anchor_falls_back_to_center_outside_rect() {
        // Right/bottom edges are exclusive.
        assert_eq!(anchor_in_or_center((1920, 500), &primary()), (960, 540));
        assert_eq!(anchor_in_or_center((2500, 500), &primary()), (960, 540));
        assert_eq!(anchor_in_or_center((100, 200), &secondary()), (2880, 540));
        // A monitor left of the primary one.
        assert_eq!(
            anchor_in_or_center((-10, -10), &rect(-1920, 0, 0, 1080)),
            (-960, 540)
        );
    }

    #[test]
    fn anchor_left_and_top_edges_are_inclusive() {
        assert_eq!(anchor_in_or_center((1920, 0), &secondary()), (1920, 0));
    }

    #[test]
    fn rect_center_rounds_like_the_win32_rect_version() {
        // A monitor left of the primary: (left + right) / 2 truncates
        // toward zero, so (-1921 + 0) / 2 = -960, not -961.
        let left = rect(-1921, -3, 0, 0);
        assert_eq!(rect_center(&left), ((-1921) / 2, (-3) / 2));
    }

    fn ctx() -> PickContext {
        PickContext {
            target: Some(WindowRef(1)),
            target_frame: Some(rect(100, 100, 300, 300)),
            cursor: Some((2000, 50)),
            active_monitor: Some(primary()),
        }
    }

    #[test]
    fn reading_order_has_no_anchor() {
        let e = [el(0, 0, 10, 10)];
        for scope in [
            ScopeMode::ActiveWindow,
            ScopeMode::ActiveMonitor,
            ScopeMode::AllWindows,
        ] {
            assert_eq!(hint_anchor(HintOrder::Reading, scope, &ctx(), &e), None);
        }
    }

    #[test]
    fn center_of_the_window_in_active_window_scope() {
        let a = hint_anchor(HintOrder::Center, ScopeMode::ActiveWindow, &ctx(), &[]);
        assert_eq!(a, Some((200, 200)));
    }

    #[test]
    fn center_falls_back_to_the_elements_without_a_visible_frame() {
        let mut c = ctx();
        c.target_frame = Some(rect(5, 5, 5, 50));
        let e = [el(0, 0, 10, 10), el(90, 90, 10, 10)];
        let a = hint_anchor(HintOrder::Center, ScopeMode::ActiveWindow, &c, &e);
        assert_eq!(a, Some((50, 50)));
        c.target_frame = None;
        assert_eq!(
            hint_anchor(HintOrder::Center, ScopeMode::ActiveWindow, &c, &e),
            Some((50, 50))
        );
    }

    #[test]
    fn center_of_the_monitor_in_active_monitor_scope() {
        let a = hint_anchor(HintOrder::Center, ScopeMode::ActiveMonitor, &ctx(), &[]);
        assert_eq!(a, Some((960, 540)));
    }

    #[test]
    fn all_windows_centers_on_the_elements() {
        let e = [el(0, 0, 10, 10), el(90, 90, 10, 10)];
        let a = hint_anchor(HintOrder::Center, ScopeMode::AllWindows, &ctx(), &e);
        assert_eq!(a, Some((50, 50)));
    }

    #[test]
    fn cursor_order_uses_the_cursor() {
        let a = hint_anchor(HintOrder::Cursor, ScopeMode::ActiveWindow, &ctx(), &[]);
        assert_eq!(a, Some((2000, 50)));
    }

    #[test]
    fn cursor_on_another_monitor_snaps_to_the_active_monitor_center() {
        let a = hint_anchor(HintOrder::Cursor, ScopeMode::ActiveMonitor, &ctx(), &[]);
        assert_eq!(a, Some((960, 540)));
        let mut c = ctx();
        c.cursor = Some((10, 20));
        assert_eq!(
            hint_anchor(HintOrder::Cursor, ScopeMode::ActiveMonitor, &c, &[]),
            Some((10, 20))
        );
        c.cursor = None;
        assert_eq!(
            hint_anchor(HintOrder::Cursor, ScopeMode::ActiveMonitor, &c, &[]),
            Some((960, 540))
        );
    }

    #[test]
    fn no_cursor_falls_back_to_the_elements() {
        let mut c = ctx();
        c.cursor = None;
        let e = [el(0, 0, 10, 10)];
        assert_eq!(
            hint_anchor(HintOrder::Cursor, ScopeMode::ActiveWindow, &c, &e),
            Some((5, 5))
        );
        assert_eq!(
            hint_anchor(HintOrder::Cursor, ScopeMode::ActiveWindow, &c, &[]),
            None
        );
    }
}
