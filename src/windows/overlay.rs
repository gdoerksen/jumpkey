//! Win32-native hint overlay.
//!
//! [`PickOverlay`] draws a styled label per hint in transparent,
//! always-on-top, layered popup windows that never take focus: one per
//! monitor that has labels (roadmap step 7a), each sized to its monitor,
//! with labels scaled for that monitor's display scaling.
//!
//! Callers supply a `Vec<Hint>` (each with a screen-space rect, a label,
//! and optional "extra" disambiguation text) plus a [`HintStyle`] preset.
//! The overlay knows nothing about what the hints point at; the pick
//! machine matches the typed keys and maps a label back to its element
//! or window.
//!
//! Where each badge goes is decided in the core
//! ([`crate::app::layout`]): hints are grouped by monitor, and badges
//! dodge each other and stay on their monitor. This module measures the
//! label font, draws the result, and hands it to Windows.
//!
//! Transparency is implemented with the modern, fast path:
//! `UpdateLayeredWindow(ULW_ALPHA)` driven by a pre-composed 32-bit ARGB
//! DIB. Pixels with `alpha == 0` are fully transparent (no color-key
//! tax, no per-paint magenta fill); badge pixels carry per-pixel alpha
//! that DWM blends directly. Opacity is baked into those pixels: badge
//! fills, borders and leaders are translucent, while label glyphs
//! (rasterised once per pick by [`super::label_text`]) stay opaque.
//! A monitor's window, DIB and memory DC are created the first time a
//! pick puts labels on it and reused for the life of the process.

use std::collections::HashMap;
use std::ffi::c_void;

use anyhow::{anyhow, Context, Result};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFO,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClassInfoExW, LoadCursorW, RegisterClassExW,
    SetForegroundWindow, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW,
    HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::label_text::{Coverage, Font, LabelText, Role, TextItem};
use crate::Bounds;

const CLASS_NAME: PCWSTR = w!("JumpkeyOverlayClass");
const WINDOW_TITLE: PCWSTR = w!("Jumpkey Overlay");

pub use crate::app::hints::{Hint, PickModifier};
pub use crate::app::layout::BadgeShape;
use crate::app::layout::{
    arrowhead_polygon, assign, lay_out_on_monitors, leader_endpoints, retype, CalloutGeom,
    LaidHint, LayoutStyle, Monitor, MonitorId, Point, Rect, Retype, Tail, TailDir, TextMetrics,
};

/// Visual presets for the overlay. The element and window pickers use
/// different sizing/colors so the user can tell at a glance which mode
/// they're in.
#[derive(Debug, Clone, Copy)]
pub struct HintStyle {
    /// Sizes and placement rules (font height, padding, anchor
    /// preference, shape).
    pub layout: LayoutStyle,
    /// Background fill of the matchable badge.
    pub badge_bg: COLORREF,
    /// Text color for the matchable badge.
    pub badge_fg: COLORREF,
    /// Border color for both pills.
    pub border: COLORREF,
    /// Background fill of the optional extra/title pill. Ignored when no
    /// hint has an `extra`.
    pub extra_bg: COLORREF,
    /// Text color for the optional extra/title pill.
    pub extra_fg: COLORREF,
    /// Window-wide opacity for badges (0..=255). 255 = fully opaque,
    /// values around 200-230 let the underlying UI bleed through enough
    /// to see what the badge is sitting on. The transparent color-key
    /// pixels remain fully see-through regardless of this value.
    pub badge_opacity: u8,
    /// Draw a 1px text shadow behind labels for extra contrast on
    /// busy/light backgrounds. Off by default — most styles already
    /// have enough contrast between badge_bg and badge_fg.
    pub text_shadow: bool,
    /// Draw a thin connector line + arrowhead from each badge to the
    /// element it represents. Helps disambiguate badges that are placed
    /// near (but not on) their target — e.g. when collision resolution
    /// pushed the badge into `OutsideTop` above the
    /// element. We always render the arrow when the geometry is long
    /// enough to be readable; degenerate cases (badge fully overlapping
    /// the element) skip it automatically.
    pub show_leader: bool,
    /// Pen color for the leader line + arrowhead. Independent of
    /// `badge_bg` so the leader can stay legible on backgrounds that
    /// would otherwise wash out a translucent badge.
    pub leader_color: COLORREF,
}

impl HintStyle {
    /// Compact "vimium-style" corner badges meant to sit *inside* the
    /// top-left corner of small UI controls without obscuring the rest
    /// of the control. Tuned for dense screens (multi-monitor + busy
    /// app like Cursor / VS Code) where the previous "above the
    /// control" placement produced a wall of overlapping badges.
    ///
    /// Three deliberate departures from the v0.4.0 preset:
    ///
    /// 1. **Smaller font and padding** — the badge has to fit inside
    ///    the click target's corner, so it must shrink to ~13px and use
    ///    1-2px of padding.
    /// 2. **Lower opacity (~76%)** — the user needs to read the
    ///    underlying icon/label *through* the badge before committing.
    ///    230/255 was almost fully opaque; 195 keeps text legible while
    ///    the control's own glyph still bleeds through.
    /// 3. **Inside-anchor preferred** — `TopLeft` is tried first so the
    ///    badge sits in the corner of its element. The leader-line
    ///    renderer auto-skips the connector when the badge is inside
    ///    the target, so the visual is just `[a]` in the corner with
    ///    the element outlined.
    pub fn elements() -> Self {
        Self {
            layout: LayoutStyle::elements(),
            badge_bg: COLORREF(0x0000E5FF), // BGR yellow
            badge_fg: COLORREF(0x00000000),
            border: COLORREF(0x00202020),
            extra_bg: COLORREF(0x00202020),
            extra_fg: COLORREF(0x00FFFFFF),
            // ~76% opaque: small enough to see through, large enough to
            // stay readable on busy backgrounds. Trades a little
            // legibility for a dramatically calmer overlay.
            badge_opacity: 195,
            // Off: the 1px offset copy smeared the glyphs and made the
            // labels look soft. `examples/label_compare.rs` renders the
            // side-by-side comparison this was decided from.
            text_shadow: false,
            show_leader: true,
            // Same dark grey as the badge border — visually subordinate to
            // the badge itself but contrasts well against typical app UIs.
            leader_color: COLORREF(0x00202020),
        }
    }

    /// Larger badges with a distinct accent color and a dark "title pill"
    /// for the window name. Used by the window picker so the user
    /// instantly sees what each badge maps to even when two windows are
    /// maximized on the same monitor.
    pub fn windows() -> Self {
        Self {
            layout: LayoutStyle::windows(),
            badge_bg: COLORREF(0x00FFAA33), // BGR teal-blue accent
            badge_fg: COLORREF(0x00FFFFFF),
            border: COLORREF(0x00101010),
            extra_bg: COLORREF(0x00202020), // dark gray
            extra_fg: COLORREF(0x00FFFFFF),
            // Slightly more opaque than the element picker — the window
            // badges are large and we'd rather lose a hair of see-through
            // than risk the title pill text smudging into a desktop image.
            badge_opacity: 240,
            text_shadow: false,
            // Window badges already include a title pill spelling out
            // exactly which window each one maps to, so the leader line
            // is just visual noise here — turn it off by default.
            show_leader: false,
            leader_color: COLORREF(0x00101010),
        }
    }

    /// Scale font and padding by a monitor DPI factor (1.0 = 96 DPI).
    /// Factors at or below 1.0 leave the style unchanged.
    pub fn scaled_for_dpi(mut self, scale: f32) -> Self {
        self.layout = self.layout.scaled_for_dpi(scale);
        self
    }

    /// Build the element-picker style, overriding any non-empty colors
    /// from the user config. Empty strings keep the hardcoded defaults so
    /// users can override one swatch at a time without filling out every
    /// field in `config.toml`.
    pub fn elements_from_config(c: &crate::config::BadgeColors) -> Self {
        let mut style = Self::elements();
        apply_color_override(&mut style.badge_bg, &c.badge_bg);
        apply_color_override(&mut style.badge_fg, &c.badge_fg);
        apply_color_override(&mut style.border, &c.border);
        apply_color_override(&mut style.leader_color, &c.leader_color);
        apply_opacity_override(&mut style.badge_opacity, c.opacity);
        if let Some(show) = c.show_leader {
            style.show_leader = show;
        }
        style.layout.font_height = configured_font_height(
            c.font_size,
            style.layout.font_height,
            primary_monitor_dpi_scale(),
        );
        apply_shape_override(&mut style.layout.shape, &c.shape);
        style
    }

    /// Like [`Self::elements_from_config`] but for the window picker.
    pub fn windows_from_config(c: &crate::config::BadgeColors) -> Self {
        let mut style = Self::windows();
        apply_color_override(&mut style.badge_bg, &c.badge_bg);
        apply_color_override(&mut style.badge_fg, &c.badge_fg);
        apply_color_override(&mut style.border, &c.border);
        apply_color_override(&mut style.leader_color, &c.leader_color);
        apply_opacity_override(&mut style.badge_opacity, c.opacity);
        if let Some(show) = c.show_leader {
            style.show_leader = show;
        }
        style.layout.font_height = configured_font_height(
            c.font_size,
            style.layout.font_height,
            primary_monitor_dpi_scale(),
        );
        apply_shape_override(&mut style.layout.shape, &c.shape);
        style
    }
}

/// Convert a 0..=100 percent value from config into a 0..=255 alpha byte.
/// `0` is treated as "use the preset default" so users who never touch the
/// field don't end up with invisible badges.
fn apply_opacity_override(target: &mut u8, percent: u8) {
    if percent == 0 {
        return;
    }
    let clamped = percent.min(100) as u32;
    *target = (clamped * 255 / 100) as u8;
}

fn apply_shape_override(target: &mut BadgeShape, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    match BadgeShape::from_config(value) {
        Some(shape) => *target = shape,
        None => tracing::warn!(value = %value, "unknown badge shape in config; keeping default"),
    }
}

