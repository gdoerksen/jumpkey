//! Where each label goes, platform-free (roadmap step 7a).
//!
//! The overlay draws one badge per [`Hint`]. This module decides where:
//! [`lay_out_on_monitors`] puts each hint on the monitor holding most of
//! its target ([`assign`]), then lays out each monitor's hints so badges
//! don't overlap and stay on that monitor ([`lay_out`]). Badges are sized
//! from a [`LayoutStyle`] and the label font's [`TextMetrics`]; the
//! shell measures the font and draws the result.
//!
//! Coordinates are physical pixels. [`LaidHint`] rects are in the
//! overlay's client space: screen coordinates minus the overlay's
//! origin.
//!
//! Moved here from `windows/overlay.rs` unchanged apart from the types
//! (step 7a, PR 2), so it can be tested on any platform. Monitors used to
//! be looked up per hint inside the loop (`MonitorFromRect`); they are now
//! passed in.

use std::collections::HashMap;

use smallvec::SmallVec;

use crate::app::hints::Hint;
use crate::Bounds;

/// A rectangle by its edges, in physical pixels. `right` and `bottom`
/// are exclusive, as in Win32's `RECT`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Right edge (exclusive).
    pub right: i32,
    /// Bottom edge (exclusive).
    pub bottom: i32,
}

impl Rect {
    /// Width in pixels.
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// Height in pixels.
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// This rect moved by `(dx, dy)`.
    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }
}

impl From<Bounds> for Rect {
    fn from(b: Bounds) -> Self {
        Self {
            left: b.x,
            top: b.y,
            right: b.x + b.width,
            bottom: b.y + b.height,
        }
    }
}

/// A point in physical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Point {
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
}

/// Identifies a monitor for as long as it stays connected (the shell
/// uses the `HMONITOR` value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MonitorId(pub u64);

/// One display, as the shell enumerated it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    /// Stable while the monitor stays connected.
    pub id: MonitorId,
    /// The whole monitor (not the work area), in screen coordinates.
    pub bounds: Bounds,
    /// Display scaling: 1.0 at 100 % (96 DPI), 1.5 at 150 %.
    pub scale: f32,
}

/// Index into `monitors` of the monitor holding most of `b`, or, when it
/// overlaps none, the nearest one (Win32's `MonitorFromRect` with
/// `MONITOR_DEFAULTTONEAREST`). Ties go to the first listed. `None` only
/// when `monitors` is empty.
pub fn monitor_of(b: &Bounds, monitors: &[Monitor]) -> Option<usize> {
    let r = Rect::from(*b);
    let overlap = |m: &Rect| -> i64 {
        let w = (r.right.min(m.right) - r.left.max(m.left)).max(0) as i64;
        let h = (r.bottom.min(m.bottom) - r.top.max(m.top)).max(0) as i64;
        w * h
    };
    let distance = |m: &Rect| -> i64 {
        let dx = (m.left - r.right).max(r.left - m.right).max(0) as i64;
        let dy = (m.top - r.bottom).max(r.top - m.bottom).max(0) as i64;
        dx * dx + dy * dy
    };
    let rects: Vec<Rect> = monitors.iter().map(|m| Rect::from(m.bounds)).collect();
    let best_overlap = rects
        .iter()
        .enumerate()
        .map(|(i, m)| (i, overlap(m)))
        .filter(|&(_, a)| a > 0)
        .fold(None::<(usize, i64)>, |best, (i, a)| match best {
            Some((_, b)) if b >= a => best,
            _ => Some((i, a)),
        });
    if let Some((i, _)) = best_overlap {
        return Some(i);
    }
    rects
        .iter()
        .enumerate()
        .fold(None::<(usize, i64)>, |best, (i, m)| {
            let d = distance(m);
            match best {
                Some((_, b)) if b <= d => best,
                _ => Some((i, d)),
            }
        })
        .map(|(i, _)| i)
}

/// Group hints by the monitor holding most of each target (see
/// [`monitor_of`]): `(monitor, indices into hints)` in `monitors` order,
/// indices ascending, monitors without hints left out.
pub fn assign(hints: &[Hint], monitors: &[Monitor]) -> Vec<(MonitorId, Vec<usize>)> {
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); monitors.len()];
    for (i, h) in hints.iter().enumerate() {
        if let Some(m) = monitor_of(&h.bounds, monitors) {
            groups[m].push(i);
        }
    }
    monitors
        .iter()
        .zip(groups)
        .filter(|(_, g)| !g.is_empty())
        .map(|(m, g)| (m.id, g))
        .collect()
}

/// Lay out `hints` monitor by monitor: each hint goes on the monitor
/// holding most of its target ([`assign`]), and its badge stays inside
/// that monitor. Badges on different monitors can't overlap, so each
/// monitor is laid out on its own. Returns one [`LaidHint`] per hint, in
/// `hints` order. With no monitors, nothing constrains where badges go.
pub fn lay_out_on_monitors(
    hints: &[Hint],
    style: &LayoutStyle,
    metrics: TextMetrics,
    origin_x: i32,
    origin_y: i32,
    monitors: &[Monitor],
) -> Vec<LaidHint> {
    match monitors {
        [] => return lay_out(hints, style, metrics, origin_x, origin_y, None),
        // Every hint is on the one monitor: no grouping, no copies.
        [only] => {
            let monitor = Some(Rect::from(only.bounds));
            return lay_out(hints, style, metrics, origin_x, origin_y, monitor);
        }
        _ => {}
    }
    let mut out: Vec<Option<LaidHint>> = (0..hints.len()).map(|_| None).collect();
    for (id, indices) in assign(hints, monitors) {
        let monitor = monitors
            .iter()
            .find(|m| m.id == id)
            .expect("assigned monitor");
        let group: Vec<Hint> = indices.iter().map(|&i| hints[i].clone()).collect();
        let laid = lay_out(
            &group,
            style,
            metrics,
            origin_x,
            origin_y,
            Some(Rect::from(monitor.bounds)),
        );
        for (i, h) in indices.into_iter().zip(laid) {
            out[i] = Some(h);
        }
    }
    out.into_iter()
        .map(|h| h.expect("every hint is on a monitor"))
        .collect()
}

/// What one monitor's labels need when the typed prefix changes from
/// `old` to `new` (see [`retype`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retype {
    /// The same labels match: leave the window as it is.
    Keep,
    /// A different set matches: draw again.
    Redraw,
    /// None match: hide the window instead of drawing an empty frame.
    Hide,
}

/// Does `label` show while `typed` is typed?
pub fn label_matches(typed: &str, label: &str) -> bool {
    typed.is_empty() || label.starts_with(typed)
}

/// What a monitor whose labels are `labels` needs when the typed prefix
/// goes from `old` to `new`.
pub fn retype<'a>(labels: impl IntoIterator<Item = &'a str>, old: &str, new: &str) -> Retype {
    let (mut any, mut changed) = (false, false);
    for label in labels {
        let now = label_matches(new, label);
        any |= now;
        changed |= now != label_matches(old, label);
    }
    match (any, changed) {
        (false, _) => Retype::Hide,
        (true, true) => Retype::Redraw,
        (true, false) => Retype::Keep,
    }
}

/// Pixel gap between the matchable badge and the optional "extra" pill,
/// and the vertical gap between stacked badges after collision resolution.
pub const PILL_GAP: i32 = 4;

/// Hard cap on how many characters we lay out for the extra text. Past
/// this, the title is trimmed with an ellipsis. Keeps very long window
/// titles from making one badge wider than a monitor.
pub const MAX_EXTRA_CHARS: usize = 50;

/// Outline of a hint badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeShape {
    /// Flat rectangle anchored in a corner of the element (the classic
    /// vimium look, and the window picker's badge + title pill).
    Rect,
    /// Rounded label just below the element (or above / beside it when
    /// that collides) with a small tail pointing at the element.
    Callout,
}

impl BadgeShape {
    /// Parse the config spelling (`"rect"` / `"callout"`, any case).
    /// Empty or unknown → `None` (caller keeps the preset default).
    pub fn from_config(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rect" => Some(Self::Rect),
            "callout" => Some(Self::Callout),
            _ => None,
        }
    }
}

