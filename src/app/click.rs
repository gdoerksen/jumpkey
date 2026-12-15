//! A synthesized click as a list of pointer steps (roadmap step 7b; issues
//! #46 and #51).
//!
//! Every click jumpkey makes with the mouse goes through one plan: jump
//! to the element's centre (never glide), press and release, and for most
//! clicks jump back to where the pointer was. Putting the pointer back
//! keeps it from hovering over what was clicked: tooltips, hover cards,
//! and menus, which highlight the item under the pointer and could open a
//! submenu on hover between menu levels.
//!
//! A right-click leaves the pointer where it clicked: the context menu
//! opens at the pointer, and some apps read the pointer when they place
//! it, after the click has been delivered.
//!
//! All steps are sent as one batch, so the app sees the press and the
//! move back in order. The moves are absolute positions on the virtual
//! desktop, in the 0..=65535 units `SendInput` expects.

use crate::model::Bounds;

/// Which mouse button a click uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickButton {
    /// The primary button.
    Left,
    /// The secondary button: opens context menus.
    Right,
}

/// One step of a synthesized click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerStep {
    /// Jump to this absolute position (0..=65535 on each axis of the
    /// virtual desktop).
    MoveTo {
        /// Across the desktop.
        x: i32,
        /// Down the desktop.
        y: i32,
    },
    /// Press the button.
    Down(ClickButton),
    /// Release the button.
    Up(ClickButton),
}

/// Whether a click puts the pointer back where it was. Everything but a
/// right-click does.
pub fn restores_pointer(button: ClickButton) -> bool {
    button != ClickButton::Right
}

/// The steps for `count` clicks of `button` at the centre of `target`.
///
/// `pointer` is where the pointer is now (`None` if it couldn't be read:
/// then it isn't put back). `desktop` is the virtual desktop, in the same
/// physical pixels as `target`.
pub fn plan(
    target: Bounds,
    button: ClickButton,
    count: u8,
    pointer: Option<(i32, i32)>,
    desktop: Bounds,
) -> Vec<PointerStep> {
    let mut steps = Vec::with_capacity(2 + 2 * count as usize);
    let (x, y) = target.center();
    steps.push(absolute(x, y, desktop));
    for _ in 0..count {
        steps.push(PointerStep::Down(button));
        steps.push(PointerStep::Up(button));
    }
    if let Some((px, py)) = pointer.filter(|_| restores_pointer(button)) {
        steps.push(absolute(px, py, desktop));
    }
    steps
}

/// A pixel on the virtual desktop as `SendInput`'s absolute units.
///
/// Windows turns a unit `n` back into the pixel `n * size / 65536`,
/// rounded down, from the desktop's left or top edge. Rounding the units
/// up makes that land on exactly the pixel asked for. Points off the
/// desktop are clamped to its edge.
pub fn absolute(x: i32, y: i32, desktop: Bounds) -> PointerStep {
    PointerStep::MoveTo {
        x: axis(x - desktop.x, desktop.width),
        y: axis(y - desktop.y, desktop.height),
    }
}

fn axis(offset: i32, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    let offset = i64::from(offset.clamp(0, size - 1));
    let size = i64::from(size);
    // Ceiling of offset * 65536 / size.
    let units = (offset * 65536 + size - 1) / size;
    units.min(65535) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: i32, y: i32, width: i32, height: i32) -> Bounds {
        Bounds {
            x,
            y,
            width,
            height,
        }
    }

    /// What Windows does with an absolute unit (the inverse being tested).
    fn pixel(units: i32, origin: i32, size: i32) -> i32 {
        origin + ((i64::from(units) * i64::from(size)) >> 16) as i32
    }

    #[test]
    fn every_pixel_of_a_desktop_round_trips() {
        // Odd sizes, a desktop left of and above the primary monitor, and
        // one wider than 65536 / 2.
        for desk in [
            b(0, 0, 1920, 1080),
            b(-2560, -360, 6400, 1800),
            b(0, 0, 1366, 767),
            b(-1, 0, 40_000, 3),
        ] {
            for x in desk.x..desk.x + desk.width {
                let PointerStep::MoveTo { x: ux, .. } = absolute(x, desk.y, desk) else {
                    unreachable!()
                };
                assert!((0..=65535).contains(&ux));
                assert_eq!(pixel(ux, desk.x, desk.width), x, "{desk:?} x={x}");
            }
            for y in desk.y..desk.y + desk.height {
                let PointerStep::MoveTo { y: uy, .. } = absolute(desk.x, y, desk) else {
                    unreachable!()
                };
                assert_eq!(pixel(uy, desk.y, desk.height), y, "{desk:?} y={y}");
            }
        }
    }

    #[test]
    fn points_off_the_desktop_land_on_its_edge() {
        let desk = b(0, 0, 1920, 1080);
        assert_eq!(
            absolute(-50, 5000, desk),
            PointerStep::MoveTo {
                x: 0,
                y: absolute(0, 1079, desk).y()
            }
        );
        assert_eq!(
            absolute(0, 0, b(0, 0, 0, 0)),
            PointerStep::MoveTo { x: 0, y: 0 }
        );
    }

    impl PointerStep {
        fn y(self) -> i32 {
            match self {
                PointerStep::MoveTo { y, .. } => y,
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn a_double_click_jumps_there_clicks_twice_and_jumps_back() {
        let desk = b(0, 0, 1920, 1080);
        let steps = plan(
            b(100, 200, 50, 20),
            ClickButton::Left,
            2,
            Some((900, 800)),
            desk,
        );
        use ClickButton::Left;
        use PointerStep::*;
        assert_eq!(
            steps,
            vec![
                absolute(125, 210, desk),
                Down(Left),
                Up(Left),
                Down(Left),
                Up(Left),
                absolute(900, 800, desk),
            ]
        );
    }

    #[test]
    fn a_right_click_leaves_the_pointer_on_the_element() {
        let desk = b(0, 0, 1920, 1080);
        let steps = plan(
            b(100, 200, 50, 20),
            ClickButton::Right,
            1,
            Some((900, 800)),
            desk,
        );
        assert_eq!(
            steps,
            vec![
                absolute(125, 210, desk),
                PointerStep::Down(ClickButton::Right),
                PointerStep::Up(ClickButton::Right),
            ]
        );
        assert!(!restores_pointer(ClickButton::Right));
        assert!(restores_pointer(ClickButton::Left));
    }

    #[test]
    fn a_pointer_that_cant_be_read_isnt_put_back() {
        let desk = b(0, 0, 1920, 1080);
        let steps = plan(b(100, 200, 50, 20), ClickButton::Left, 1, None, desk);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps.last(), Some(&PointerStep::Up(ClickButton::Left)));
    }
}