fn apply_color_override(target: &mut COLORREF, hex: &str) {
    if hex.trim().is_empty() {
        return;
    }
    match parse_hex_color(hex) {
        Ok(c) => *target = c,
        Err(e) => {
            tracing::warn!(value = %hex, error = ?e, "invalid color in config; keeping default");
        }
    }
}

/// Parse `"#RRGGBB"` or `"#RGB"` (with or without the `#`) into a
/// Win32 [`COLORREF`]. Win32 stores colors as `0x00BBGGRR`, so we swap
/// the byte order from web-style RGB.
pub fn parse_hex_color(s: &str) -> anyhow::Result<COLORREF> {
    let trimmed = s.trim().trim_start_matches('#');
    let (r, g, b) = match trimmed.len() {
        6 => {
            let r = u8::from_str_radix(&trimmed[0..2], 16)?;
            let g = u8::from_str_radix(&trimmed[2..4], 16)?;
            let b = u8::from_str_radix(&trimmed[4..6], 16)?;
            (r, g, b)
        }
        3 => {
            let r = u8::from_str_radix(&trimmed[0..1], 16)? * 0x11;
            let g = u8::from_str_radix(&trimmed[1..2], 16)? * 0x11;
            let b = u8::from_str_radix(&trimmed[2..3], 16)? * 0x11;
            (r, g, b)
        }
        _ => anyhow::bail!("hex color must be #RGB or #RRGGBB, got '{s}'"),
    };
    let bgr = ((b as u32) << 16) | ((g as u32) << 8) | (r as u32);
    Ok(COLORREF(bgr))
}

struct OverlayState {
    laid: Vec<LaidHint>,
    style: HintStyle,
    /// The typed prefix (the pick machine's matcher decides it); hints
    /// that don't start with it are hidden.
    typed: String,
    /// Rasterised label (and extra-pill title) text, parallel to `laid`.
    /// Built once at pick start; frames just composite the masks.
    text: Vec<HintText>,
    /// Callout dimensions, `Some` when `style.shape` is `Callout`.
    callout_geom: Option<CalloutGeom>,
    /// Pre-rendered callout bodies (shape + gradient + border + shadow),
    /// one per distinct size/tail combination in `laid`. Built once at
    /// pick start so keystroke re-renders only blit.
    sprites: HashMap<SpriteKey, Sprite>,
}

/// Glyph coverage for one hint, with where each mask goes in the DIB.
#[derive(Default)]
struct HintText {
    label: Coverage,
    label_at: (i32, i32),
    extra: Option<(Coverage, (i32, i32))>,
}

/// Shrink `r` by `dx` on the left/right and `dy` on the top/bottom.
fn inset(r: &Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right - dx,
        bottom: r.bottom - dy,
    }
}

impl OverlayState {
    unsafe fn new(
        hints: Vec<Hint>,
        style: HintStyle,
        origin_x: i32,
        origin_y: i32,
        monitors: &[Monitor],
        text: &mut LabelText,
    ) -> Self {
        let metrics = measure_text(&style, text);
        let laid =
            lay_out_on_monitors(&hints, &style.layout, metrics, origin_x, origin_y, monitors);
        let callout_geom = style.layout.callout_geom_if_enabled();
        let text = Self::rasterize_text(&laid, &style, callout_geom, text);
        let mut sprites = HashMap::new();
        if let Some(g) = callout_geom {
            for h in laid.iter().filter(|h| h.callout) {
                sprites.entry(SpriteKey::for_hint(h)).or_insert_with(|| {
                    build_callout_sprite(
                        h.badge_rect.right - h.badge_rect.left,
                        h.badge_rect.bottom - h.badge_rect.top,
                        g,
                        h.tail,
                        style.badge_bg,
                        style.border,
                        style.badge_opacity,
                    )
                });
            }
        }
        Self {
            laid,
            style,
            typed: String::new(),
            text,
            callout_geom,
            sprites,
        }
    }

    /// Box the label text is centred in: inside the padding for rect
    /// badges, clear of the rounded corners and border for callouts.
    fn label_rect(style: &HintStyle, geom: Option<CalloutGeom>, laid: &LaidHint) -> Rect {
        match (geom, laid.callout) {
            (Some(g), true) => inset(&laid.badge_rect, g.radius, 1),
            _ => inset(
                &laid.badge_rect,
                style.layout.padding_x,
                style.layout.padding_y,
            ),
        }
    }

    /// Rasterise every hint's text in one pass.
    fn rasterize_text(
        laid: &[LaidHint],
        style: &HintStyle,
        geom: Option<CalloutGeom>,
        text: &mut LabelText,
    ) -> Vec<HintText> {
        let mut items = Vec::with_capacity(laid.len());
        let mut at = Vec::with_capacity(laid.len());
        fn item<'a>(text: &'a str, font: Font, r: &Rect) -> TextItem<'a> {
            TextItem {
                text,
                font,
                w: r.right - r.left,
                h: r.bottom - r.top,
            }
        }
        for h in laid {
            let r = Self::label_rect(style, geom, h);
            items.push(item(&h.label, label_font(style), &r));
            at.push((r.left, r.top));
            if let (Some(er), Some(extra)) = (&h.extra_rect, &h.extra) {
                let r = inset(er, style.layout.padding_x, style.layout.padding_y);
                items.push(item(extra, extra_font(style), &r));
                at.push((r.left, r.top));
            }
        }
        let mut masks = text.rasterize(&items).into_iter().zip(at);
        laid.iter()
            .map(|h| {
                let (label, label_at) = masks.next().expect("one mask per label");
                let extra = h
                    .extra_rect
                    .and(h.extra.as_ref())
                    .map(|_| masks.next().expect("one mask per title"));
                HintText {
                    label,
                    label_at,
                    extra,
                }
            })
            .collect()
    }

    /// Composite a text mask in `color`, with the optional 1px shadow.
    unsafe fn draw_text_mask(
        &self,
        bits: *mut u8,
        dib_w: i32,
        dib_h: i32,
        cov: &Coverage,
        (x, y): (i32, i32),
        color: COLORREF,
    ) {
        if self.style.text_shadow {
            // Dark grey rather than black so it reads as depth, not as a
            // second character.
            blit_coverage(bits, dib_w, dib_h, cov, x + 1, y + 1, COLORREF(0x00404040));
        }
        blit_coverage(bits, dib_w, dib_h, cov, x, y, color);
    }

    /// Render the current state into the supplied off-screen ARGB DIB,
    /// then atomically push the result to DWM via UpdateLayeredWindow.
    /// No WM_PAINT round-trip; no magenta color-key tax.
    unsafe fn render_to_dib(
        &self,
        hwnd: HWND,
        mem_dc: HDC,
        bits: *mut u8,
        width: i32,
        height: i32,
    ) {
        // Reset the DIB to fully transparent. memset on a contiguous
        // BGRA buffer is cheaper than per-pixel iteration and matches
        // what the kernel does internally for fresh DIB sections.
        if !bits.is_null() && width > 0 && height > 0 {
            std::ptr::write_bytes(bits, 0, (width as usize) * (height as usize) * 4);
        }

        self.draw_all(bits, width, height);

        // Hand the finished frame to DWM. Opacity is already baked into
        // each pixel (badge fills, borders and leaders are translucent,
        // glyphs are not), so the window itself is composited unfaded.
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = windows::Win32::Foundation::SIZE {
            cx: width,
            cy: height,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let _ = UpdateLayeredWindow(
            hwnd,
            HDC::default(),
            None,
            Some(&size as *const _),
            mem_dc,
            Some(&src_pt as *const _),
            COLORREF(0),
            Some(&blend as *const _),
            ULW_ALPHA,
        );
    }

    /// Draw every visible hint into an already-cleared DIB. Split out of
    /// [`Self::render_to_dib`] so the benchmarks can time our drawing
    /// without the full-surface clear or the DWM hand-off.
    unsafe fn draw_all(&self, bits: *mut u8, width: i32, height: i32) {
        for (laid, text) in self.laid.iter().zip(&self.text) {
            self.draw_hint(bits, width, height, laid, text);
        }
    }

    unsafe fn draw_hint(
        &self,
        bits: *mut u8,
        dib_w: i32,
        dib_h: i32,
        laid: &LaidHint,
        text: &HintText,
    ) {
        // Hide hints whose label doesn't match the typed prefix.
        let typed = self.typed.as_str();
        if !typed.is_empty() && !laid.label.starts_with(typed) {
            return;
        }

        // -- leader outline + connector arrow (drawn first so the badge
        //    paints on top) --
        //
        // A callout's tail already points at its element, so the outline
        // and connector are only for tail-less badges.
        if self.style.show_leader && laid.tail.is_none() {
            self.draw_leader_dib(bits, dib_w, dib_h, laid);
        }

        if let (Some(_), true) = (self.callout_geom, laid.callout) {
            if let Some(sprite) = self.sprites.get(&SpriteKey::for_hint(laid)) {
                let body = &laid.badge_rect;
                blit_sprite(
                    bits,
                    dib_w,
                    dib_h,
                    sprite,
                    body.left - sprite.body_x,
                    body.top - sprite.body_y,
                );
                self.draw_text_mask(
                    bits,
                    dib_w,
                    dib_h,
                    &text.label,
                    text.label_at,
                    self.style.badge_fg,
                );
                return;
            }
        }

        // -- matchable badge --
        //
        // Fill and border carry the badge opacity; the label goes on top
        // at full opacity so it stays crisp on a see-through badge.
        let a = self.style.badge_opacity;
        fill_rect_argb(
            bits,
            dib_w,
            dib_h,
            &laid.badge_rect,
            premul(self.style.badge_bg, a),
        );
        frame_rect_argb(
            bits,
            dib_w,
            dib_h,
            &laid.badge_rect,
            premul(self.style.border, a),
        );
        self.draw_text_mask(
            bits,
            dib_w,
            dib_h,
            &text.label,
            text.label_at,
            self.style.badge_fg,
        );

        // -- optional extra pill --
        if let (Some(extra_rect), Some((cov, at))) = (&laid.extra_rect, &text.extra) {
            fill_rect_argb(
                bits,
                dib_w,
                dib_h,
                extra_rect,
                premul(self.style.extra_bg, a),
            );
            frame_rect_argb(bits, dib_w, dib_h, extra_rect, premul(self.style.border, a));
            self.draw_text_mask(bits, dib_w, dib_h, cov, *at, self.style.extra_fg);
        }
    }

    /// Visually associate the badge with its click target.
    ///
    /// Two complementary signals — both gated on
    /// [`HintStyle::show_leader`]:
    ///
    /// 1. **Target outline.** A 1px frame around the element in the
    ///    leader color. Always drawn (when the feature is on), so the
    ///    user can see at a glance which underlying control each badge
    ///    represents — even when the badge sits in the corner of a
    ///    large button and a connector line would degenerate to a stub.
    /// 2. **Connector arrow.** A line + filled triangular arrowhead
    ///    from the badge to the element. Only drawn when the badge is
    ///    visibly offset from the element (smart positioning kicked
    ///    the badge off the control to dodge a collision); for badges
    ///    that already sit inside the element the outline alone is the
    ///    cleaner visual.
    unsafe fn draw_leader_dib(&self, bits: *mut u8, dib_w: i32, dib_h: i32, laid: &LaidHint) {
        let badge = &laid.badge_rect;
        let target = &laid.target_rect;

        // Outline the target rect in the badge background color so the
        // badge↔target association is immediate (yellow badge = yellow
        // box around its element). Drawn directly into the DIB so it's
        // at the badge opacity, like the badge itself.
        // Callouts never outline their target: they point with their
        // tail, and a tail-less fallback callout gets just the connector
        // below. Rect badges (incl. extra-pill hints in callout mode) do.
        if !laid.callout {
            let c = premul(self.style.badge_bg, self.style.badge_opacity);
            frame_rect_argb(bits, dib_w, dib_h, target, c);
        }

        // Connector arrow only when the badge is meaningfully detached
        // from its target. When the badge sits inside the target the
        // outline already does the job and a tiny in-element arrow
        // just adds noise.
        let badge_inside_target = badge.left >= target.left
            && badge.right <= target.right
            && badge.top >= target.top
            && badge.bottom <= target.bottom;
        if !badge_inside_target {
            let (start, end) = leader_endpoints(badge, target);
            let dx = end.x - start.x;
            let dy = end.y - start.y;
            let len_sq = dx * dx + dy * dy;
            // Anything shorter than ~6px reads as a stray pixel rather
            // than an arrow — skip the connector but keep the outline.
            if len_sq >= 36 {
                let c = premul(self.style.leader_color, self.style.badge_opacity);
                draw_line_argb(bits, dib_w, dib_h, start.x, start.y, end.x, end.y, c);
                let head = arrowhead_polygon(start, end);
                fill_triangle_argb(bits, dib_w, dib_h, &head, c);
            }
        }
    }
}