/// One hint after layout resolution, in client coordinates. We compute
/// these once when the overlay is constructed; subsequent paints just
/// blit them.
pub struct LaidHint {
    /// The label to type.
    pub label: String,
    /// The extra (window title) pill's text, if any.
    pub extra: Option<String>,
    /// The matchable badge (a callout's body).
    pub badge_rect: Rect,
    /// The extra pill, if any.
    pub extra_rect: Option<Rect>,
    /// Element bounds in client coordinates. Kept around so the painter
    /// can draw a leader line / arrowhead from the badge to the actual
    /// click target — useful when smart positioning shoved the badge off
    /// the element to avoid a collision.
    pub target_rect: Rect,
    /// Drawn as a callout sprite (rounded body, with or without a tail).
    /// Decided once in [`lay_out`]: callout shape and no extra pill.
    pub callout: bool,
    /// Callout tail pointing at the target. `Some` only when a callout
    /// position won layout; `badge_rect` is then the callout body.
    pub tail: Option<Tail>,
}

/// Direction a callout's tail points, i.e. which body edge it sits on.
/// A callout *below* its element has an `Up` tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TailDir {
    /// On the top edge (the callout is below its element).
    Up,
    /// On the bottom edge (the callout is above its element).
    Down,
    /// On the left edge (the callout is right of its element).
    Left,
    /// On the right edge (the callout is left of its element).
    Right,
}

/// Callout tail: direction plus where the tip sits along its edge,
/// measured from `badge_rect.left` (Up/Down) or `badge_rect.top`
/// (Left/Right).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tail {
    /// Which edge the tail is on.
    pub dir: TailDir,
    /// Where its tip sits along that edge.
    pub offset: i32,
}

/// Callout dimensions derived from the (already DPI-scaled) font size.
#[derive(Debug, Clone, Copy)]
pub struct CalloutGeom {
    /// Tail length, from body edge to tip.
    pub tail_h: i32,
    /// Half the tail's base width.
    pub tail_half_w: i32,
    /// Body corner radius.
    pub radius: i32,
    /// Body height.
    pub body_h: i32,
    /// Horizontal padding between body edge and label text. Never less
    /// than `radius`, so text stays clear of the rounded corners.
    pub pad_x: i32,
    /// How far the tail tip reaches *into* the element past its edge,
    /// so the callout visibly overlaps what it labels. Capped per
    /// element at a third of its size (see `callout_candidates`).
    pub cut_in: i32,
}

impl CalloutGeom {
    /// Closest the tail's centre may sit to a body corner without its
    /// base running into the rounded corner.
    pub fn inner(&self) -> i32 {
        self.radius + self.tail_half_w
    }

    /// Body width for a label `label_w` pixels wide. At least wide
    /// enough to fit a centred tail clear of both corners.
    pub fn body_width(&self, label_w: i32) -> i32 {
        (label_w + 2 * self.pad_x).max(2 * self.inner() + 2)
    }
}

/// The sizes and placement rules a badge style lays out with; the
/// shell's `HintStyle` adds the colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutStyle {
    /// Pixel height of the bold label font.
    pub font_height: i32,
    /// Horizontal padding inside each pill.
    pub padding_x: i32,
    /// Vertical padding inside each pill.
    pub padding_y: i32,
    /// When `true`, the layout pass tries to anchor badges *inside* their
    /// element (top-left first). Use this for the window picker, where
    /// targets are typically full-screen windows and an "above the
    /// element" badge would render above the monitor and be invisible.
    ///
    /// When `false` (default), `OutsideTop` is tried first so that small
    /// element badges sit just above the control they label, leaving the
    /// underlying UI fully visible.
    pub prefer_inside_anchor: bool,
    /// Badge outline. See [`BadgeShape`].
    pub shape: BadgeShape,
}

impl LayoutStyle {
    /// The element picker's sizes: small callouts (see the shell's
    /// `HintStyle::elements` for why).
    pub fn elements() -> Self {
        Self {
            font_height: 13,
            padding_x: 3,
            padding_y: 1,
            prefer_inside_anchor: true,
            shape: BadgeShape::Callout,
        }
    }

    /// The window picker's sizes: large rect badges with a title pill.
    pub fn windows() -> Self {
        Self {
            font_height: 30,
            padding_x: 12,
            padding_y: 6,
            prefer_inside_anchor: true,
            shape: BadgeShape::Rect,
        }
    }

    /// Scale font and padding by a monitor DPI factor (1.0 = 96 DPI).
    /// Factors at or below 1.0 leave the style unchanged.
    pub fn scaled_for_dpi(mut self, scale: f32) -> Self {
        if scale > 1.0 {
            self.font_height = ((self.font_height as f32) * scale).round() as i32;
            self.padding_x = ((self.padding_x as f32) * scale).ceil() as i32;
            self.padding_y = ((self.padding_y as f32) * scale).ceil() as i32;
        }
        self
    }
}

impl LayoutStyle {
    /// Callout geometry when this style draws callouts, else `None`.
    pub fn callout_geom_if_enabled(&self) -> Option<CalloutGeom> {
        (self.shape == BadgeShape::Callout).then(|| self.callout_geom())
    }

    /// Callout dimensions for this style's font size.
    pub fn callout_geom(&self) -> CalloutGeom {
        let f = self.font_height as f32;
        let radius = ((f * 0.3).round() as i32).max(2);
        let body_h = self.font_height + 2 * self.padding_y.max(2);
        let tail_h = ((f * 0.45).round() as i32).max(4);
        // Cap the base so a sideways tail still fits between the
        // corners of the (short) body.
        let tail_half_w = (((tail_h as f32) * 0.85).round() as i32)
            .min((body_h - 2 * radius) / 2)
            .max(2);
        CalloutGeom {
            tail_h,
            tail_half_w,
            radius,
            body_h,
            pad_x: self.padding_x.max(radius),
            cut_in: (tail_h + 1) / 2,
        }
    }
}

/// Candidate callout placements around `target`, in preference order:
/// below centred, above centred, below slid left/right, above slid
/// left/right, then to the right and left of the element. Each entry is
/// `(body, tail, bbox)` where `bbox` is the body plus its tail, the
/// area that must be free of other badges.
///
/// Up/down tails aim at the target's horizontal centre, sideways tails
/// at its vertical centre. The tip lands `cut_in` pixels inside the
/// element's near edge (at most a third of the element's height or
/// width, so tiny controls aren't covered). Sliding moves the
/// body so the tip sits at the body's inner left or right edge, which
/// lets a callout dodge a neighbour while still pointing at its element.
fn callout_candidates(
    target: &Rect,
    body_w: i32,
    g: CalloutGeom,
) -> SmallVec<[(Rect, Tail, Rect); 8]> {
    let cx = (target.left + target.right) / 2;
    let cy = (target.top + target.bottom) / 2;
    let inner = g.inner();
    let cut_v = g.cut_in.min((target.bottom - target.top) / 3).max(0);
    let cut_h = g.cut_in.min((target.right - target.left) / 3).max(0);
    let mut out = SmallVec::new();

    let vertical = |dir: TailDir, offset: i32| {
        let left = cx - offset;
        let (top, bbox_top, bbox_bottom) = match dir {
            TailDir::Up => {
                let tip_y = target.bottom - cut_v;
                let top = tip_y + g.tail_h;
                (top, tip_y, top + g.body_h)
            }
            _ => {
                let tip_y = target.top + cut_v;
                let top = tip_y - g.tail_h - g.body_h;
                (top, top, tip_y)
            }
        };
        let body = Rect {
            left,
            top,
            right: left + body_w,
            bottom: top + g.body_h,
        };
        let bbox = Rect {
            top: bbox_top,
            bottom: bbox_bottom,
            ..body
        };
        (body, Tail { dir, offset }, bbox)
    };
    let centre = body_w / 2;
    out.push(vertical(TailDir::Up, centre));
    out.push(vertical(TailDir::Down, centre));
    for dir in [TailDir::Up, TailDir::Down] {
        out.push(vertical(dir, inner));
        out.push(vertical(dir, body_w - inner));
    }

    let top = cy - g.body_h / 2;
    let offset = cy - top;
    // Right of the element, tail pointing left at it.
    let tip_x = target.right - cut_h;
    let left = tip_x + g.tail_h;
    let body = Rect {
        left,
        top,
        right: left + body_w,
        bottom: top + g.body_h,
    };
    out.push((
        body,
        Tail {
            dir: TailDir::Left,
            offset,
        },
        Rect {
            left: tip_x,
            ..body
        },
    ));
    // Left of the element, tail pointing right at it.
    let tip_x = target.left + cut_h;
    let right = tip_x - g.tail_h;
    let body = Rect {
        left: right - body_w,
        top,
        right,
        bottom: top + g.body_h,
    };
    out.push((
        body,
        Tail {
            dir: TailDir::Right,
            offset,
        },
        Rect {
            right: tip_x,
            ..body
        },
    ));
    out
}