/// Every display, with its bounds and scaling, in enumeration order.
/// One call per pick: well under 1 ms.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(
        monitor: HMONITOR,
        _dc: HDC,
        _clip: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the `Vec` passed below, alive for the call.
        let out = &mut *(data.0 as *mut Vec<Monitor>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let r = info.rcMonitor;
            out.push(Monitor {
                id: MonitorId(monitor.0 as usize as u64),
                bounds: Bounds {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
                scale: dpi_x as f32 / 96.0,
            });
        }
        BOOL(1)
    }
    let mut out: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only runs during this call, while `out` lives.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(add),
            LPARAM(&mut out as *mut Vec<Monitor> as isize),
        );
    }
    out
}

/// The label height at 100 % that a config `font_size` means, for a
/// style whose preset height is `preset`.
///
/// `0` is the preset. Any other size is the size at 100 %, scaled per
/// monitor like the preset, with one exception: Settings before 0.6
/// saved the size it suggested for the primary monitor (the preset
/// times that monitor's scaling) on every save, so that exact value
/// still means the preset rather than being scaled a second time.
pub fn configured_font_height(font_size: u8, preset: i32, primary_scale: f32) -> i32 {
    if font_size == 0 || font_size_pinned_by_old_settings(font_size, preset, primary_scale) {
        preset
    } else {
        font_size as i32
    }
}

/// Is `font_size` the size older Settings saved for the primary
/// monitor's scaling, rather than one the user chose (see
/// [`configured_font_height`])? Only on a scaled primary: at 100 % the
/// saved value was the preset itself.
pub fn font_size_pinned_by_old_settings(font_size: u8, preset: i32, primary_scale: f32) -> bool {
    primary_scale > 1.0 && font_size as i32 == (preset as f32 * primary_scale).round() as i32
}

/// Whether Settings should show a picker's size as "Auto": `0`, or a
/// size older Settings pinned (see [`configured_font_height`]).
pub fn font_size_is_auto(font_size: u8, preset: i32) -> bool {
    font_size == 0
        || font_size_pinned_by_old_settings(font_size, preset, primary_monitor_dpi_scale())
}

/// Scaling of the primary monitor (1.0 = 96 DPI).
pub fn primary_monitor_dpi_scale() -> f32 {
    let monitors = monitors();
    monitors
        .iter()
        .find(|m| m.bounds.x == 0 && m.bounds.y == 0)
        .or(monitors.first())
        .map_or(1.0, |m| m.scale)
}

/// The element badge size Settings shows for "Auto": the preset's size
/// at 100 %, which each monitor scales.
pub fn default_element_font_size() -> i32 {
    HintStyle::elements().layout.font_height
}

/// The window badge size Settings shows for "Auto" (see
/// [`default_element_font_size`]).
pub fn default_window_font_size() -> i32 {
    HintStyle::windows().layout.font_height
}

/// Font for a style's matchable labels.
fn label_font(style: &HintStyle) -> Font {
    Font {
        px: style.layout.font_height,
        role: Role::Label,
    }
}

/// Per-character advances measured from the font the labels are drawn
/// with, so badge widths match the drawn text.
fn measure_text(style: &HintStyle, text: &mut LabelText) -> TextMetrics {
    TextMetrics {
        label_advance: text.advance(label_font(style)),
        extra_advance: text.advance(extra_font(style)),
    }
}

/// Font for a style's extra (window title) pill: ~75% of the label
/// height in regular weight, visible but clearly secondary.
fn extra_font(style: &HintStyle) -> Font {
    Font {
        px: (style.layout.font_height * 3) / 4,
        role: Role::Title,
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // ULW_ALPHA layered windows don't get WM_PAINT for their content
        // (DWM composites directly from the DIB we hand it via
        // UpdateLayeredWindow). Swallow it so DefWindowProcW doesn't try
        // to BeginPaint/EndPaint on the layered surface.
        WM_PAINT => LRESULT(0),
        // WS_EX_TRANSPARENT already sends the mouse through; never
        // activate on a click regardless.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn ensure_class_registered(hinstance: HINSTANCE) -> Result<()> {
    let mut existing = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        ..Default::default()
    };
    if GetClassInfoExW(hinstance, CLASS_NAME, &mut existing).is_ok() {
        return Ok(());
    }
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    let atom = RegisterClassExW(&class);
    if atom == 0 {
        return Err(anyhow!("RegisterClassExW returned 0"));
    }
    Ok(())
}

/// One pick's labels on screen, driven by the main loop: [`show`],
/// [`set_typed`] as the user types, [`hide`]. The overlay never takes
/// focus or the mouse: the app underneath keeps both (menus stay open,
/// the caret stays put), and the keys, and the click, wheel or focus
/// change that cancel a pick, come from the input thread's keyboard and
/// mouse hooks (`crate::windows::input`). The one exception is a target
/// the hooks can't see into (an elevated window): `show(.., activate:
/// true)` then takes focus, so the keys come to jumpkey instead.
///
/// One layered window per monitor that has labels (roadmap step 7a,
/// #12, #32), each with a DIB the size of its monitor, and labels sized
/// for that monitor's scaling. A monitor's window is created the first
/// time a pick puts labels on it and kept for later picks (rebuilt if
/// the monitor moved or changed size); monitors without labels are left
/// alone.
///
/// [`show`]: PickOverlay::show
/// [`set_typed`]: PickOverlay::set_typed
/// [`hide`]: PickOverlay::hide
#[derive(Default)]
pub struct PickOverlay {
    /// One window per monitor a pick has put labels on.
    surfaces: HashMap<MonitorId, MonitorSurface>,
    /// The labels showing, one entry per monitor that has some.
    shown: Vec<ShownMonitor>,
    /// Label rasteriser and font cache, shared by every monitor and kept
    /// across picks so fonts are set up once per size.
    text: Option<LabelText>,
    /// The monitor whose window took focus (`show(.., activate: true)`).
    /// It stays shown while the labels do: hiding it would hand focus
    /// back to the target, whose keys the hooks can't see.
    activated: Option<MonitorId>,
}

/// One monitor's labels while a pick shows them.
struct ShownMonitor {
    monitor: MonitorId,
    state: OverlayState,
    /// Whether its window is showing: hidden while no label on it
    /// matches what's typed.
    visible: bool,
}

impl PickOverlay {
    /// A hidden overlay; nothing is created until [`Self::show`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether labels show.
    pub fn is_shown(&self) -> bool {
        !self.shown.is_empty()
    }

    /// Draw `hints` and show them without taking focus, or taking it
    /// when `activate` (see the type's docs). Replaces labels that
    /// already show. `style` is the size at 100 %; each monitor's labels
    /// are scaled for that monitor.
    pub fn show(&mut self, hints: Vec<Hint>, style: HintStyle, activate: bool) -> Result<()> {
        let shown = self.show_on_monitors(hints, style, activate);
        if shown.is_err() {
            // Nothing half-shown: a monitor's window may have failed after
            // others were laid out.
            self.hide();
        }
        shown
    }

    fn show_on_monitors(
        &mut self,
        hints: Vec<Hint>,
        style: HintStyle,
        activate: bool,
    ) -> Result<()> {
        self.hide();
        if hints.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "telemetry")]
        super::bench_labels::record(hints.iter().map(|h| (h.label.as_str(), &h.bounds)));
        let monitors = monitors();
        if monitors.is_empty() {
            return Err(anyhow!("no monitors to show labels on"));
        }
        // A monitor that went away keeps no window.
        self.surfaces
            .retain(|id, _| monitors.iter().any(|m| m.id == *id));
        let text = self.text.get_or_insert_with(|| {
            // The label renderer (DirectWrite) is set up on the first pick.
            let _s = crate::tel_span!("overlay_create", part = "text").entered();
            LabelText::new()
        });
        {
            let _s = crate::tel_span!("overlay_state", n = hints.len() as u64).entered();
            for (id, indices) in assign(&hints, &monitors) {
                let monitor = *monitors.iter().find(|m| m.id == id).expect("assigned");
                let stale = self
                    .surfaces
                    .get(&id)
                    .is_some_and(|s| s.bounds != monitor.bounds);
                if stale {
                    self.surfaces.remove(&id);
                }
                if let std::collections::hash_map::Entry::Vacant(slot) = self.surfaces.entry(id) {
                    let _s = crate::tel_span!("overlay_create", part = "window").entered();
                    slot.insert(unsafe { MonitorSurface::new(monitor.bounds)? });
                }
                let group: Vec<Hint> = indices.iter().map(|&i| hints[i].clone()).collect();
                let scaled = style.scaled_for_dpi(monitor.scale);
                let b = monitor.bounds;
                let state = unsafe { OverlayState::new(group, scaled, b.x, b.y, &[monitor], text) };
                self.shown.push(ShownMonitor {
                    monitor: id,
                    state,
                    visible: true,
                });
            }
        }
        // Pixels this pick's windows clear and hand to Windows on every
        // full frame (#12): only the monitors with labels.
        crate::tel_record_current!(
            "overlay_px",
            self.shown
                .iter()
                .map(|s| {
                    let b = self.surfaces[&s.monitor].bounds;
                    b.width as u64 * b.height as u64
                })
                .sum::<u64>()
        );
        unsafe {
            {
                let _s = crate::tel_span!("render", monitors = self.shown.len() as u64).entered();
                for shown in &self.shown {
                    self.surfaces[&shown.monitor].render(&shown.state);
                }
            }
            // Pixels handed to DWM (UpdateLayeredWindow) but not yet shown.
            crate::tel_event!("first_ulw");
            {
                let _s = crate::tel_span!(
                    "show",
                    activated = activate,
                    monitors = self.shown.len() as u64
                )
                .entered();
                for shown in &self.shown {
                    self.surfaces[&shown.monitor].show();
                }
                if activate {
                    // Any of jumpkey's windows will do: the keys then reach
                    // the hook. The monitor with the most labels.
                    if let Some(shown) = self.shown.iter().max_by_key(|s| s.state.laid.len()) {
                        self.activated = Some(shown.monitor);
                        let hwnd = self.surfaces[&shown.monitor].hwnd;
                        // Allowed: jumpkey just received the hotkey.
                        let _ = SetForegroundWindow(hwnd);
                        let _ = SetFocus(hwnd);
                    }
                }
            }
            crate::tel_event!("shown");
        }
        Ok(())
    }

    /// Hide the labels that don't start with `typed`. Only monitors
    /// whose visible labels change are redrawn, and a monitor with no
    /// matching label is hidden rather than redrawn.
    // `redrawn` is only recorded with telemetry.
    #[cfg_attr(
        not(feature = "telemetry"),
        allow(unused_variables, unused_assignments)
    )]
    pub fn set_typed(&mut self, typed: &str) {
        if self.shown.iter().all(|s| s.state.typed == typed) {
            return;
        }
        let span = crate::tel_span!("retype", monitors_redrawn = tracing::field::Empty).entered();
        let mut redrawn = 0u64;
        for shown in &mut self.shown {
            let state = &mut shown.state;
            if state.typed == typed {
                continue;
            }
            let need = match retype(
                state.laid.iter().map(|h| h.label.as_str()),
                &state.typed,
                typed,
            ) {
                // The focused window draws empty rather than hide.
                Retype::Hide if self.activated == Some(shown.monitor) => Retype::Redraw,
                need => need,
            };
            state.typed = typed.to_owned();
            let surface = &self.surfaces[&shown.monitor];
            match need {
                Retype::Hide => {
                    if shown.visible {
                        unsafe { surface.hide() };
                        shown.visible = false;
                    }
                }
                // A hidden window (nothing matched) shows again redrawn.
                Retype::Keep if shown.visible => {}
                Retype::Keep | Retype::Redraw => {
                    unsafe { surface.render(&shown.state) };
                    redrawn += 1;
                    if !shown.visible {
                        unsafe { surface.show() };
                        shown.visible = true;
                    }
                }
            }
        }
        crate::tel_record!(span, "monitors_redrawn", redrawn);
    }

    /// Hide the labels (no-op when hidden).
    pub fn hide(&mut self) {
        self.activated = None;
        for shown in self.shown.drain(..) {
            if let Some(surface) = self.surfaces.get(&shown.monitor) {
                unsafe { surface.hide() };
            }
        }
    }
}

impl Drop for PickOverlay {
    fn drop(&mut self) {
        self.hide();
    }
}

/// One monitor's overlay window: a layered HWND covering the monitor, an
/// off-screen ARGB DIB the monitor's size, and a memory DC bound to it.
struct MonitorSurface {
    hwnd: HWND,
    mem_dc: HDC,
    dib: HBITMAP,
    bits: *mut u8,
    /// The monitor it covers, in screen coordinates.
    bounds: Bounds,
}

impl MonitorSurface {
    unsafe fn new(bounds: Bounds) -> Result<Self> {
        // DPI awareness is the process's, set at startup
        // (`crate::windows::ensure_dpi_awareness`).
        let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())?.into();
        ensure_class_registered(hinstance)?;
        let hwnd = CreateWindowExW(
            // NOACTIVATE: showing or clicking never takes focus from the
            // user's app. TRANSPARENT: clicks reach the app underneath
            // (a click cancels the pick through the mouse hook).
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            CLASS_NAME,
            WINDOW_TITLE,
            WS_POPUP,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            None,
            None,
            hinstance,
            None,
        )
        .context("CreateWindowExW failed")?;
        let (mem_dc, dib, bits) = match create_dib_surface(bounds.width, bounds.height) {
            Ok(dib) => dib,
            Err(e) => {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                return Err(e.context("failed to allocate overlay DIB surface"));
            }
        };
        Ok(Self {
            hwnd,
            mem_dc,
            dib,
            bits,
            bounds,
        })
    }

    /// Draw `state` and hand it to DWM.
    unsafe fn render(&self, state: &OverlayState) {
        state.render_to_dib(
            self.hwnd,
            self.mem_dc,
            self.bits,
            self.bounds.width,
            self.bounds.height,
        );
    }

    /// Show without activating, above any topmost window that came up
    /// since the last pick.
    unsafe fn show(&self) {
        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    unsafe fn hide(&self) {
        let _ = ShowWindow(self.hwnd, SW_HIDE);
    }
}

impl Drop for MonitorSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.mem_dc);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}

/// Allocate a top-down 32-bit BGRA DIB section, bind it to a fresh
/// memory DC, and return raw pointers to all three. The caller owns
/// the lifetimes and must DeleteDC + DeleteObject when done.
unsafe fn create_dib_surface(width: i32, height: i32) -> Result<(HDC, HBITMAP, *mut u8)> {
    let screen_dc = GetDC(None);
    let mem_dc = CreateCompatibleDC(screen_dc);
    let _ = ReleaseDC(None, screen_dc);
    if mem_dc.is_invalid() {
        return Err(anyhow!("CreateCompatibleDC returned NULL"));
    }

    // Negative biHeight = top-down, which lines up with our (x, y)
    // pixel-addressing convention so we don't have to flip rows when
    // patching alpha.
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        .context("CreateDIBSection failed")?;
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem_dc);
        return Err(anyhow!("CreateDIBSection returned NULL bits"));
    }
    let _ = SelectObject(mem_dc, HGDIOBJ(dib.0));

    Ok((mem_dc, dib, bits as *mut u8))
}

// -- Direct ARGB rasterization helpers --------------------------------
//
// Everything visible after UpdateLayeredWindow is written straight into
// the DIB as premultiplied BGRA (GDI drawing would leave alpha at 0).
// Colours are converted once with [`premul`], which also bakes in the
// badge opacity.
//
// All of these treat `bits` as a top-down BGRA buffer of `dib_w * dib_h`
// pixels and silently clip writes that fall outside the buffer.

/// `color` at opacity `alpha`, premultiplied, in DIB byte order
/// `[b, g, r, a]` (`COLORREF` is `0x00BBGGRR`, red in the low byte).
fn premul(color: COLORREF, alpha: u8) -> [u8; 4] {
    let c = color.0;
    let ch = |shift: u32| (((c >> shift) & 0xFF) * alpha as u32 + 127) / 255;
    [ch(16) as u8, ch(8) as u8, ch(0) as u8, alpha]
}

/// Write one premultiplied pixel at `(x, y)`.
#[inline]
unsafe fn put_pixel_argb(bits: *mut u8, dib_w: i32, dib_h: i32, x: i32, y: i32, px: [u8; 4]) {
    if x < 0 || y < 0 || x >= dib_w || y >= dib_h || bits.is_null() {
        return;
    }
    let stride = (dib_w as usize) * 4;
    let p = bits.add((y as usize) * stride + (x as usize) * 4);
    std::ptr::copy_nonoverlapping(px.as_ptr(), p, 4);
}