/// Anchor strategy for placing a badge relative to its target element.
///
/// We try these in order and pick the first one that doesn't collide with
/// an already-placed badge **and** stays inside the source element's
/// monitor. The order is tuned so the layout still *feels* like "badge
/// sits on the top-left of the thing" most of the time, while giving us
/// escape hatches when two elements share the same anchor or when the
/// element is too close to a monitor edge for the preferred placement
/// to fit.
#[derive(Debug, Clone, Copy)]
enum BadgePosition {
    /// Top-left of the element. The classic vimium/jumpkey look — keeps
    /// labels visually associated with the *start* of the control.
    TopLeft,
    /// Top-right of the element. Useful when the top-left of two adjacent
    /// controls would collide (think: two buttons in a toolbar).
    TopRight,
    /// Outside, just above the element. Falls off the element entirely so
    /// nothing visual is obscured. Skipped automatically when the element
    /// is too close to its monitor's top edge.
    OutsideTop,
    /// Outside, just below the element. The fallback when `OutsideTop`
    /// would clip off the top of the monitor (or off into the previous
    /// monitor on multi-monitor setups).
    OutsideBottom,
    /// Bottom-right of the element. Last "still on the element" option
    /// before we resort to vertical stacking.
    BottomRight,
}

/// Default candidate order: badge above the element first, then on it,
/// then below it as the off-element fallback. Used by the element picker
/// — small UI controls benefit from having the badge offset above them
/// so the user can see what they're about to invoke before pressing
/// the matching keys.
const ELEMENT_POSITION_CANDIDATES: [BadgePosition; 5] = [
    BadgePosition::OutsideTop,
    BadgePosition::TopLeft,
    BadgePosition::TopRight,
    BadgePosition::BottomRight,
    BadgePosition::OutsideBottom,
];

/// Window-picker candidate order: badge inside the window's top-left
/// (i.e. on the title bar) first. `OutsideTop` is dropped because for
/// any window at `y == 0` (i.e. maximized on the top of a monitor) it
/// would render above the monitor and be invisible.
const WINDOW_POSITION_CANDIDATES: [BadgePosition; 3] = [
    BadgePosition::TopLeft,
    BadgePosition::TopRight,
    BadgePosition::BottomRight,
];

/// Compute the (x, y) anchor (in client coordinates) for a given strategy.
///
/// `bounds` is the element's screen-space rect, `total_w`/`total_h` are
/// the badge+extra-pill dimensions, and `origin_x`/`origin_y` translate
/// from screen-space into client-space.
fn anchor_for(
    pos: BadgePosition,
    bounds: &Bounds,
    total_w: i32,
    total_h: i32,
    origin_x: i32,
    origin_y: i32,
) -> (i32, i32) {
    let x_base = bounds.x - origin_x;
    let y_base = bounds.y - origin_y;
    match pos {
        BadgePosition::TopLeft => (x_base, y_base),
        BadgePosition::TopRight => (x_base + bounds.width - total_w, y_base),
        BadgePosition::OutsideTop => (x_base, y_base - total_h - PILL_GAP),
        BadgePosition::OutsideBottom => (x_base, y_base + bounds.height + PILL_GAP),
        BadgePosition::BottomRight => (
            x_base + bounds.width - total_w,
            y_base + bounds.height - total_h,
        ),
    }
}

/// True when `rect` is fully contained inside `monitor` (in the same
/// coordinate space). Used during layout to drop candidate positions
/// that would push the badge off the source element's monitor.
fn rect_inside_monitor(rect: &Rect, monitor: &Rect) -> bool {
    rect.left >= monitor.left
        && rect.top >= monitor.top
        && rect.right <= monitor.right
        && rect.bottom <= monitor.bottom
}

/// Per-character advance widths (px) used to size badges. The overlay
/// font is monospaced, so a label is `chars × advance` wide.
#[derive(Debug, Clone, Copy)]
pub struct TextMetrics {
    /// Advance of one label character.
    pub label_advance: f32,
    /// Advance of one extra-pill character.
    pub extra_advance: f32,
}

impl TextMetrics {
    /// Font-free estimate (the ratios layout used before text was
    /// measured). Keeps layout tests independent of installed fonts.
    pub fn estimate(style: &LayoutStyle) -> Self {
        let fh = style.font_height as f32;
        Self {
            label_advance: ((fh * 0.62) as i32) as f32,
            extra_advance: ((fh * 0.50) as i32) as f32,
        }
    }

    /// Width of a label `chars` characters long.
    pub fn label_w(&self, chars: usize) -> i32 {
        (chars as f32 * self.label_advance).ceil() as i32
    }

    /// Width of an extra-pill text `chars` characters long.
    pub fn extra_w(&self, chars: usize) -> i32 {
        (chars as f32 * self.extra_advance).ceil() as i32
    }
}

/// [`lay_out_on_monitors`] with [`TextMetrics::estimate`], for tests
/// and benches (no font needed).
pub fn lay_out_estimated(
    hints: &[Hint],
    style: &LayoutStyle,
    origin_x: i32,
    origin_y: i32,
    monitors: &[Monitor],
) -> Vec<LaidHint> {
    lay_out_on_monitors(
        hints,
        style,
        TextMetrics::estimate(style),
        origin_x,
        origin_y,
        monitors,
    )
}