/// Fill `rect ∩ dib` with one premultiplied pixel value. Used for badge
/// fills and the four edges of [`frame_rect_argb`].
unsafe fn fill_rect_argb(bits: *mut u8, dib_w: i32, dib_h: i32, rect: &Rect, px: [u8; 4]) {
    let x0 = rect.left.max(0);
    let y0 = rect.top.max(0);
    let x1 = rect.right.min(dib_w);
    let y1 = rect.bottom.min(dib_h);
    if x0 >= x1 || y0 >= y1 || bits.is_null() {
        return;
    }
    let stride = (dib_w as usize) * 4;
    let value = u32::from_ne_bytes(px);
    for y in y0..y1 {
        let row = bits.add((y as usize) * stride + (x0 as usize) * 4) as *mut u32;
        std::slice::from_raw_parts_mut(row, (x1 - x0) as usize).fill(value);
    }
}

/// Composite glyph coverage `cov` in `color` with its top-left at
/// `(x0, y0)`: premultiplied "over", so glyph pixels end up fully
/// opaque wherever the coverage is full, whatever was underneath.
unsafe fn blit_coverage(
    bits: *mut u8,
    dib_w: i32,
    dib_h: i32,
    cov: &Coverage,
    x0: i32,
    y0: i32,
    color: COLORREF,
) {
    if bits.is_null() || cov.a.is_empty() {
        return;
    }
    let fg = premul(color, 255);
    let stride = (dib_w as usize) * 4;
    let sx0 = (-x0).max(0);
    let sx1 = cov.w.min(dib_w - x0);
    for sy in (-y0).max(0)..cov.h.min(dib_h - y0) {
        let src = &cov.a[(sy * cov.w) as usize..((sy + 1) * cov.w) as usize];
        let row = bits.add(((y0 + sy) as usize) * stride);
        for sx in sx0..sx1 {
            let c = src[sx as usize] as u32;
            if c == 0 {
                continue;
            }
            let p = row.add(((x0 + sx) as usize) * 4);
            let inv = 255 - c;
            for (k, &f) in fg.iter().enumerate() {
                let d = *p.add(k) as u32;
                *p.add(k) = ((f as u32 * c + d * inv + 127) / 255) as u8;
            }
        }
    }
}

/// 1px frame around `rect`, drawn directly into the DIB. Mirrors
/// `FrameRect`'s semantics (rect.right and rect.bottom are exclusive)
/// so callers can keep the same coordinates they used with GDI.
unsafe fn frame_rect_argb(bits: *mut u8, dib_w: i32, dib_h: i32, rect: &Rect, color: [u8; 4]) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let top = Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.top + 1,
    };
    let bottom = Rect {
        left: rect.left,
        top: rect.bottom - 1,
        right: rect.right,
        bottom: rect.bottom,
    };
    let left = Rect {
        left: rect.left,
        top: rect.top,
        right: rect.left + 1,
        bottom: rect.bottom,
    };
    let right = Rect {
        left: rect.right - 1,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    fill_rect_argb(bits, dib_w, dib_h, &top, color);
    fill_rect_argb(bits, dib_w, dib_h, &bottom, color);
    fill_rect_argb(bits, dib_w, dib_h, &left, color);
    fill_rect_argb(bits, dib_w, dib_h, &right, color);
}

/// Bresenham line rasterizer that writes ARGB pixels directly. We use
/// it instead of `LineTo` because GDI line drawing leaves the alpha
/// channel at 0 (so the line would be invisible after
/// UpdateLayeredWindow even though the pixels were written).
#[allow(clippy::too_many_arguments)]
unsafe fn draw_line_argb(
    bits: *mut u8,
    dib_w: i32,
    dib_h: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut x = x0;
    let mut y = y0;
    loop {
        put_pixel_argb(bits, dib_w, dib_h, x, y, color);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// Filled triangle in ARGB via a simple scanline fill. The arrowhead
/// triangles we draw are at most ~7 px on a side, so a barycentric or
/// edge-walk approach would be over-engineering — bounding-box +
/// orientation test is plenty.
unsafe fn fill_triangle_argb(
    bits: *mut u8,
    dib_w: i32,
    dib_h: i32,
    pts: &[Point; 3],
    color: [u8; 4],
) {
    let min_x = pts.iter().map(|p| p.x).min().unwrap_or(0).max(0);
    let max_x = pts.iter().map(|p| p.x).max().unwrap_or(0).min(dib_w - 1);
    let min_y = pts.iter().map(|p| p.y).min().unwrap_or(0).max(0);
    let max_y = pts.iter().map(|p| p.y).max().unwrap_or(0).min(dib_h - 1);
    if min_x > max_x || min_y > max_y {
        return;
    }
    // Edge-function sign test: a point is inside the triangle iff it
    // lies on the same side of all three edges. We pick the convention
    // by sampling the centroid so the test works for both winding
    // orders (the arrowhead helper doesn't guarantee CW vs CCW).
    let edge = |ax: i32, ay: i32, bx: i32, by: i32, cx: i32, cy: i32| -> i32 {
        (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
    };
    let cx = (pts[0].x + pts[1].x + pts[2].x) / 3;
    let cy = (pts[0].y + pts[1].y + pts[2].y) / 3;
    let s0 = edge(pts[0].x, pts[0].y, pts[1].x, pts[1].y, cx, cy);
    let s1 = edge(pts[1].x, pts[1].y, pts[2].x, pts[2].y, cx, cy);
    let s2 = edge(pts[2].x, pts[2].y, pts[0].x, pts[0].y, cx, cy);
    let want_pos = s0 >= 0 && s1 >= 0 && s2 >= 0;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let e0 = edge(pts[0].x, pts[0].y, pts[1].x, pts[1].y, x, y);
            let e1 = edge(pts[1].x, pts[1].y, pts[2].x, pts[2].y, x, y);
            let e2 = edge(pts[2].x, pts[2].y, pts[0].x, pts[0].y, x, y);
            let inside = if want_pos {
                e0 >= 0 && e1 >= 0 && e2 >= 0
            } else {
                e0 <= 0 && e1 <= 0 && e2 <= 0
            };
            if inside {
                put_pixel_argb(bits, dib_w, dib_h, x, y, color);
            }
        }
    }
}

// -- Callout sprites ---------------------------------------------------
//
// A callout (rounded body + tail + border + gradient + drop shadow) is
// rendered once per distinct size/tail into a small premultiplied BGRA
// buffer, then blitted per hint. Edges are anti-aliased from signed
// distances (one evaluation per pixel), and the shadow blur happens at
// build time only, so per-frame cost is a copy plus the label text.

/// Drop-shadow offset (down) and box-blur radius, in pixels.
const SHADOW_OFFSET: i32 = 2;
const SHADOW_BLUR: i32 = 2;
/// Shadow opacity (0..1), as in Homerow's `rgba(0,0,0,0.2)`.
const SHADOW_ALPHA: f32 = 0.2;

/// Cache key: every callout with the same body size and tail placement
/// is pixel-identical apart from its label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SpriteKey {
    w: i32,
    h: i32,
    tail: Option<Tail>,
}

impl SpriteKey {
    fn for_hint(h: &LaidHint) -> Self {
        Self {
            w: h.badge_rect.right - h.badge_rect.left,
            h: h.badge_rect.bottom - h.badge_rect.top,
            tail: h.tail,
        }
    }
}

/// Pre-rendered callout.
struct Sprite {
    w: i32,
    h: i32,
    /// Where the body's top-left sits inside the sprite (the rest is
    /// tail and shadow margin).
    body_x: i32,
    body_y: i32,
    /// Premultiplied BGRA, row-major, `w * h` pixels.
    px: Vec<[u8; 4]>,
    /// Per row, the `[start, end)` columns that aren't fully
    /// transparent, so blits skip empty corners and margins.
    spans: Vec<(i32, i32)>,
}

/// Blend two colors: `t = 0` → `a`, `t = 1` → `b`. Returns floats in
/// 0..=255 in DIB byte order `[b, g, r]` (`COLORREF` is `0x00BBGGRR`,
/// red in the low byte).
fn mix_bgr(a: COLORREF, b: COLORREF, t: f32) -> [f32; 3] {
    let ch = |c: COLORREF, shift: u32| ((c.0 >> shift) & 0xFF) as f32;
    [16, 8, 0].map(|s| ch(a, s) + (ch(b, s) - ch(a, s)) * t)
}

/// Signed distance from `(px, py)` to a rounded box centred at
/// `(cx, cy)` with half-extents `(hw, hh)` and corner radius `r`.
/// Negative inside.
fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hw + r;
    let qy = (py - cy).abs() - hh + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Signed distance to a triangle, as the max of the distances to its
/// three edge lines. Exact inside and along edges (all the
/// anti-aliasing needs); slightly short outside the corners.
fn sd_triangle(px: f32, py: f32, tri: &[(f32, f32); 3]) -> f32 {
    let (cx, cy) = (
        (tri[0].0 + tri[1].0 + tri[2].0) / 3.0,
        (tri[0].1 + tri[1].1 + tri[2].1) / 3.0,
    );
    let mut d = f32::MIN;
    for i in 0..3 {
        let (ax, ay) = tri[i];
        let (bx, by) = tri[(i + 1) % 3];
        let (ex, ey) = (bx - ax, by - ay);
        let len = (ex * ex + ey * ey).sqrt().max(1e-6);
        // Normal pointing away from the centroid.
        let (mut nx, mut ny) = (ey / len, -ex / len);
        if (cx - ax) * nx + (cy - ay) * ny > 0.0 {
            nx = -nx;
            ny = -ny;
        }
        d = d.max((px - ax) * nx + (py - ay) * ny);
    }
    d
}

/// Render a callout body of `body_w` × `body_h` with an optional tail.
/// Colors: vertical gradient derived from `fill` (lighter top, `fill`
/// in the middle, slightly darker bottom), a 1px `border`, and a soft
/// drop shadow underneath.
fn build_callout_sprite(
    body_w: i32,
    body_h: i32,
    g: CalloutGeom,
    tail: Option<Tail>,
    fill: COLORREF,
    border: COLORREF,
    opacity: u8,
) -> Sprite {
    // Whole sprite (fill, border, edges, shadow) at the badge opacity.
    let op = opacity as f32 / 255.0;
    let dir = tail.map(|t| t.dir);
    let th = g.tail_h;
    let margin = |d: TailDir| if dir == Some(d) { th } else { 0 };
    let body_x = SHADOW_BLUR + margin(TailDir::Left);
    let body_y = SHADOW_BLUR + margin(TailDir::Up);
    let w = body_x + body_w + SHADOW_BLUR + margin(TailDir::Right);
    let h = body_y + body_h + SHADOW_BLUR + SHADOW_OFFSET + margin(TailDir::Down);

    let (bx, by, bw, bh) = (body_x as f32, body_y as f32, body_w as f32, body_h as f32);
    let (hw, hh) = (bw / 2.0, bh / 2.0);
    let (cx, cy) = (bx + hw, by + hh);
    let r = g.radius as f32;
    let half = g.tail_half_w as f32;
    let thf = th as f32;
    // Triangle in sprite space. The tip is at the pixel centre of the
    // aimed-at column/row; the base sinks 2px into the body so the
    // union has no seam.
    let tri = tail.map(|t| {
        let o = t.offset as f32 + 0.5;
        match t.dir {
            TailDir::Up => [
                (bx + o, by - thf),
                (bx + o - half, by + 2.0),
                (bx + o + half, by + 2.0),
            ],
            TailDir::Down => [
                (bx + o, by + bh + thf),
                (bx + o - half, by + bh - 2.0),
                (bx + o + half, by + bh - 2.0),
            ],
            TailDir::Left => [
                (bx - thf, by + o),
                (bx + 2.0, by + o - half),
                (bx + 2.0, by + o + half),
            ],
            TailDir::Right => [
                (bx + bw + thf, by + o),
                (bx + bw - 2.0, by + o - half),
                (bx + bw - 2.0, by + o + half),
            ],
        }
    });

    let white = COLORREF(0x00FF_FFFF);
    let black = COLORREF(0);
    let top = mix_bgr(fill, white, 0.6);
    let mid = mix_bgr(fill, fill, 0.0);
    let bottom = mix_bgr(fill, black, 0.1);
    let border_c = mix_bgr(border, border, 0.0);

    let n = (w * h) as usize;
    let mut shape_a = vec![0f32; n];
    let mut color = vec![[0f32; 3]; n];
    for y in 0..h {
        let py = y as f32 + 0.5;
        let t = ((py - by) / bh).clamp(0.0, 1.0);
        let fill_c: [f32; 3] = if t < 0.5 {
            let k = t * 2.0;
            [0, 1, 2].map(|i| top[i] + (mid[i] - top[i]) * k)
        } else {
            let k = (t - 0.5) * 2.0;
            [0, 1, 2].map(|i| mid[i] + (bottom[i] - mid[i]) * k)
        };
        for x in 0..w {
            let px = x as f32 + 0.5;
            let mut d = sd_round_box(px, py, cx, cy, hw, hh, r);
            if let Some(tri) = &tri {
                d = d.min(sd_triangle(px, py, tri));
            }
            let a = (0.5 - d).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let core = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
            let i = (y * w + x) as usize;
            shape_a[i] = a;
            // Premultiplied: fill weighted by interior coverage, border
            // by the 1px rim between interior and edge.
            color[i] = [0, 1, 2].map(|c| fill_c[c] * core + border_c[c] * (a - core));
        }
    }

    // Shadow: shape alpha shifted down, separable box blur.
    let mut shadow = vec![0f32; n];
    for y in SHADOW_OFFSET..h {
        for x in 0..w {
            shadow[(y * w + x) as usize] = shape_a[((y - SHADOW_OFFSET) * w + x) as usize];
        }
    }
    let k = (2 * SHADOW_BLUR + 1) as f32;
    let mut tmp = vec![0f32; n];
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0;
            for dx in -SHADOW_BLUR..=SHADOW_BLUR {
                let xx = x + dx;
                if (0..w).contains(&xx) {
                    sum += shadow[(y * w + xx) as usize];
                }
            }
            tmp[(y * w + x) as usize] = sum / k;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0;
            for dy in -SHADOW_BLUR..=SHADOW_BLUR {
                let yy = y + dy;
                if (0..h).contains(&yy) {
                    sum += tmp[(yy * w + x) as usize];
                }
            }
            shadow[(y * w + x) as usize] = sum / k * SHADOW_ALPHA;
        }
    }

    let mut px = vec![[0u8; 4]; n];
    let mut spans = Vec::with_capacity(h as usize);
    for y in 0..h {
        let (mut first, mut last) = (w, 0);
        for x in 0..w {
            let i = (y * w + x) as usize;
            let a = shape_a[i];
            // Shape over (black) shadow: the shadow adds alpha only.
            let out_a = a + shadow[i] * (1.0 - a);
            let alpha = (out_a * op * 255.0).round() as u8;
            if alpha == 0 {
                continue;
            }
            let [b, gch, rch] = color[i].map(|c| (c * op).round().clamp(0.0, alpha as f32) as u8);
            px[i] = [b, gch, rch, alpha];
            first = first.min(x);
            last = x + 1;
        }
        spans.push(if first < last { (first, last) } else { (0, 0) });
    }

    Sprite {
        w,
        h,
        body_x,
        body_y,
        px,
        spans,
    }
}

/// Composite `sprite` into the DIB with its top-left at `(x0, y0)`.
/// Opaque pixels are copied; partially transparent ones (anti-aliased
/// edges, shadow) are blended over what's there, so a shadow never
/// punches a hole in a neighbouring badge.
unsafe fn blit_sprite(bits: *mut u8, dib_w: i32, dib_h: i32, sprite: &Sprite, x0: i32, y0: i32) {
    if bits.is_null() {
        return;
    }
    let stride = (dib_w as usize) * 4;
    for sy in 0..sprite.h {
        let y = y0 + sy;
        if y < 0 || y >= dib_h {
            continue;
        }
        let (s0, s1) = sprite.spans[sy as usize];
        let start = s0.max(-x0);
        let end = s1.min(dib_w - x0);
        if start >= end {
            continue;
        }
        let row = bits.add((y as usize) * stride);
        let src_row = &sprite.px[(sy * sprite.w) as usize..((sy + 1) * sprite.w) as usize];
        for sx in start..end {
            let src = src_row[sx as usize];
            let a = src[3];
            if a == 0 {
                continue;
            }
            let dst = row.add(((x0 + sx) as usize) * 4);
            // Copy when opaque or over nothing (the usual case: sprites
            // are translucent at badge opacity but rarely overlap).
            if a == 255 || *dst.add(3) == 0 {
                std::ptr::copy_nonoverlapping(src.as_ptr(), dst, 4);
            } else {
                let inv = 255 - a as u32;
                for (c, &sc) in src.iter().enumerate() {
                    let d = *dst.add(c) as u32;
                    *dst.add(c) = (sc as u32 + (d * inv + 127) / 255) as u8;
                }
            }
        }
    }
}

/// Benchmark-only access to the overlay's private layout and drawing
/// code. Compiled only with the `bench` cargo feature; not part of the
/// public API. Most of it draws into an in-memory DIB, so timings
/// reflect our code; [`Presenter`] adds the `UpdateLayeredWindow`
/// hand-off, for whole-frame timings (#12).
#[cfg(feature = "bench")]
#[doc(hidden)]
pub mod bench {
    use super::*;
    use std::cell::RefCell;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    /// Make the process per-monitor DPI aware, as the real overlay is.
    /// Must run before any DPI or geometry query, or the first queries
    /// see virtualised 96-DPI values.
    fn ensure_dpi_aware() {
        crate::windows::ensure_dpi_awareness();
    }

    /// Primary monitor DPI scale (1.0 = 96 DPI), measured DPI-aware.
    pub fn dpi_scale() -> f32 {
        ensure_dpi_aware();
        primary_monitor_dpi_scale()
    }

    /// Size of the primary monitor in physical pixels. Synthetic hints
    /// are placed on it so `lay_out`'s per-hint monitor query resolves
    /// the same way on every run.
    pub fn primary_size() -> (i32, i32) {
        ensure_dpi_aware();
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
    }