/// Resolve hint anchors into final draw rectangles, for hints on one
/// `monitor` (screen coordinates; `None`: no constraint).
///
/// 1. Convert each hint's screen-space anchor to client-space (subtract
///    the overlay's origin so labels land on the right monitor on
///    multi-monitor setups whose primary isn't the leftmost).
/// 2. Avoid collisions between badges. A small set of anchor positions
///    (style-dependent: `ELEMENT_POSITION_CANDIDATES` or
///    `WINDOW_POSITION_CANDIDATES`) is tried for each hint before
///    falling back to vertical stacking from the original anchor. This
///    keeps two adjacent controls from rendering badges on top of each
///    other while still keeping each badge close to its element.
/// 3. Keep every badge inside `monitor`.
pub fn lay_out(
    hints: &[Hint],
    style: &LayoutStyle,
    metrics: TextMetrics,
    origin_x: i32,
    origin_y: i32,
    monitor: Option<Rect>,
) -> Vec<LaidHint> {
    // The monitor every badge must stay on, in client space.
    let monitor_client = monitor.map(|m| m.offset(-origin_x, -origin_y));
    let row_h = style.font_height + style.padding_y * 2;

    // Process hints in reading order (top-then-left) so collision
    // resolution stacks predictably from the natural anchor downward.
    let mut order: Vec<usize> = (0..hints.len()).collect();
    order.sort_by_key(|&i| (hints[i].bounds.y - origin_y, hints[i].bounds.x - origin_x));

    let mut result: Vec<Option<LaidHint>> = (0..hints.len()).map(|_| None).collect();
    // Bounding box (in client coords) of every laid hint, kept dense so
    // the spatial grid can index into it; collision queries iterate the
    // grid's bucket lists, not the whole vector.
    let mut placed: Vec<Rect> = Vec::with_capacity(hints.len());
    let mut grid = SpatialGrid::with_capacity(hints.len());

    // Callouts only make sense for a lone label: a hint with an extra
    // title pill (window picker) keeps the rectangular layout.
    let callout_geom = style.callout_geom_if_enabled();

    for &i in &order {
        let h = &hints[i];
        let callout = callout_geom.filter(|_| h.extra.is_none());

        let label_w = metrics.label_w(h.label.chars().count());
        let (badge_w, row_h) = match callout {
            Some(g) => (g.body_width(label_w), g.body_h),
            None => (label_w + style.padding_x * 2, row_h),
        };

        let extra_w = h.extra.as_ref().map(|s| {
            let chars = s.chars().count().min(MAX_EXTRA_CHARS);
            metrics.extra_w(chars) + style.padding_x * 2
        });

        let total_w = badge_w + extra_w.map(|w| PILL_GAP + w).unwrap_or(0);
        let total_h = row_h;

        // Element rect in client space. Callouts aim their tail at it,
        // and the leader-line painter needs it to figure out where each
        // badge should point.
        let target_rect = Rect {
            left: h.bounds.x - origin_x,
            top: h.bounds.y - origin_y,
            right: h.bounds.x - origin_x + h.bounds.width,
            bottom: h.bounds.y - origin_y + h.bounds.height,
        };

        // Phase 0 (callout shape): below / above / slid / beside the
        // element with a tail on it. First spot that is free and on the
        // element's monitor wins; otherwise fall through to the corner
        // positions below, drawn as a rounded badge without a tail.
        if let Some(g) = callout {
            let spot = callout_candidates(&target_rect, badge_w, g)
                .into_iter()
                .find(|(_, _, bbox)| {
                    monitor_client.map_or(true, |m| rect_inside_monitor(bbox, &m))
                        && !grid.any_intersects(bbox, &placed)
                });
            if let Some((badge_rect, tail, bbox)) = spot {
                let idx = placed.len();
                placed.push(bbox);
                grid.insert(idx, &bbox);
                result[i] = Some(LaidHint {
                    label: h.label.clone(),
                    extra: None,
                    badge_rect,
                    extra_rect: None,
                    target_rect,
                    callout: true,
                    tail: Some(tail),
                });
                continue;
            }
        }

        // Phase 1: try each anchor strategy in order. The first one that
        // doesn't collide with an already-placed badge AND fits on the
        // source element's monitor wins. The order is style-dependent —
        // see `WINDOW_POSITION_CANDIDATES` for why the window picker
        // can't use `OutsideTop`.
        let candidates: &[BadgePosition] = if style.prefer_inside_anchor {
            &WINDOW_POSITION_CANDIDATES
        } else {
            &ELEMENT_POSITION_CANDIDATES
        };
        let mut chosen: Option<(i32, i32)> = None;
        for &pos in candidates {
            let (cx, cy) = anchor_for(pos, &h.bounds, total_w, total_h, origin_x, origin_y);
            let candidate = Rect {
                left: cx,
                top: cy,
                right: cx + total_w,
                bottom: cy + total_h,
            };
            // Cross-monitor guard: if we know the element's monitor and
            // this candidate would land outside it, reject the candidate
            // and try the next strategy. Without this, an element at
            // y == 0 with the element-style preference for `OutsideTop`
            // would render its badge on the previous monitor (or off the
            // virtual desktop entirely).
            if let Some(m) = monitor_client {
                if !rect_inside_monitor(&candidate, &m) {
                    continue;
                }
            }
            if !grid.any_intersects(&candidate, &placed) {
                chosen = Some((cx, cy));
                break;
            }
        }

        // Phase 2: fall back to "stack downward from the original anchor"
        // if every preferred position is already taken. Bounded by a
        // safety cap so a pathological input can't loop forever.
        let (x, mut y) = chosen.unwrap_or_else(|| {
            anchor_for(
                BadgePosition::TopLeft,
                &h.bounds,
                total_w,
                total_h,
                origin_x,
                origin_y,
            )
        });

        // Keep the stacking on the element's monitor, so only this
        // monitor's badges can block it (each monitor is laid out on its
        // own): start inside it horizontally, and stop at its bottom.
        let x = match monitor_client {
            Some(m) if chosen.is_none() && total_w <= m.width() => {
                x.clamp(m.left, m.right - total_w)
            }
            _ => x,
        };
        if chosen.is_none() {
            let mut attempts = 0;
            loop {
                let candidate = Rect {
                    left: x,
                    top: y,
                    right: x + total_w,
                    bottom: y + total_h,
                };
                if !grid.any_intersects(&candidate, &placed) {
                    break;
                }
                y += row_h + PILL_GAP;
                attempts += 1;
                let off_monitor = monitor_client.is_some_and(|m| y + total_h > m.bottom);
                if attempts > 256 || off_monitor {
                    break;
                }
            }
        }

        // Phase 3: clamp the final placement to the source monitor.
        // Even when phase-1 picked a candidate that fit, phase-2's
        // stacking loop or aggressive fallbacks may have walked the
        // badge below the monitor's bottom edge. Pull it back up
        // instead of letting it leak to the next monitor.
        let (mut x, mut y) = (x, y);
        if let Some(m) = monitor_client {
            if x + total_w > m.right {
                x = m.right - total_w;
            }
            if x < m.left {
                x = m.left;
            }
            if y + total_h > m.bottom {
                y = m.bottom - total_h;
            }
            if y < m.top {
                y = m.top;
            }
        }

        let badge_rect = Rect {
            left: x,
            top: y,
            right: x + badge_w,
            bottom: y + row_h,
        };
        let extra_rect = extra_w.map(|w| Rect {
            left: x + badge_w + PILL_GAP,
            top: y,
            right: x + badge_w + PILL_GAP + w,
            bottom: y + row_h,
        });

        let bbox = Rect {
            left: x,
            top: y,
            right: x + total_w,
            bottom: y + total_h,
        };
        let idx = placed.len();
        placed.push(bbox);
        grid.insert(idx, &bbox);
        result[i] = Some(LaidHint {
            label: h.label.clone(),
            extra: h.extra.clone(),
            badge_rect,
            extra_rect,
            target_rect,
            callout: callout.is_some(),
            tail: None,
        });
    }

    result
        .into_iter()
        .map(|o| o.expect("laid every hint"))
        .collect()
}