    /// Tiny deterministic PRNG (LCG) so scenarios are identical run to run.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
        fn range(&mut self, lo: i32, hi: i32) -> i32 {
            lo + (self.next() % ((hi - lo).max(1) as u32)) as i32
        }
    }

    fn with_labels(bounds: Vec<Bounds>) -> Vec<Hint> {
        let labels = crate::HintEngine::new(crate::DEFAULT_ALPHABET).generate(bounds.len());
        bounds
            .into_iter()
            .zip(labels)
            .map(|(bounds, label)| Hint {
                bounds,
                label,
                extra: None,
            })
            .collect()
    }

    /// `n` element-sized rects (16–200 px wide, 16–40 px tall) on a
    /// jittered grid across the primary monitor. Dense enough at 300+
    /// that badges collide like they do over a busy app.
    pub fn scattered_hints(n: usize) -> Vec<Hint> {
        let (sw, sh) = primary_size();
        let mut rng = Lcg(0x5EED);
        let cols = ((n as f32 * sw as f32 / sh as f32).sqrt().ceil() as i32).max(1);
        let rows = ((n as i32 + cols - 1) / cols).max(1);
        let cell_w = sw / cols;
        let cell_h = sh / rows;
        let bounds = (0..n as i32)
            .map(|i| {
                let (c, r) = (i % cols, i / cols);
                let w = rng.range(16, 200).min(cell_w.max(17) - 1);
                let h = rng.range(16, 40).min(cell_h.max(17) - 1);
                Bounds {
                    x: c * cell_w + rng.range(0, (cell_w - w).max(1)),
                    y: r * cell_h + rng.range(0, (cell_h - h).max(1)),
                    width: w,
                    height: h,
                }
            })
            .collect();
        with_labels(bounds)
    }

    /// `n` list rows, 300×22 px, stacked in columns down the primary
    /// monitor — the menu / tree-view / file-list case where rows are
    /// shorter than a badge plus gap.
    pub fn dense_list_hints(n: usize) -> Vec<Hint> {
        let (_, sh) = primary_size();
        let rows_per_col = ((sh - 80) / 22).max(1) as usize;
        let bounds = (0..n)
            .map(|i| Bounds {
                x: 40 + (i / rows_per_col) as i32 * 360,
                y: 40 + (i % rows_per_col) as i32 * 22,
                width: 300,
                height: 22,
            })
            .collect();
        with_labels(bounds)
    }

    /// Run only the layout pass. Returns the hint count so the optimizer
    /// can't discard the work.
    pub fn lay_out_only(hints: &[Hint], style: &HintStyle) -> usize {
        // What a pick pays: one monitor enumeration, then the layout.
        crate::app::layout::lay_out_estimated(hints, &style.layout, 0, 0, &super::monitors()).len()
    }

    /// Size of the virtual desktop (every monitor's bounding box), the
    /// size of the single overlay window before per-monitor windows.
    pub fn virtual_size() -> (i32, i32) {
        ensure_dpi_aware();
        let monitors = monitors();
        let left = monitors.iter().map(|m| m.bounds.x).min().unwrap_or(0);
        let top = monitors.iter().map(|m| m.bounds.y).min().unwrap_or(0);
        let right = monitors
            .iter()
            .map(|m| m.bounds.x + m.bounds.width)
            .max()
            .unwrap_or(0);
        let bottom = monitors
            .iter()
            .map(|m| m.bounds.y + m.bounds.height)
            .max()
            .unwrap_or(0);
        (right - left, bottom - top)
    }

    /// A hidden overlay-style layered window to hand frames to, as the
    /// real overlay does on every render and keystroke.
    pub struct Presenter {
        hwnd: HWND,
    }

    impl Presenter {
        /// A hidden layered window `width` × `height` at the origin.
        pub fn new(width: i32, height: i32) -> Self {
            ensure_dpi_aware();
            let hwnd = unsafe {
                let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())
                    .expect("module handle")
                    .into();
                ensure_class_registered(hinstance).expect("overlay class");
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                    CLASS_NAME,
                    WINDOW_TITLE,
                    WS_POPUP,
                    0,
                    0,
                    width,
                    height,
                    None,
                    None,
                    hinstance,
                    None,
                )
                .expect("bench overlay window")
            };
            Self { hwnd }
        }

        /// One whole frame as `render_to_dib` does it: clear, draw, and
        /// hand the surface to DWM.
        pub fn frame(&self, prepared: &Prepared, surface: &mut Surface) {
            unsafe {
                prepared.0.render_to_dib(
                    self.hwnd,
                    surface.mem_dc,
                    surface.bits,
                    surface.width,
                    surface.height,
                )
            }
        }
    }

    impl Drop for Presenter {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
            }
        }
    }

    /// Off-screen BGRA surface standing in for the overlay DIB.
    pub struct Surface {
        mem_dc: HDC,
        dib: HBITMAP,
        bits: *mut u8,
        width: i32,
        height: i32,
    }

    impl Surface {
        pub fn new(width: i32, height: i32) -> Self {
            let (mem_dc, dib, bits) =
                unsafe { create_dib_surface(width, height).expect("bench DIB surface") };
            Self {
                mem_dc,
                dib,
                bits,
                width,
                height,
            }
        }

        /// Raw premultiplied BGRA pixels, top-down.
        pub fn pixels(&self) -> &[u8] {
            unsafe {
                std::slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize)
            }
        }

        /// The full-surface clear `render_to_dib` does every frame.
        pub fn clear(&mut self) {
            unsafe {
                std::ptr::write_bytes(self.bits, 0, (self.width * self.height * 4) as usize);
            }
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteDC(self.mem_dc);
                let _ = DeleteObject(HGDIOBJ(self.dib.0));
            }
        }
    }

    thread_local! {
        static BENCH_TEXT: RefCell<LabelText> = RefCell::new(LabelText::new());
    }

    /// A laid-out pick, ready to draw repeatedly.
    pub struct Prepared(OverlayState);

    impl Prepared {
        /// Lay out `hints` and rasterise their text, as `run_pick` does at
        /// pick start. Shares one [`LabelText`] per thread, as the
        /// persistent overlay does across picks.
        pub fn new(hints: Vec<Hint>, style: HintStyle) -> Self {
            BENCH_TEXT.with(|t| {
                let monitors = super::monitors();
                Self(unsafe {
                    OverlayState::new(hints, style, 0, 0, &monitors, &mut t.borrow_mut())
                })
            })
        }

        /// Badge (and extra pill) rects of every laid hint, in surface
        /// coordinates: `(left, top, right, bottom)`.
        pub fn badge_rects(&self) -> Vec<(i32, i32, i32, i32)> {
            self.0
                .laid
                .iter()
                .map(|h| {
                    let r = h.extra_rect.unwrap_or(h.badge_rect);
                    (h.badge_rect.left, h.badge_rect.top, r.right, r.bottom)
                })
                .collect()
        }

        /// Simulate the user having typed `prefix` (hides non-matching hints).
        pub fn set_typed(&mut self, prefix: &str) {
            self.0.typed = prefix.to_owned();
        }

        /// The most common first letter among multi-letter labels: typing
        /// it leaves roughly 1/alphabet of the hints visible.
        pub fn common_prefix(&self) -> String {
            let mut counts: HashMap<char, usize> = HashMap::new();
            for h in self.0.laid.iter().filter(|h| h.label.chars().count() > 1) {
                if let Some(c) = h.label.chars().next() {
                    *counts.entry(c).or_default() += 1;
                }
            }
            counts
                .into_iter()
                .max_by_key(|&(c, n)| (n, std::cmp::Reverse(c)))
                .map(|(c, _)| c.to_string())
                .unwrap_or_default()
        }

        /// How the hints were placed: `[below centred, above centred,
        /// slid, side, no tail]`. Used to judge layout quality.
        pub fn placement_mix(&self) -> [usize; 5] {
            let mut mix = [0; 5];
            for h in &self.0.laid {
                let slot = match h.tail {
                    None => 4,
                    Some(t) => match t.dir {
                        TailDir::Left | TailDir::Right => 3,
                        _ if t.offset != (h.badge_rect.right - h.badge_rect.left) / 2 => 2,
                        TailDir::Up => 0,
                        TailDir::Down => 1,
                    },
                };
                mix[slot] += 1;
            }
            mix
        }

        /// Number of distinct cached callout sprites.
        pub fn sprite_count(&self) -> usize {
            self.0.sprites.len()
        }

        /// Draw every visible hint (no clear, no DWM hand-off).
        pub fn draw(&self, surface: &mut Surface) {
            unsafe { self.0.draw_all(surface.bits, surface.width, surface.height) }
        }
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;

    #[test]
    fn parses_six_digit_hex() {
        let c = parse_hex_color("#FFE500").unwrap();
        assert_eq!(c.0, 0x0000E5FF);
    }

    #[test]
    fn parses_three_digit_hex() {
        let c = parse_hex_color("#F00").unwrap();
        assert_eq!(c.0, 0x000000FF);
    }

    #[test]
    fn parses_without_hash() {
        let c = parse_hex_color("FFFFFF").unwrap();
        assert_eq!(c.0, 0x00FFFFFF);
    }

    #[test]
    fn rejects_bad_length() {
        assert!(parse_hex_color("#FFFF").is_err());
    }

    #[test]
    fn rejects_non_hex() {
        assert!(parse_hex_color("#GGHHII").is_err());
    }
}

#[cfg(test)]
mod font_size_tests {
    use super::*;

    #[test]
    fn zero_is_the_preset() {
        assert_eq!(configured_font_height(0, 13, 1.5), 13);
    }

    #[test]
    fn a_chosen_size_is_kept() {
        assert_eq!(configured_font_height(16, 13, 1.0), 16);
        assert_eq!(configured_font_height(16, 13, 1.5), 16);
    }

    #[test]
    fn a_size_old_settings_pinned_means_the_preset() {
        // 13 x 1.5 = 19.5 -> 20, 30 x 1.5 = 45: what Settings used to save
        // on a 150 % primary.
        assert_eq!(configured_font_height(20, 13, 1.5), 13);
        assert_eq!(configured_font_height(45, 30, 1.5), 30);
        assert_eq!(configured_font_height(26, 13, 2.0), 13);
    }

    #[test]
    fn at_100_percent_nothing_is_reinterpreted() {
        assert!(!font_size_pinned_by_old_settings(13, 13, 1.0));
        assert_eq!(configured_font_height(30, 30, 1.0), 30);
    }
}

#[cfg(test)]
mod opacity_tests {
    use super::*;

    #[test]
    fn opacity_zero_keeps_default() {
        let mut alpha: u8 = 230;
        apply_opacity_override(&mut alpha, 0);
        assert_eq!(alpha, 230, "0% must mean 'preset default'");
    }

    #[test]
    fn opacity_full_is_max() {
        let mut alpha: u8 = 100;
        apply_opacity_override(&mut alpha, 100);
        assert_eq!(alpha, 255);
    }

    #[test]
    fn opacity_half_is_about_half() {
        let mut alpha: u8 = 0;
        apply_opacity_override(&mut alpha, 50);
        assert!(
            alpha > 120 && alpha < 135,
            "50% should be ~127, got {alpha}"
        );
    }

    #[test]
    fn opacity_over_one_hundred_clamps() {
        let mut alpha: u8 = 0;
        apply_opacity_override(&mut alpha, 250);
        assert_eq!(alpha, 255, "values > 100% must clamp to fully opaque");
    }
}