/// Do `a` and `b` overlap (edges touching doesn't count)?
pub fn rects_intersect(a: &Rect, b: &Rect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Cell side, in client pixels, for [`SpatialGrid`]. Tuned to roughly
/// the size of a window-style badge so the typical badge touches 1-4
/// cells, never enough to make the per-cell list grow past `SmallVec`'s
/// inline capacity.
const GRID_CELL: i32 = 64;

/// Hash-bucketed broad-phase index for badge bounding boxes. Each cell
/// holds the indices (into the caller-owned `Vec<Rect>`) of every
/// placed rect that touches the cell. Collision queries hit only the
/// cells the candidate overlaps, dropping `lay_out`'s collision pass
/// from O(n²) to amortized O(n) for our typical n = 50-800 badges.
///
/// Key choices:
/// - `i32` cell coords let us bucket the full virtual-desktop range
///   without overflow even for the +/-32k px coords on extreme
///   multi-monitor setups.
/// - `SmallVec<[usize; 8]>` inlines the bucket contents until a cell
///   gets unusually crowded, which keeps the per-bucket allocation
///   count at zero for the common case.
struct SpatialGrid {
    cells: HashMap<(i32, i32), SmallVec<[usize; 8]>>,
}

impl SpatialGrid {
    fn with_capacity(hint_count: usize) -> Self {
        // Each badge typically lights up 1-4 cells, so reserving for
        // ~2x the badge count avoids most rehash bumps without
        // over-allocating for tiny picks.
        Self {
            cells: HashMap::with_capacity(hint_count.saturating_mul(2)),
        }
    }

    /// Range of cell coordinates a rect overlaps, expressed as the
    /// half-open `(x_lo..x_hi, y_lo..y_hi)`.
    fn cell_range(rect: &Rect) -> (i32, i32, i32, i32) {
        let x_lo = rect.left.div_euclid(GRID_CELL);
        let y_lo = rect.top.div_euclid(GRID_CELL);
        // -1 on the upper edge so a rect that ends exactly on a cell
        // boundary doesn't claim the next cell over (right/bottom in
        // Rect are exclusive).
        let x_hi = (rect.right - 1).div_euclid(GRID_CELL);
        let y_hi = (rect.bottom - 1).div_euclid(GRID_CELL);
        (x_lo, y_lo, x_hi, y_hi)
    }

    fn insert(&mut self, idx: usize, rect: &Rect) {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let (x_lo, y_lo, x_hi, y_hi) = Self::cell_range(rect);
        for cy in y_lo..=y_hi {
            for cx in x_lo..=x_hi {
                self.cells.entry((cx, cy)).or_default().push(idx);
            }
        }
    }

    /// True if any previously-inserted rect (looked up via `placed`)
    /// intersects `candidate`. Visits each candidate-id at most once
    /// per cell, then deduplicates via a tiny stack-allocated set so
    /// rects spanning multiple cells don't get tested twice.
    fn any_intersects(&self, candidate: &Rect, placed: &[Rect]) -> bool {
        if candidate.right <= candidate.left || candidate.bottom <= candidate.top {
            return false;
        }
        let (x_lo, y_lo, x_hi, y_hi) = Self::cell_range(candidate);
        let mut seen: SmallVec<[usize; 16]> = SmallVec::new();
        for cy in y_lo..=y_hi {
            for cx in x_lo..=x_hi {
                let Some(bucket) = self.cells.get(&(cx, cy)) else {
                    continue;
                };
                for &idx in bucket {
                    if seen.contains(&idx) {
                        continue;
                    }
                    seen.push(idx);
                    if rects_intersect(&placed[idx], candidate) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Pick start/end points for the leader line connecting `badge` to
/// `target`. Returns `(start_on_badge, end_on_target)`.
///
/// We classify the relative position of the badge along each axis
/// (left/inside/right and above/inside/below) and pick the edges that
/// face each other. For axis-aligned cases (badge purely above /
/// purely beside the target) this collapses to a clean perpendicular
/// arrow; for diagonal cases (badge in a corner outside the element)
/// we get a clean diagonal pointing at the nearest corner of the
/// element.
pub fn leader_endpoints(badge: &Rect, target: &Rect) -> (Point, Point) {
    // Horizontal classification.
    let (badge_x, target_x) = if badge.right <= target.left {
        (badge.right, target.left)
    } else if badge.left >= target.right {
        (badge.left, target.right)
    } else {
        // Overlap on this axis — meet at the centre of the overlap so
        // the arrow stays inside both rects horizontally.
        let cx = (badge.left.max(target.left) + badge.right.min(target.right)) / 2;
        (cx, cx)
    };

    let (badge_y, target_y) = if badge.bottom <= target.top {
        (badge.bottom, target.top)
    } else if badge.top >= target.bottom {
        (badge.top, target.bottom)
    } else {
        let cy = (badge.top.max(target.top) + badge.bottom.min(target.bottom)) / 2;
        (cy, cy)
    };

    (
        Point {
            x: badge_x,
            y: badge_y,
        },
        Point {
            x: target_x,
            y: target_y,
        },
    )
}

/// Build the three vertices of a small filled triangle pointing from
/// `start` toward `end`, with the tip at `end`.
///
/// The arrowhead is a fixed ~6×6 px triangle — big enough to read at a
/// glance without competing with the badge for visual weight.
pub fn arrowhead_polygon(start: Point, end: Point) -> [Point; 3] {
    const HEAD_LEN: f32 = 7.0;
    const HEAD_HALF_W: f32 = 4.0;

    let dx = (end.x - start.x) as f32;
    let dy = (end.y - start.y) as f32;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    // Perpendicular to (ux, uy), rotated 90° clockwise.
    let px = -uy;
    let py = ux;

    let base_x = end.x as f32 - ux * HEAD_LEN;
    let base_y = end.y as f32 - uy * HEAD_LEN;

    let left = Point {
        x: (base_x + px * HEAD_HALF_W).round() as i32,
        y: (base_y + py * HEAD_HALF_W).round() as i32,
    };
    let right = Point {
        x: (base_x - px * HEAD_HALF_W).round() as i32,
        y: (base_y - py * HEAD_HALF_W).round() as i32,
    };
    [end, left, right]
}

#[cfg(test)]
mod test_support {
    use super::*;

    /// Size of the one monitor layout tests run on.
    pub const TEST_MONITOR_W: i32 = 1920;
    pub const TEST_MONITOR_H: i32 = 1080;

    /// A 1920x1080 monitor at the origin, at 100 %.
    pub fn test_monitor() -> Monitor {
        Monitor {
            id: MonitorId(1),
            bounds: Bounds {
                x: 0,
                y: 0,
                width: TEST_MONITOR_W,
                height: TEST_MONITOR_H,
            },
            scale: 1.0,
        }
    }

    /// [`lay_out_estimated`] on [`test_monitor`].
    pub fn laid(
        hints: &[Hint],
        style: &LayoutStyle,
        origin_x: i32,
        origin_y: i32,
    ) -> Vec<LaidHint> {
        lay_out_estimated(hints, style, origin_x, origin_y, &[test_monitor()])
    }
}

#[cfg(test)]
mod layout_tests {
    use super::test_support::*;
    use super::*;

    /// Element preset pinned to the rectangular shape: these tests cover
    /// the corner-anchor layout. Callout layout lives in `callout_tests`.
    fn element_style() -> LayoutStyle {
        LayoutStyle {
            shape: BadgeShape::Rect,
            ..LayoutStyle::elements()
        }
    }

    fn window_style() -> LayoutStyle {
        LayoutStyle::windows()
    }

    fn hint(x: i32, y: i32, w: i32, h: i32, label: &str) -> Hint {
        Hint {
            bounds: Bounds {
                x,
                y,
                width: w,
                height: h,
            },
            label: label.to_string(),
            extra: None,
        }
    }

    #[test]
    fn element_style_places_single_hint_inside_top_left() {
        // v0.4.x: the element style now prefers `TopLeft` so the badge
        // sits inside the top-left corner of the control rather than
        // floating above it. Combined with the smaller font + lower
        // opacity this keeps the rest of the control visible while the
        // user types — the previous OutsideTop placement turned dense
        // screens (multi-monitor + Cursor / VS Code) into a wall of
        // overlapping badges.
        let style = element_style();
        let laid = laid(&[hint(100, 200, 50, 30, "a")], &style, 0, 0);
        assert_eq!(laid[0].badge_rect.left, 100);
        assert_eq!(laid[0].badge_rect.top, 200);
    }

    #[test]
    fn window_style_places_single_hint_inside_top_left() {
        // The window style prefers `TopLeft` because window targets are
        // typically maximized — `OutsideTop` would push the badge above
        // the monitor and make it invisible.
        let style = window_style();
        let laid = laid(&[hint(100, 200, 800, 600, "a")], &style, 0, 0);
        assert_eq!(laid[0].badge_rect.left, 100);
        assert_eq!(laid[0].badge_rect.top, 200);
    }

    #[test]
    fn second_hint_sharing_anchor_picks_alternate_position() {
        // Two hints at the same anchor — the smart-positioning pass should
        // shove the second one to a different corner instead of stacking
        // it directly below. We use the window style here so the test
        // reasons in concrete top-left coordinates without having to
        // subtract the OutsideTop offset.
        let style = window_style();
        let laid = laid(
            &[hint(0, 0, 200, 100, "a"), hint(0, 0, 200, 100, "b")],
            &style,
            0,
            0,
        );
        // First hint takes the top-left.
        assert_eq!(laid[0].badge_rect.left, 0);
        assert_eq!(laid[0].badge_rect.top, 0);
        // Second hint must end up somewhere that doesn't overlap the
        // first — exact corner depends on which candidate frees first,
        // but it should NOT be at (0, 0).
        assert!(
            laid[1].badge_rect.left != 0 || laid[1].badge_rect.top != 0,
            "second hint should pick a non-colliding alternate position"
        );
    }

    #[test]
    fn anchor_for_top_right_subtracts_badge_width() {
        let bounds = Bounds {
            x: 100,
            y: 200,
            width: 300,
            height: 50,
        };
        let (x, _y) = anchor_for(BadgePosition::TopRight, &bounds, 60, 24, 0, 0);
        assert_eq!(x, 100 + 300 - 60);
    }

    #[test]
    fn anchor_for_outside_top_lifts_above() {
        let bounds = Bounds {
            x: 0,
            y: 100,
            width: 50,
            height: 30,
        };
        let (_x, y) = anchor_for(BadgePosition::OutsideTop, &bounds, 40, 24, 0, 0);
        assert!(y < 100, "OutsideTop must place the badge above the element");
    }

    #[test]
    fn anchor_for_outside_bottom_drops_below() {
        let bounds = Bounds {
            x: 0,
            y: 100,
            width: 50,
            height: 30,
        };
        let (_x, y) = anchor_for(BadgePosition::OutsideBottom, &bounds, 40, 24, 0, 0);
        assert!(
            y > 100 + 30,
            "OutsideBottom must place the badge fully below the element"
        );
    }

    #[test]
    fn rect_inside_monitor_accepts_contained_rect() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let inside = Rect {
            left: 100,
            top: 100,
            right: 200,
            bottom: 130,
        };
        assert!(rect_inside_monitor(&inside, &monitor));
    }

    #[test]
    fn rect_inside_monitor_rejects_overlap_left_edge() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let leaks = Rect {
            left: -10,
            top: 100,
            right: 50,
            bottom: 130,
        };
        assert!(!rect_inside_monitor(&leaks, &monitor));
    }

    #[test]
    fn rect_inside_monitor_rejects_overlap_top_edge() {
        // Element at y=0 with OutsideTop placement would push the badge
        // above the monitor — that's exactly the case smart positioning
        // exists to detect.
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let leaks = Rect {
            left: 100,
            top: -30,
            right: 200,
            bottom: 0,
        };
        assert!(!rect_inside_monitor(&leaks, &monitor));
    }

    #[test]
    fn offset_moves_screen_rect_into_client_space() {
        let r = Rect {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let client = r.offset(-100, -50);
        assert_eq!(client.left, 1820);
        assert_eq!(client.top, -50);
        assert_eq!(client.right, 3740);
        assert_eq!(client.bottom, 1030);
    }

    #[test]
    fn lay_out_records_target_rect_in_client_space() {
        // origin offset must be subtracted from every target rect so the
        // leader painter doesn't have to know about virtual-desktop coords.
        let laid = laid(&[hint(150, 250, 60, 40, "a")], &element_style(), 100, 200);
        assert_eq!(laid[0].target_rect.left, 50);
        assert_eq!(laid[0].target_rect.top, 50);
        assert_eq!(laid[0].target_rect.right, 110);
        assert_eq!(laid[0].target_rect.bottom, 90);
    }
}

#[cfg(test)]
mod callout_tests {
    use super::test_support::*;
    use super::*;

    fn style() -> LayoutStyle {
        LayoutStyle::elements()
    }

    fn hint(x: i32, y: i32, w: i32, h: i32, label: &str) -> Hint {
        Hint {
            bounds: Bounds {
                x,
                y,
                width: w,
                height: h,
            },
            label: label.to_string(),
            extra: None,
        }
    }

    fn body_w(r: &Rect) -> i32 {
        r.right - r.left
    }

    /// Tip of a laid callout's tail, in client coords.
    fn tip(h: &LaidHint) -> Point {
        let t = h.tail.expect("callout has a tail");
        let g = style().callout_geom();
        let b = &h.badge_rect;
        match t.dir {
            TailDir::Up => Point {
                x: b.left + t.offset,
                y: b.top - g.tail_h,
            },
            TailDir::Down => Point {
                x: b.left + t.offset,
                y: b.bottom + g.tail_h,
            },
            TailDir::Left => Point {
                x: b.left - g.tail_h,
                y: b.top + t.offset,
            },
            TailDir::Right => Point {
                x: b.right + g.tail_h,
                y: b.top + t.offset,
            },
        }
    }

    /// Body plus tail, as `lay_out` reserves it.
    fn bbox(h: &LaidHint) -> Rect {
        let g = style().callout_geom();
        let mut r = h.badge_rect;
        match h.tail.map(|t| t.dir) {
            Some(TailDir::Up) => r.top -= g.tail_h,
            Some(TailDir::Down) => r.bottom += g.tail_h,
            Some(TailDir::Left) => r.left -= g.tail_h,
            Some(TailDir::Right) => r.right += g.tail_h,
            None => {}
        }
        r
    }

    fn assert_no_overlap(laid: &[LaidHint]) {
        for (i, a) in laid.iter().enumerate() {
            for b in &laid[i + 1..] {
                assert!(
                    !rects_intersect(&bbox(a), &bbox(b)),
                    "callouts for {} and {} overlap",
                    a.label,
                    b.label
                );
            }
        }
    }

    #[test]
    fn single_callout_sits_below_cutting_into_bottom_centre() {
        let g = style().callout_geom();
        assert!(g.cut_in > 0);
        let laid = laid(&[hint(400, 300, 60, 30, "a")], &style(), 0, 0);
        let h = &laid[0];
        let t = h.tail.expect("tail");
        assert_eq!(t.dir, TailDir::Up);
        assert_eq!(t.offset, body_w(&h.badge_rect) / 2, "centred");
        assert_eq!(h.badge_rect.top, 330 - g.cut_in + g.tail_h);
        assert_eq!(
            tip(h),
            Point {
                x: 430,
                y: 330 - g.cut_in
            }
        );
    }

    #[test]
    fn cut_in_is_capped_for_tiny_elements() {
        // A 6px-tall control: the tip may reach at most 2px inside.
        let laid = laid(&[hint(400, 300, 60, 6, "a")], &style(), 0, 0);
        assert_eq!(tip(&laid[0]), Point { x: 430, y: 304 });
    }

    #[test]
    fn callout_flips_above_at_monitor_bottom() {
        let sh = TEST_MONITOR_H;
        let g = style().callout_geom();
        let laid = laid(&[hint(400, sh - 30, 60, 30, "a")], &style(), 0, 0);
        let h = &laid[0];
        assert_eq!(h.tail.map(|t| t.dir), Some(TailDir::Down));
        assert_eq!(h.badge_rect.bottom, sh - 30 + g.cut_in - g.tail_h);
        assert_eq!(
            tip(h),
            Point {
                x: 430,
                y: sh - 30 + g.cut_in
            }
        );
    }

    #[test]
    fn callout_slides_at_monitor_left_edge_and_keeps_aim() {
        // Centre x == inner: a centred body would cross x = 0, but
        // sliding so the tip sits at the body's inner left edge fits.
        let g = style().callout_geom();
        let inner = g.inner();
        let laid = laid(&[hint(0, 300, 2 * inner, 30, "a")], &style(), 0, 0);
        let h = &laid[0];
        let t = h.tail.expect("tail");
        assert_eq!(t.dir, TailDir::Up);
        assert_eq!(t.offset, inner);
        assert_eq!(h.badge_rect.left, 0);
        assert_eq!(
            tip(h),
            Point {
                x: inner,
                y: 330 - g.cut_in
            }
        );
    }

    #[test]
    fn crowded_row_keeps_every_tail_aimed_without_overlap() {
        // Three buttons spaced so the first takes "below", the second
        // "above", and the third collides with both centred spots but
        // fits once slid sideways.
        let g = style().callout_geom();
        let glyph_w = ((style().font_height as f32) * 0.62) as i32;
        let w = g.body_width(2 * glyph_w);
        let d = (w / 2 + g.inner() + 1) / 2;
        assert!(2 * d < w, "spacing must still collide when centred");
        let hints: Vec<Hint> = (0..3)
            .map(|i| hint(400 + i * d, 300, 16, 16, &format!("a{i}")))
            .collect();
        let laid = laid(&hints, &style(), 0, 0);
        assert_no_overlap(&laid);
        let cut = g.cut_in.min(16 / 3);
        for (h, src) in laid.iter().zip(&hints) {
            let p = tip(h);
            let cx = src.bounds.x + src.bounds.width / 2;
            match h.tail.unwrap().dir {
                TailDir::Up => assert_eq!(
                    p,
                    Point {
                        x: cx,
                        y: 316 - cut
                    }
                ),
                TailDir::Down => assert_eq!(
                    p,
                    Point {
                        x: cx,
                        y: 300 + cut
                    }
                ),
                _ => {}
            }
        }
        assert!(
            laid.iter()
                .any(|h| h.tail.unwrap().offset != body_w(&h.badge_rect) / 2),
            "at least one callout had to slide"
        );
    }

    #[test]
    fn short_list_rows_fall_back_to_side_callouts() {
        // Rows shorter than a callout: below/above run out quickly, so
        // later rows point sideways at their row.
        let g = style().callout_geom();
        let hints: Vec<Hint> = (0..3)
            .map(|i| hint(300, 300 + i * 10, 200, 10, &format!("{i}")))
            .collect();
        let laid = laid(&hints, &style(), 0, 0);
        assert_no_overlap(&laid);
        assert_eq!(laid[0].tail.map(|t| t.dir), Some(TailDir::Up));
        let side: Vec<usize> = (0..3)
            .filter(|&i| {
                matches!(
                    laid[i].tail.map(|t| t.dir),
                    Some(TailDir::Left) | Some(TailDir::Right)
                )
            })
            .collect();
        assert!(!side.is_empty(), "some row needed a side callout");
        for i in side {
            let p = tip(&laid[i]);
            assert_eq!(
                p.y,
                305 + 10 * i as i32,
                "aims at the row's vertical centre"
            );
            assert!(
                p.x == 300 + g.cut_in || p.x == 500 - g.cut_in,
                "tip cuts into the row's near edge, got {}",
                p.x
            );
        }
    }

    #[test]
    fn hints_with_extra_text_keep_rect_layout() {
        let mut h = hint(400, 300, 60, 30, "a");
        h.extra = Some("title".into());
        let laid = laid(&[h], &style(), 0, 0);
        assert!(laid[0].tail.is_none());
        assert!(!laid[0].callout, "drawn (and outlined) as a rect badge");
        assert!(laid[0].extra_rect.is_some());
    }

    #[test]
    fn layout_works_on_any_primary_monitor_size() {
        // Smoke test: a scattered grid lays out with no overlaps.
        let sw = TEST_MONITOR_W;
        let hints: Vec<Hint> = (0..60)
            .map(|i| {
                hint(
                    (i % 10) * (sw / 10),
                    100 + (i / 10) * 40,
                    30,
                    20,
                    &format!("{i}"),
                )
            })
            .collect();
        let laid = laid(&hints, &style(), 0, 0);
        let tailed: Vec<LaidHint> = laid.into_iter().filter(|h| h.tail.is_some()).collect();
        assert_no_overlap(&tailed);
    }
}

#[cfg(test)]
mod spatial_grid_tests {
    use super::*;

    fn r(l: i32, t: i32, w: i32, h: i32) -> Rect {
        Rect {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        }
    }

    #[test]
    fn empty_grid_reports_no_collision() {
        let grid = SpatialGrid::with_capacity(0);
        let placed: Vec<Rect> = Vec::new();
        assert!(!grid.any_intersects(&r(0, 0, 50, 20), &placed));
    }

    #[test]
    fn detects_collision_within_same_cell() {
        let mut grid = SpatialGrid::with_capacity(2);
        let placed = vec![r(0, 0, 30, 30)];
        grid.insert(0, &placed[0]);
        // Candidate overlaps placed[0] inside the same 64-px cell.
        assert!(grid.any_intersects(&r(10, 10, 20, 20), &placed));
    }

    #[test]
    fn ignores_rect_in_unrelated_cell() {
        let mut grid = SpatialGrid::with_capacity(2);
        let placed = vec![r(0, 0, 20, 20)];
        grid.insert(0, &placed[0]);
        // Candidate at (500, 500) — far away, no shared cell.
        assert!(!grid.any_intersects(&r(500, 500, 20, 20), &placed));
    }

    #[test]
    fn dedupes_rects_spanning_multiple_cells() {
        // A wide rect spans cells (0,0) and (1,0). The candidate also
        // spans both cells — without dedupe we'd test the placed rect
        // twice. Correctness is unaffected, but the test pins the
        // optimization in place via a side-channel: a degenerate
        // candidate that fits between two large rects must not falsely
        // report collision because of double-visiting.
        let mut grid = SpatialGrid::with_capacity(2);
        let placed = vec![r(0, 0, 100, 20), r(0, 100, 100, 20)];
        for (i, rect) in placed.iter().enumerate() {
            grid.insert(i, rect);
        }
        // Candidate sits in the gap between the two placed rects but
        // spans the same horizontal cells.
        assert!(!grid.any_intersects(&r(20, 40, 60, 20), &placed));
    }

    #[test]
    fn handles_negative_coordinates() {
        // Multi-monitor setups with the primary in the middle put the
        // virtual desktop's leftmost monitor at negative client coords.
        let mut grid = SpatialGrid::with_capacity(2);
        let placed = vec![r(-100, -50, 40, 40)];
        grid.insert(0, &placed[0]);
        assert!(grid.any_intersects(&r(-90, -40, 20, 20), &placed));
        assert!(!grid.any_intersects(&r(200, 200, 20, 20), &placed));
    }
}

#[cfg(test)]
mod leader_tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> Rect {
        Rect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn endpoints_for_badge_above_target_meet_at_facing_edges() {
        // Badge sits directly above the element with a vertical gap.
        let badge = rect(100, 50, 140, 70);
        let target = rect(100, 100, 200, 200);
        let (start, end) = leader_endpoints(&badge, &target);
        // Start should leave the bottom of the badge…
        assert_eq!(start.y, 70);
        // …and land on the top of the target.
        assert_eq!(end.y, 100);
        // X stays inside the horizontal overlap.
        assert!(start.x >= 100 && start.x <= 140);
        assert!(end.x >= 100 && end.x <= 140);
    }

    #[test]
    fn endpoints_for_badge_inside_target_collapse_axes() {
        // Badge sits in the top-left of the target — overlapping on both
        // axes. The painter skips drawing in this case, but
        // `leader_endpoints` should still return non-degenerate points
        // for any caller that asks (no panics, in particular).
        let badge = rect(100, 100, 140, 120);
        let target = rect(100, 100, 300, 300);
        let (start, end) = leader_endpoints(&badge, &target);
        // Both x and y axes overlap, so start == end (zero-length line).
        assert_eq!(start.x, end.x);
        assert_eq!(start.y, end.y);
    }

    #[test]
    fn arrowhead_tip_lands_on_end_point() {
        let start = Point { x: 0, y: 0 };
        let end = Point { x: 100, y: 0 };
        let head = arrowhead_polygon(start, end);
        assert_eq!(head[0].x, 100);
        assert_eq!(head[0].y, 0);
        // The other two points form the back of the triangle, behind the tip.
        assert!(head[1].x < 100);
        assert!(head[2].x < 100);
    }

    #[test]
    fn arrowhead_for_diagonal_keeps_tip_at_end() {
        let start = Point { x: 0, y: 0 };
        let end = Point { x: 30, y: 40 };
        let head = arrowhead_polygon(start, end);
        assert_eq!(head[0].x, 30);
        assert_eq!(head[0].y, 40);
    }
}

#[cfg(test)]
mod monitor_tests {
    use super::*;

    fn monitor(id: u64, x: i32, y: i32, width: i32, height: i32) -> Monitor {
        Monitor {
            id: MonitorId(id),
            bounds: Bounds {
                x,
                y,
                width,
                height,
            },
            scale: 1.0,
        }
    }

    fn bounds(x: i32, y: i32, width: i32, height: i32) -> Bounds {
        Bounds {
            x,
            y,
            width,
            height,
        }
    }

    fn hint(x: i32, y: i32, w: i32, h: i32, label: &str) -> Hint {
        Hint {
            bounds: bounds(x, y, w, h),
            label: label.to_string(),
            extra: None,
        }
    }

    /// The owner's desk: a portrait monitor left of the primary, and a
    /// 4K to the right, all top-aligned at y = 0.
    fn desk() -> Vec<Monitor> {
        vec![
            monitor(1, 0, 0, 3440, 1440),
            monitor(2, -1050, 0, 1050, 1680),
            monitor(3, 3440, 0, 3840, 2160),
        ]
    }

    #[test]
    fn a_target_goes_to_the_monitor_holding_most_of_it() {
        let m = desk();
        // Inside the primary.
        assert_eq!(monitor_of(&bounds(100, 100, 50, 20), &m), Some(0));
        // Straddles primary and 4K, mostly on the 4K.
        assert_eq!(monitor_of(&bounds(3400, 100, 200, 20), &m), Some(2));
        // Mostly on the primary.
        assert_eq!(monitor_of(&bounds(3300, 100, 200, 20), &m), Some(0));
    }

    #[test]
    fn negative_coordinates_find_the_left_monitor() {
        assert_eq!(monitor_of(&bounds(-500, -100, 80, 30), &desk()), Some(1));
    }

    #[test]
    fn a_target_on_no_monitor_goes_to_the_nearest() {
        let m = desk();
        // Below the primary (which ends at 1440), above nothing.
        assert_eq!(monitor_of(&bounds(1000, 1500, 40, 20), &m), Some(0));
        // Far left of the portrait monitor.
        assert_eq!(monitor_of(&bounds(-3000, 0, 40, 20), &m), Some(1));
    }

    #[test]
    fn a_zero_size_target_uses_where_it_is() {
        assert_eq!(monitor_of(&bounds(3500, 10, 0, 0), &desk()), Some(2));
    }

    #[test]
    fn equal_overlap_goes_to_the_first_listed() {
        let m = vec![monitor(1, 0, 0, 100, 100), monitor(2, 100, 0, 100, 100)];
        assert_eq!(monitor_of(&bounds(90, 10, 20, 10), &m), Some(0));
    }

    #[test]
    fn no_monitors_means_no_monitor() {
        assert_eq!(monitor_of(&bounds(0, 0, 10, 10), &[]), None);
        assert!(assign(&[hint(0, 0, 10, 10, "a")], &[]).is_empty());
    }

    #[test]
    fn assign_groups_in_monitor_order_and_skips_empty_monitors() {
        let hints = [
            hint(3600, 100, 30, 20, "a"), // 4K
            hint(100, 100, 30, 20, "b"),  // primary
            hint(3700, 200, 30, 20, "c"), // 4K
        ];
        assert_eq!(
            assign(&hints, &desk()),
            vec![(MonitorId(1), vec![1]), (MonitorId(3), vec![0, 2])]
        );
    }

    #[test]
    fn badges_stay_on_their_targets_monitor() {
        // A target at the primary's right edge: its badge must not spill
        // onto the 4K, and one at the 4K's left edge not back.
        let m = desk();
        let hints = [hint(3420, 300, 20, 20, "a"), hint(3440, 300, 20, 20, "b")];
        let laid = lay_out_estimated(&hints, &LayoutStyle::windows(), 0, 0, &m);
        assert!(laid[0].badge_rect.right <= 3440, "{:?}", laid[0].badge_rect);
        assert!(laid[1].badge_rect.left >= 3440, "{:?}", laid[1].badge_rect);
    }

    #[test]
    fn results_come_back_in_hint_order() {
        let hints = [
            hint(3600, 100, 30, 20, "a"),
            hint(100, 100, 30, 20, "b"),
            hint(-500, 100, 30, 20, "c"),
        ];
        let laid = lay_out_estimated(&hints, &LayoutStyle::elements(), -1050, 0, &desk());
        let labels: Vec<&str> = laid.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels, ["a", "b", "c"]);
    }

    #[test]
    fn one_monitor_lays_out_as_a_single_pass() {
        // Grouping must not change anything when every hint is on one
        // monitor: same as laying out the whole list against it.
        let m = [monitor(1, 0, 0, 1920, 1080)];
        let hints: Vec<Hint> = (0..40)
            .map(|i| hint((i % 8) * 37, 50 + (i / 8) * 11, 30, 10, &format!("{i}")))
            .collect();
        for style in [LayoutStyle::elements(), LayoutStyle::windows()] {
            let metrics = TextMetrics::estimate(&style);
            let grouped = lay_out_on_monitors(&hints, &style, metrics, 0, 0, &m);
            let single = lay_out(&hints, &style, metrics, 0, 0, Some(Rect::from(m[0].bounds)));
            let rects = |l: &[LaidHint]| -> Vec<(Rect, Option<Rect>, Option<Tail>)> {
                l.iter()
                    .map(|h| (h.badge_rect, h.extra_rect, h.tail))
                    .collect()
            };
            assert_eq!(rects(&grouped), rects(&single));
        }
    }

    #[test]
    fn crowded_targets_on_two_monitors_never_overlap_across_them() {
        let m = desk();
        // Dense rows straddling the primary / 4K seam.
        let hints: Vec<Hint> = (0..60)
            .map(|i| {
                hint(
                    3380 + (i % 6) * 20,
                    100 + (i / 6) * 12,
                    18,
                    10,
                    &format!("{i}"),
                )
            })
            .collect();
        let laid = lay_out_estimated(&hints, &LayoutStyle::elements(), 0, 0, &m);
        for (h, l) in hints.iter().zip(&laid) {
            let on = Rect::from(m[monitor_of(&h.bounds, &m).unwrap()].bounds);
            assert!(
                rect_inside_monitor(&l.badge_rect, &on),
                "{} left its monitor: {:?}",
                l.label,
                l.badge_rect
            );
        }
    }
}

#[cfg(test)]
mod stacking_tests {
    use super::*;

    fn hint(x: i32, y: i32, w: i32, h: i32, label: &str) -> Hint {
        Hint {
            bounds: Bounds {
                x,
                y,
                width: w,
                height: h,
            },
            label: label.to_string(),
            extra: None,
        }
    }

    #[test]
    fn stacking_ignores_badges_on_the_next_monitor() {
        // Window-style badges for targets straddling a seam at x = 1000:
        // the left monitor's stack must come out the same whether or not
        // the right monitor has badges of its own near the seam.
        let style = LayoutStyle::windows();
        let metrics = TextMetrics::estimate(&style);
        let left = Rect {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 1000,
        };
        let crowd: Vec<Hint> = (0..6)
            .map(|i| hint(960, 100, 80, 40, &format!("l{i}")))
            .collect();
        let alone = lay_out(&crowd, &style, metrics, 0, 0, Some(left));
        for h in &alone {
            assert!(
                rect_inside_monitor(&h.badge_rect, &left),
                "{:?}",
                h.badge_rect
            );
        }
        // Stacked rows never start beyond the monitor's right edge.
        assert!(alone.iter().all(|h| h.badge_rect.right <= 1000));
    }
}

#[cfg(test)]
mod retype_tests {
    use super::*;

    const LABELS: [&str; 4] = ["aa", "ab", "ba", "bb"];

    #[test]
    fn narrowing_the_matches_redraws() {
        assert_eq!(retype(LABELS, "", "a"), Retype::Redraw);
        assert_eq!(retype(LABELS, "a", "ab"), Retype::Redraw);
    }

    #[test]
    fn a_monitor_left_with_no_match_hides() {
        assert_eq!(retype(LABELS, "", "c"), Retype::Hide);
        assert_eq!(retype(LABELS, "a", "ac"), Retype::Hide);
    }

    #[test]
    fn the_same_matches_keep_the_frame() {
        // Only "ba"/"bb" start with "b"; on a monitor whose labels are
        // all "b…", typing "b" changes nothing there.
        assert_eq!(retype(["ba", "bb"], "", "b"), Retype::Keep);
    }

    #[test]
    fn backspace_widens_and_redraws() {
        assert_eq!(retype(LABELS, "ab", "a"), Retype::Redraw);
        assert_eq!(retype(LABELS, "c", ""), Retype::Redraw);
    }

    #[test]
    fn style_scales_per_monitor() {
        let s = LayoutStyle::elements().scaled_for_dpi(1.5);
        assert_eq!((s.font_height, s.padding_x, s.padding_y), (20, 5, 2));
        let w = LayoutStyle::windows().scaled_for_dpi(1.5);
        assert_eq!((w.font_height, w.padding_x, w.padding_y), (45, 18, 9));
        assert_eq!(
            LayoutStyle::elements().scaled_for_dpi(1.0),
            LayoutStyle::elements()
        );
    }
}