#[cfg(test)]
mod callout_tests {
    use super::*;

    fn style() -> HintStyle {
        HintStyle::elements()
    }

    #[test]
    fn elements_default_to_callout_and_windows_to_rect() {
        assert_eq!(HintStyle::elements().layout.shape, BadgeShape::Callout);
        assert_eq!(HintStyle::windows().layout.shape, BadgeShape::Rect);
    }

    #[test]
    fn config_shape_overrides_preset() {
        let c = crate::config::BadgeColors {
            shape: "rect".into(),
            ..Default::default()
        };
        assert_eq!(
            HintStyle::elements_from_config(&c).layout.shape,
            BadgeShape::Rect
        );
        let c = crate::config::BadgeColors {
            shape: "Callout".into(),
            ..Default::default()
        };
        assert_eq!(
            HintStyle::windows_from_config(&c).layout.shape,
            BadgeShape::Callout
        );
        let c = crate::config::BadgeColors {
            shape: "hexagon".into(),
            ..Default::default()
        };
        assert_eq!(
            HintStyle::elements_from_config(&c).layout.shape,
            BadgeShape::Callout
        );
    }

    fn sprite(tail: Option<Tail>) -> Sprite {
        let g = style().layout.callout_geom();
        build_callout_sprite(
            24,
            g.body_h,
            g,
            tail,
            COLORREF(0x0000E5FF),
            COLORREF(0x00202020),
            255,
        )
    }

    fn pixel(s: &Sprite, x: i32, y: i32) -> [u8; 4] {
        s.px[(y * s.w + x) as usize]
    }

    #[test]
    fn sprite_is_opaque_inside_and_clear_outside() {
        let g = style().layout.callout_geom();
        let s = sprite(Some(Tail {
            dir: TailDir::Up,
            offset: 12,
        }));
        assert_eq!(pixel(&s, s.body_x + 12, s.body_y + g.body_h / 2)[3], 255);
        assert_eq!(pixel(&s, 0, 0)[3], 0, "margin corner is transparent");
        assert!(
            pixel(&s, s.body_x, s.body_y)[3] < 128,
            "rounded corner is cut away"
        );
        assert!(
            pixel(&s, s.body_x + 12, s.body_y - g.tail_h)[3] > 0,
            "tail reaches its tip"
        );
        assert_eq!(
            pixel(&s, s.body_x + 2, s.body_y - g.tail_h)[3],
            0,
            "tail is narrow at the tip"
        );
    }

    #[test]
    fn sprite_pixels_are_premultiplied_and_spans_cover_them() {
        for dir in [TailDir::Up, TailDir::Down, TailDir::Left, TailDir::Right] {
            let s = sprite(Some(Tail { dir, offset: 9 }));
            for y in 0..s.h {
                let (a, b) = s.spans[y as usize];
                for x in 0..s.w {
                    let p = pixel(&s, x, y);
                    assert!(
                        p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3],
                        "{dir:?} ({x},{y})"
                    );
                    if p[3] > 0 {
                        assert!(a <= x && x < b, "{dir:?} span misses ({x},{y})");
                    }
                }
            }
        }
    }

    #[test]
    fn pixel_helpers_write_colorref_in_dib_channel_order() {
        // #FFE500 yellow: COLORREF 0x0000E5FF must land as B=0, G=E5, R=FF.
        let yellow = parse_hex_color("#FFE500").unwrap();
        let mut buf = vec![0u8; 4 * 4 * 4];
        unsafe {
            put_pixel_argb(buf.as_mut_ptr(), 4, 4, 0, 0, premul(yellow, 255));
            let r = Rect {
                left: 1,
                top: 1,
                right: 2,
                bottom: 2,
            };
            fill_rect_argb(buf.as_mut_ptr(), 4, 4, &r, premul(yellow, 255));
        }
        assert_eq!(&buf[0..4], &[0x00, 0xE5, 0xFF, 0xFF]);
        let i = (4 + 1) * 4;
        assert_eq!(&buf[i..i + 4], &[0x00, 0xE5, 0xFF, 0xFF]);
    }

    #[test]
    fn callouts_never_outline_targets() {
        // A callout with no room for a tail must still not get a target
        // outline; a rect badge (e.g. an extra-pill hint in callout
        // mode) still does.
        let hint = |callout: bool| LaidHint {
            label: "a".into(),
            extra: None,
            badge_rect: Rect {
                left: 2,
                top: 2,
                right: 10,
                bottom: 8,
            },
            extra_rect: None,
            target_rect: Rect {
                left: 1,
                top: 1,
                right: 30,
                bottom: 30,
            },
            callout,
            tail: None,
        };
        let outline_at_corner = |callout: bool| {
            let mut text = LabelText::new();
            let state = unsafe {
                OverlayState::new(Vec::new(), HintStyle::elements(), 0, 0, &[], &mut text)
            };
            let mut buf = vec![0u8; 32 * 32 * 4];
            unsafe { state.draw_leader_dib(buf.as_mut_ptr(), 32, 32, &hint(callout)) };
            // Bottom-right corner of the target frame, away from any arrow.
            let i = (29 * 32 + 29) * 4;
            buf[i + 3]
        };
        assert_eq!(outline_at_corner(true), 0);
        // Outlines carry the badge opacity, like the badge.
        assert_eq!(
            outline_at_corner(false),
            HintStyle::elements().badge_opacity
        );
    }

    #[test]
    fn sprite_has_soft_shadow_below_body() {
        let g = style().layout.callout_geom();
        let s = sprite(None);
        let below = pixel(&s, s.body_x + 12, s.body_y + g.body_h + 1);
        assert!(
            below[3] > 0 && below[3] < 80,
            "faint shadow, got {}",
            below[3]
        );
        assert_eq!(&below[..3], &[0, 0, 0], "shadow is black");
    }

    #[test]
    fn blit_blends_edges_over_existing_pixels() {
        let s = sprite(None);
        let (w, h) = (s.w + 4, s.h + 4);
        // Opaque blue background.
        let mut buf: Vec<u8> = [255u8, 0, 0, 255].repeat((w * h) as usize);
        unsafe { blit_sprite(buf.as_mut_ptr(), w, h, &s, 2, 2) };
        for p in buf.chunks(4) {
            assert_eq!(p[3], 255, "stays opaque over an opaque background");
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        }
        // Body centre is the sprite's yellow (B=0, R=255 for #FFE500),
        // not the blue background.
        let mid_row = 2 + s.body_y + style().layout.callout_geom().body_h / 2;
        let i = ((mid_row * w + 2 + s.body_x + 12) * 4) as usize;
        assert!(buf[i] < 20, "blue channel, got {}", buf[i]);
        assert!(buf[i + 2] > 200, "red channel");
    }

    #[test]
    fn blit_clips_at_buffer_edges() {
        let s = sprite(None);
        let mut buf = vec![0u8; 10 * 10 * 4];
        unsafe {
            blit_sprite(buf.as_mut_ptr(), 10, 10, &s, -5, -5);
            blit_sprite(buf.as_mut_ptr(), 10, 10, &s, 8, 8);
        }
    }

    #[test]
    fn premul_scales_channels_by_alpha() {
        let yellow = COLORREF(0x0000E5FF);
        assert_eq!(premul(yellow, 255), [0x00, 0xE5, 0xFF, 0xFF]);
        assert_eq!(premul(yellow, 0), [0, 0, 0, 0]);
        assert_eq!(premul(yellow, 128), [0x00, 0x73, 0x80, 0x80]);
    }

    #[test]
    fn sprite_opacity_scales_alpha_and_stays_premultiplied() {
        let g = style().layout.callout_geom();
        let full = sprite(None);
        let half = build_callout_sprite(
            24,
            g.body_h,
            g,
            None,
            COLORREF(0x0000E5FF),
            COLORREF(0x00202020),
            128,
        );
        let (x, y) = (full.body_x + 12, full.body_y + g.body_h / 2);
        assert_eq!(pixel(&half, x, y)[3], 128);
        for (p, q) in half.px.iter().zip(&full.px) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
            assert!(p[3] <= q[3]);
        }
    }

    #[test]
    fn coverage_blit_makes_full_ink_opaque_over_translucent_fill() {
        let cov = Coverage {
            w: 3,
            h: 1,
            a: vec![0, 128, 255],
        };
        // Translucent yellow fill (badge at ~76%).
        let fill = premul(COLORREF(0x0000E5FF), 195);
        let mut buf: Vec<u8> = fill.repeat(3);
        unsafe { blit_coverage(buf.as_mut_ptr(), 3, 1, &cov, 0, 0, COLORREF(0)) };
        assert_eq!(&buf[0..4], &fill, "no ink leaves the fill alone");
        assert_eq!(&buf[8..12], &[0, 0, 0, 255], "full ink is opaque black");
        let mid = &buf[4..8];
        assert!(mid[3] > fill[3] && mid[3] < 255, "partial ink raises alpha");
        assert!(mid[2] < fill[2], "partial ink darkens");
        assert!(mid[0] <= mid[3] && mid[1] <= mid[3] && mid[2] <= mid[3]);
    }

    #[test]
    fn coverage_blit_clips_at_buffer_edges() {
        let cov = Coverage {
            w: 4,
            h: 4,
            a: vec![255; 16],
        };
        let mut buf = vec![0u8; 3 * 3 * 4];
        unsafe {
            blit_coverage(buf.as_mut_ptr(), 3, 3, &cov, -2, -2, COLORREF(0x00FF_FFFF));
            blit_coverage(buf.as_mut_ptr(), 3, 3, &cov, 2, 2, COLORREF(0x00FF_FFFF));
        }
        assert_eq!(&buf[0..4], &[255; 4]);
        assert_eq!(&buf[32..36], &[255; 4]);
        assert_eq!(&buf[8..12], &[0; 4]);
    }
}
