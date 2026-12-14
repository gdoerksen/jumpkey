//! Visual Settings dialog.
//!
//! Hand-rolled Win32 dialog (no external GUI crate). Two-column layout
//! grouped by section, with hover tooltips, a value-bound trackbar for
//! every percentage knob, an UpDown spinner for every bounded integer,
//! and a `ChooseColorW` swatch button for every color field. Saving
//! returns the resulting [`Config`] so the caller in `main.rs` can
//! hot-reload every subsystem without restarting the process.
//!
//! ```text
//! ┌──────────────────────────────────┬──────────────────────────────────┐
//! │ Hotkeys                          │ Colors (#RRGGBB)                 │
//! │   Pick element [Ctrl+Shift+Space]│   Element bg [#FFE500] [▣]       │
//! │   Pick window  [Ctrl+Alt+Space  ]│   Window  bg [#33AAFF] [▣]       │
//! │                                  │                                  │
//! │ Hints                            │ Opacity                          │
//! │   Strategy ▼                     │   Element ━━●━━━━ 60             │
//! │   Label order ▼                  │   Window  ━━━━━━━ 0              │
//! │   Preset ▼                       │   Element badge size [▲ 26 ▼]    │
//! │   Custom alphabet [_____]        │   Window badge size  [▲ 60 ▼]    │
//! │   Custom additions [_____]       │   [x] Draw arrow leader          │
//! │   [ ] Include numbers (0-9)      │                                  │
//! │   [ ] Include extended (; ')     │ Scope                            │
//! │   [x] Exclude ambiguous (O 0)    │   Target windows ▼               │
//! │   Min single-key  [▲ 8 ▼]        │   Max elements   [▲ 300 ▼]       │
//! │   Consecutive keys ▼             │                                  │
//! │                                  │ Performance                      │
//! │ Keyboard                         │   [x] Cache enumeration          │
//! │   Layout ▼                       │   Cache TTL ms   [▲ 500 ▼]       │
//! │   Keyboard type ▼                │                                  │
//! │                                  │ [x] Launch jumpkey at startup     │
//! ├──────────────────────────────────┴──────────────────────────────────┤
//! │              [Save]   [Cancel]   [Reset to Defaults]                │
//! └─────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! Save / Reset flow:
//!   1. Collect every field, validate (hotkey parsers, color hex, ranges).
//!   2. Write `config.toml`, mirror Launch-at-Startup to the registry.
//!   3. Stash the [`Config`] in [`State::saved_config`].
//!   4. [`show`] returns it so `main` can hot-apply (see
//!      `main::apply_config`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};

use anyhow::Result;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, FrameRect, GetStockObject, InvalidateRect, HBRUSH,
    WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};

/// `SS_LEFT = 0`: left-aligned static text. Not in our enabled
/// `windows-rs` feature set (it lives under `Win32_System_SystemServices`
/// alongside dozens of unrelated constants we don't want to pull in)
/// so we name it inline.
const SS_LEFT_STYLE: u32 = 0x0000_0000;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, DRAWITEMSTRUCT, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES,
    ICC_UPDOWN_CLASS, INITCOMMONCONTROLSEX, TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGE,
    TBM_SETTICFREQ, TBS_AUTOTICKS, TBS_HORZ, TOOLTIP_FLAGS, TTF_IDISHWND, TTF_SUBCLASS,
    TTM_ADDTOOLW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, UDM_GETPOS32, UDM_SETPOS32,
    UDM_SETRANGE32, UDS_ALIGNRIGHT, UDS_ARROWKEYS, UDS_AUTOBUDDY, UDS_SETBUDDYINT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetDlgItem, GetMessageW, GetParent, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW,
    IsWindow, LoadCursorW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowTextW, ShowWindow, TranslateMessage, UnregisterClassW, BM_GETCHECK, BM_SETCHECK,
    BN_CLICKED, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_OWNERDRAW, BS_PUSHBUTTON, CBN_SELCHANGE,
    CBS_DROPDOWNLIST, CBS_HASSTRINGS, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL,
    CW_USEDEFAULT, ES_AUTOHSCROLL, ES_LEFT, ES_NUMBER, HMENU, IDC_ARROW, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_DRAWITEM, WM_HSCROLL, WM_KEYDOWN, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};

/// `TBM_GETPOS = WM_USER + 0`. Not generated by `windows-rs` 0.58's
/// metadata (the rest of the TBM_* family lives there) so we name it
/// inline to keep the trackbar code self-contained.
const TBM_GETPOS: u32 = 0x0400; // WM_USER + 0
/// Common-control class names. `WC_TRACKBARW` / `WC_UPDOWNW` aren't
/// re-exported in 0.58 either; the literal Unicode strings are stable
/// since IE3 / Windows 95 OSR2.
const TRACKBAR_CLASS: PCWSTR = w!("msctls_trackbar32");
const UPDOWN_CLASS: PCWSTR = w!("msctls_updown32");

use crate::alphabet_presets::{self, ALL_PRESETS};
use crate::config::{
    AlphabetPreset, BadgeColors, ColorConfig, Config, HintConfig, HotkeyBindings, KeyboardConfig,
    PerformanceConfig, ScopeConfig, ScopeMode, StartupConfig,
};
use crate::hint::{ConsecutiveKeys, HintStrategy, DEFAULT_ALPHABET};
use crate::keyboard::{Geometry, Layout, LayoutChoice, ALL_LAYOUT_CHOICES};
use crate::layout_order::HintOrder;
use crate::windows::{hotkey, keyboard_layout, notification, overlay, startup};

// ──────────────────── Layout constants ────────────────────

const WINDOW_W: i32 = 860;
const WINDOW_H: i32 = 712;
const PADDING: i32 = 14;

/// Standard row height (control + 4px gap). Trackbars and color
/// swatches use the same height for vertical rhythm.
const ROW_H: i32 = 32;
/// Section header takes a slightly taller line so the 11pt bold
/// header doesn't clip its descenders against the next row.
const SECTION_H: i32 = 26;
/// Vertical breathing room between sibling sections.
const SECTION_GAP: i32 = 12;

const LABEL_W: i32 = 140;

// Left column: x range 14..400.
const LEFT_LABEL_X: i32 = PADDING;
const LEFT_FIELD_X: i32 = LEFT_LABEL_X + LABEL_W + 4;
const LEFT_FIELD_W: i32 = 240;

// Right column: x range 440..824.
const RIGHT_LABEL_X: i32 = 440;
const RIGHT_FIELD_X: i32 = RIGHT_LABEL_X + LABEL_W + 4;
const RIGHT_FIELD_W: i32 = 240;
/// Width of the badge-size spinners; the "Auto" checkbox sits after it.
const FONT_SPINNER_W: i32 = 80;

/// Width of the colored swatch button next to a hex color edit.
const SWATCH_W: i32 = 28;

// ──────────────────── Control IDs ────────────────────
//
// IDs grouped by purpose. The ranges (1001+, 1100+, 1200+, 1300+) are
// stable so window_proc can dispatch on `id` without consulting the
// State. Swatch buttons live in 1200+ so [`is_swatch_id`] is a simple
// range check.

const ID_PICK_ELEMENT: usize = 1001;
const ID_PICK_WINDOW: usize = 1002;
const ID_OPEN_SETTINGS: usize = 1003;
const ID_ALPHABET: usize = 1004;
const ID_ELEMENT_BG: usize = 1005;
const ID_WINDOW_BG: usize = 1006;
const ID_LAUNCH_STARTUP: usize = 1007;
const ID_ELEMENT_OPACITY: usize = 1008;
const ID_WINDOW_OPACITY: usize = 1009;
const ID_SHOW_LEADER: usize = 1010;
const ID_HINT_STRATEGY: usize = 1011;
const ID_ALPHABET_PRESET: usize = 1012;
const ID_INCLUDE_NUMBERS: usize = 1013;
const ID_INCLUDE_EXTENDED: usize = 1014;
const ID_EXCLUDE_AMBIGUOUS: usize = 1015;
const ID_CUSTOM_ADDITIONS: usize = 1016;
const ID_SCOPE_MODE: usize = 1017;
const ID_MAX_ELEMENTS: usize = 1018;
const ID_ENABLE_CACHING: usize = 1019;
const ID_CACHE_TTL_MS: usize = 1020;
const ID_MIN_SINGLES: usize = 1021;
const ID_ELEMENT_FONT_SIZE: usize = 1022;
const ID_WINDOW_FONT_SIZE: usize = 1023;
const ID_HINT_ORDER: usize = 1024;
const ID_KEYBOARD_LAYOUT: usize = 1025;
const ID_KEYBOARD_GEOMETRY: usize = 1026;
const ID_CONSECUTIVE_KEYS: usize = 1027;
const ID_BADGE_SHAPE: usize = 1028;
const ID_ELEMENT_FONT_AUTO: usize = 1029;
const ID_WINDOW_FONT_AUTO: usize = 1030;
const ID_SCROLL_MODE: usize = 1031;

/// Element badge shape choices, in combo order: (config value, label).
const BADGE_SHAPE_OPTIONS: [(overlay::BadgeShape, &str); 2] = [
    (overlay::BadgeShape::Callout, "Callout (points at target)"),
    (overlay::BadgeShape::Rect, "Corner rectangle"),
];

// Numeric labels mirroring trackbar / spinner positions live in
// the 1100+ range so we can update them on slider drag without an
// extra State lookup.
const ID_ELEMENT_OPACITY_LABEL: usize = 1100;
const ID_WINDOW_OPACITY_LABEL: usize = 1101;

// UpDown spinner buddies sit above their target edit in the 1150+
// range. We don't read these directly — UDM_GETPOS32 reads through
// the buddy.
const ID_MIN_SINGLES_UD: usize = 1150;
const ID_MAX_ELEMENTS_UD: usize = 1151;
const ID_CACHE_TTL_UD: usize = 1152;
const ID_ELEMENT_FONT_SIZE_UD: usize = 1153;
const ID_WINDOW_FONT_SIZE_UD: usize = 1154;

// Color-picker swatch buttons. Range 1200..1209 reserved so
// [`is_swatch_id`] stays a cheap range comparison and adding more
// colors later doesn't require touching dispatch.
const ID_ELEMENT_BG_SWATCH: usize = 1200;
const ID_WINDOW_BG_SWATCH: usize = 1201;

const ID_SAVE: usize = 1300;
const ID_CANCEL: usize = 1301;
const ID_RESET: usize = 1302;

#[inline]
fn is_swatch_id(id: usize) -> bool {
    (1200..1210).contains(&id)
}

/// Hint-strategy dropdown entries, stable index → enum mapping.
const STRATEGY_OPTIONS: &[(HintStrategy, &str)] = &[
    (HintStrategy::ShortestFirst, "Shortest first (recommended)"),
    (HintStrategy::FixedLength, "Fixed length"),
];

/// Hint-order dropdown entries, stable index → enum mapping.
const ORDER_OPTIONS: &[(HintOrder, &str)] = &[
    (HintOrder::Center, "Center of window outward (recommended)"),
    (HintOrder::Cursor, "Mouse cursor outward"),
    (HintOrder::Reading, "Reading order (top-left first)"),
];

/// Consecutive-keys dropdown entries, stable index → enum mapping.
const CONSECUTIVE_OPTIONS: &[(ConsecutiveKeys, &str)] = &[
    (
        ConsecutiveKeys::NoSameFinger,
        "No repeats or same finger (recommended)",
    ),
    (ConsecutiveKeys::NoRepeat, "No repeated keys"),
    (ConsecutiveKeys::Allow, "Allow any keys"),
];

/// Keyboard-type dropdown entries, stable index → enum mapping.
const GEOMETRY_OPTIONS: &[(Geometry, &str)] = &[
    (Geometry::Staggered, "Standard (staggered)"),
    (Geometry::AngleMod, "Standard, angle mod"),
    (Geometry::Ortho, "Ortholinear / split ergo"),
];

/// Label for a layout dropdown entry. `Auto` shows the home row Windows
/// currently reports so the user can see what "auto" resolved to.
fn layout_option_label(choice: LayoutChoice, detected: Option<&Layout>) -> String {
    match (choice, detected) {
        (LayoutChoice::Auto, Some(d)) => format!("Auto: Windows layout ({})", d.home_row()),
        _ => choice.label().to_string(),
    }
}

/// Scope-mode dropdown entries, stable index → enum mapping.
const SCOPE_OPTIONS: &[(ScopeMode, &str)] = &[
    (ScopeMode::ActiveWindow, "Active window only"),
    (ScopeMode::ActiveMonitor, "All windows on active monitor"),
    (ScopeMode::AllWindows, "All visible windows (every monitor)"),
];

/// Per-window state stashed in a thread_local. Holds child HWNDs we need
/// to query on Save and the most recent button outcome.
struct State {
    pick_element: HWND,
    pick_window: HWND,
    open_settings: HWND,
    scroll_mode: HWND,
    alphabet: HWND,
    hint_strategy: HWND,
    hint_order: HWND,
    alphabet_preset: HWND,
    keyboard_layout: HWND,
    keyboard_geometry: HWND,
    consecutive_keys: HWND,
    /// Windows layout captured when the dialog opened (for `Auto`).
    detected_layout: Option<Layout>,
    include_numbers: HWND,
    include_extended: HWND,
    exclude_ambiguous: HWND,
    custom_additions: HWND,
    min_singles: HWND,
    element_bg: HWND,
    window_bg: HWND,
    element_opacity: HWND,
    window_opacity: HWND,
    show_leader: HWND,
    badge_shape: HWND,
    scope_mode: HWND,
    max_elements: HWND,
    enable_caching: HWND,
    cache_ttl_ms: HWND,
    element_font_size: HWND,
    /// "Auto" checkboxes next to the size spinners: checked = save
    /// `font_size = 0` (DPI-scaled preset size).
    element_font_auto: HWND,
    window_font_auto: HWND,
    window_font_size: HWND,
    launch_startup: HWND,
    /// Badge colors/options as loaded at dialog open. Save starts from
    /// this and overrides only what the dialog controls, so fields with
    /// no UI (badge_fg, border, leader_color, the window picker's
    /// show_leader / shape) survive, and untouched controls keep the
    /// file's value (e.g. `None` / `""` / `0` = preset default).
    initial_colors: ColorConfig,
    /// `[scroll]` isn't edited here; Save carries it through unchanged.
    initial_scroll: crate::config::ScrollConfig,
    /// `Some(_)` once the user clicks Save (or Reset to Defaults) and
    /// the resulting [`Config`] has been written to disk. Surfaced to
    /// [`show`] so the caller can hot-apply without re-reading the file.
    saved_config: Option<Config>,
}

thread_local! {
    /// The window proc runs on the same thread as [`show`] and we only
    /// ever have one settings window at a time, so a thread-local is
    /// simpler than smuggling pointers through `CREATESTRUCT`.
    static STATE: RefCell<Option<Box<State>>> = const { RefCell::new(None) };
}

/// Global tracking of the settings window HWND. Used to prevent multiple
/// instances and to bring the existing window to foreground when the user
/// tries to open settings again.
static SETTINGS_WINDOW: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Open the modal Settings window. Blocks until the user closes it.
/// Returns `Ok(Some(cfg))` when the user clicked **Save** or
/// **Reset to Defaults** (the resulting config has already been
/// written to disk and is returned so the caller can hot-apply it
/// without re-reading the file). Returns `Ok(None)` when the user
/// cancelled or closed the window.
/// Open the modal Settings window. Blocks until the user closes it.
/// Returns `Ok(Some(cfg))` when the user clicked **Save** or
/// **Reset to Defaults** (the resulting config has already been
/// written to disk and is returned so the caller can hot-apply it
/// without another I/O round-trip). Returns `Ok(None)` when the user
/// cancelled.
///
/// If a settings window is already open, brings it to the foreground
/// and returns `Ok(None)` immediately without blocking.
pub fn show(initial: &Config) -> Result<Option<Config>> {
    unsafe {
        // Check if settings window is already open
        let existing_hwnd = SETTINGS_WINDOW.load(Ordering::Acquire);
        if !existing_hwnd.is_null() {
            let hwnd = HWND(existing_hwnd);
            // Verify the window is still valid
            if IsWindow(hwnd).as_bool() {
                // Bring existing window to front
                let _ = SetForegroundWindow(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                return Ok(None);
            } else {
                // Window was closed but not cleared, reset the tracking
                SETTINGS_WINDOW.store(std::ptr::null_mut(), Ordering::Release);
            }
        }

        // Pull in trackbar (TBM_*), updown (UDM_*), and tooltip
        // (TTM_*) classes from comctl32. Without this, the
        // CreateWindowExW call for `msctls_trackbar32` etc. returns
        // ERROR_CANNOT_FIND_WND_CLASS. Best-effort: a `false` return
        // means we'll fall back to plain edits, not a crash.
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES | ICC_UPDOWN_CLASS,
        };
        let _ = InitCommonControlsEx(&icc);

        let hinstance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class_name = w!("JumpkeySettingsWindow");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let ex_style = WS_EX_DLGMODALFRAME | WS_EX_TOPMOST;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE;

        // WINDOW_W / WINDOW_H are the desired *client* area. Convert to
        // outer dimensions so the title bar and borders don't eat into
        // the layout — fixes clipped buttons at >=125 % DPI scaling.
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: WINDOW_W,
            bottom: WINDOW_H,
        };
        let _ = AdjustWindowRectEx(&mut rc, style, false, ex_style);
        let outer_w = rc.right - rc.left;
        let outer_h = rc.bottom - rc.top;

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_w - outer_w) / 2;
        let y = (screen_h - outer_h) / 2;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("Jumpkey Settings"),
            style,
            x,
            y,
            outer_w,
            outer_h,
            None,
            None,
            hinstance,
            None,
        )?;

        // Track this window globally
        SETTINGS_WINDOW.store(hwnd.0, Ordering::Release);

        build_controls(hwnd, hinstance, initial);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        // Modal message pump: the caller's main message loop is paused
        // for the dialog's lifetime. The loop ends when the window is
        // gone (Save, Cancel, Esc, the close box all destroy it).
        //
        // It pumps every message on the thread, so it also receives the
        // WM_QUIT that `jumpkey --close` or the tray's Quit posts. That
        // quit is for the whole app: close the dialog without saving and
        // post it again for the main loop (issue #8; before, this loop
        // took it, the dialog stayed open and jumpkey kept running).
        let mut msg = MSG::default();
        let mut quit = None;
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == -1 {
                break;
            }
            if r.0 == 0 {
                quit = Some(msg.wParam.0 as i32);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if !IsWindow(hwnd).as_bool() {
                break;
            }
        }
        if let Some(code) = quit {
            tracing::info!("quit while Settings was open: closing it unsaved");
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            STATE.with(|s| s.borrow_mut().take());
            PostQuitMessage(code);
        }

        // Clear the global tracking when window closes
        SETTINGS_WINDOW.store(std::ptr::null_mut(), Ordering::Release);

        let saved_config = STATE.with(|s| s.borrow_mut().take().and_then(|st| st.saved_config));
        let _ = UnregisterClassW(class_name, hinstance);

        Ok(saved_config)
    }
}

/// Tooltip text bundle. Pulled out of [`build_controls`] so the
/// strings stay readable instead of disappearing inside long
/// CreateWindow calls. Each entry is what the user sees when they
/// hover the matching control for ~500 ms.
mod tips {
    pub const PICK_ELEMENT: &str = "Global hotkey to show interactive-element hints in the focused window.\n\nFormat: Ctrl+Shift+Space, Alt+K, F12, Ctrl+/.\nModifiers: Ctrl, Shift, Alt, Win.";
    pub const PICK_WINDOW: &str =
        "Global hotkey to switch between top-level windows.\n\nSame chord syntax as Pick element.";
    pub const OPEN_SETTINGS: &str =
        "Global hotkey to open this settings window.\n\nSame chord syntax as Pick element.";
    /// Scroll mode's tooltip, naming its keys as they are configured and
    /// as the user's layout types them.
    pub fn scroll_mode(config: &crate::config::Config) -> String {
        let layout = crate::windows::shell::resolve_layout(&config.keyboard);
        let keys = crate::keymap::ScrollKeymap::from_config(&config.scroll.keys, &layout)
            .unwrap_or_default();
        format!(
            "Global hotkey to turn scroll mode on and off.\n\nIn scroll mode: {}, g g / G top / bottom, Tab or 1-9 switch area, Esc exits. Keys and speed are set in config.toml under [scroll].\n\nSame chord syntax as Pick element.",
            keys.describe(&layout)
        )
    }
    pub const STRATEGY: &str = "How hint labels are allocated.\n\n• Shortest first — minimizes average keystrokes (Vimium-style).\n• Fixed length — every label has the same length; predictable but longer.";
    pub const ORDER: &str = "Where the shortest (one-key) hints are placed.\n\n• Center of window — labels radiate out from the middle of the window, where your eyes usually are.\n• Mouse cursor — labels radiate out from the pointer.\n• Reading order — top-left first (the previous behaviour).";
    pub const PRESET: &str = "Built-in alphabet preset. Keys follow your keyboard layout (e.g. the home row is aoeuidhtn on Dvorak) and are ordered strongest finger first — index, middle, ring, pinky, then sideways stretches; home row before top and bottom rows — so the closest targets get the easiest keys (f, j… on QWERTY). Custom additions keep the order you type them.\n\n• Home row — the default; minimal hand travel.\n• Home row + extended — adds ; ' for 11 keys.\n• Alphanumeric — letters + digits, 36 keys.\n• Letters only — full A-Z.\n• Custom — uses the Custom alphabet field below verbatim.";
    pub const ALPHABET: &str = "Resolved hint alphabet (rebuilt automatically from the preset and modifier flags).\n\nEdit directly only when 'Custom' preset is selected — otherwise Save will overwrite this with the preset's value.";
    pub const CUSTOM_ADDITIONS: &str = "Extra characters appended to the preset alphabet.\n\nUseful for non-ANSI keyboards or keys you have a habit of hitting (€, ç, ï…). Combined with the preset before ambiguous-character stripping.";
    pub const INCLUDE_NUMBERS: &str =
        "Append 0-9 to the alphabet. Increases capacity from 9 keys to 19 on the home-row preset.";
    pub const INCLUDE_EXTENDED: &str = "Append ; and ' (right-hand pinky stretch) to the alphabet. Two extra single-key hints with no extra hand travel.";
    pub const EXCLUDE_AMBIGUOUS: &str = "Strip O and 0 from the final alphabet so they can't be misread on a busy overlay. The Consolas overlay font already differentiates I, l, 1.";
    pub const MIN_SINGLES: &str = "Guarantees at least this many one-keystroke hints, even on busy scenes where math-optimal allocation would skip them.\n\nDefault 7: on the 9-key home row, up to two keys (d, then k on QWERTY) can lead two-key hints; jumpkey uses one or two, whichever needs fewer keystrokes. Capped at (alphabet length − 1) at runtime so multi-char hints still have a prefix slot.";
    pub const ELEMENT_BG: &str = "Background color of element badges. Format: #RRGGBB.\n\nClick the swatch to pick visually.";
    pub const WINDOW_BG: &str = "Background color of window-picker badges. Format: #RRGGBB.\n\nClick the swatch to pick visually.";
    pub const ELEMENT_OPACITY: &str =
        "Element badge transparency.\n\n0 = use the preset default (90%).\n100 = fully opaque.";
    pub const WINDOW_OPACITY: &str =
        "Window badge transparency.\n\n0 = use the preset default (90%).\n100 = fully opaque.";
    pub const BADGE_SHAPE: &str = "Callout: a rounded label just below each element with a small tail pointing at it (flips above or beside it when crowded).\n\nCorner rectangle: the classic badge in the element's top-left corner.";
    pub const SHOW_LEADER: &str = "Element picker: outline each target and draw a thin arrow from badges that were pushed off their element. Callouts never outline; they only get the arrow when there was no room for a tail.

The window picker's setting lives in config.toml ([colors.window] show_leader).";
    pub const CONSECUTIVE_KEYS: &str = "Which key pairs two- and three-key labels may contain. Pressing the same key twice, or two keys with the same finger, means lifting and re-striking one finger, which is slower than alternating.\n\n• No repeats or same finger: never `ll` or `fg`. Fingers follow the Keyboard section.\n• No repeated keys: never `ll`.\n• Allow any keys: the original labels (a few more short labels on busy screens).";
    pub const KEYBOARD_LAYOUT: &str = "Which keyboard layout hint keys are chosen for.\n\n• Auto — follow the active Windows layout (works with any installed layout).\n• A named layout — use this when your keyboard remaps keys in its firmware while Windows stays on QWERTY.";
    pub const KEYBOARD_GEOMETRY: &str = "The physical shape of your keyboard. Used to work out which finger types each key.\n\n• Standard — ordinary laptop/desktop keyboard. The diagonal b and 6 keys count as either index finger.\n• Angle mod — left bottom row shifted one finger toward the pinky.\n• Ortholinear / split ergo — keys in straight columns; b is left index, 6 right index.";
    pub const SCOPE: &str = "Which set of windows the element picker enumerates.\n\n• Active window only — fastest; legacy behaviour.\n• Active monitor — every visible window on the focused window's monitor.\n• All visible windows — every monitor; broadest reach, slowest.";
    pub const MAX_ELEMENTS: &str = "Hard cap on collected elements per pick (multi-window scopes only).\n\nLower = snappier overlay; higher = more reachable targets. Active-window mode uses platform-specific caps and ignores this.";
    pub const ENABLE_CACHING: &str = "Memoize element trees per window so repeat picks (Esc, retry) skip the slow accessibility walk.\n\nDisable only when debugging stale-results bugs; the TTL already keeps drift bounded.";
    pub const CACHE_TTL: &str = "How long an element tree stays cached, in milliseconds.\n\nLower = fresher results when UI changes between picks; higher = faster repeat picks. 500 ms is a good balance.";
    pub const ELEMENT_FONT_SIZE: &str = "Badge label height for element hints, in pixels at 100 % display scaling.\n\nEach monitor scales it by its own scaling, so labels look the same size on every monitor (13 becomes about 20 on a 150 % monitor). Increase for readability; decrease for a more compact overlay.";
    pub const FONT_SIZE_AUTO: &str = "Use the built-in size (saved as font_size = 0). The number shows it at 100 %; each monitor scales it by its own display scaling.\n\nUntick to pick your own size, which is scaled the same way.";
    pub const WINDOW_FONT_SIZE: &str = "Badge label height for window-picker hints, in pixels at 100 % display scaling.\n\nEach monitor scales it by its own scaling.";
    pub const LAUNCH_STARTUP: &str = "Run jumpkey automatically when you sign in to Windows. Implemented by writing to HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run.";
    pub const SAVE: &str = "Apply changes immediately and close. Hotkeys, alphabet, scope, colors, and cache are all hot-reloaded — no restart needed.";
    pub const CANCEL: &str = "Close without saving. Any pending changes are discarded.";
    pub const RESET: &str = "Restore factory defaults and apply immediately. Closes the dialog and overwrites your config.toml with the built-in defaults.";
}

/// Build the entire control tree for the dialog. Returns nothing —
/// every field HWND is captured into [`STATE`] so the window proc and
/// Save handler can read them later. Layout math lives in the
/// constants at the top of the file; this function is purely "place
/// row N of column X".
unsafe fn build_controls(hwnd: HWND, hinstance: HINSTANCE, initial: &Config) {
    // Tooltip control — one per dialog, shared across every tool.
    // TTS_ALWAYSTIP shows the tip regardless of focus state, and
    // TTS_NOPREFIX disables `&` becoming an underline-shortcut.
    let tooltip = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("tooltips_class32"),
        PCWSTR::null(),
        WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        hwnd,
        HMENU::default(),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()));

    // ──────────────── LEFT COLUMN ────────────────
    let mut y = PADDING;

    create_section(
        hwnd,
        hinstance,
        "Hotkeys",
        LEFT_LABEL_X,
        y,
        LEFT_LABEL_X + LABEL_W + LEFT_FIELD_W,
    );
    y += SECTION_H;

    create_label(hwnd, hinstance, "Pick element:", LEFT_LABEL_X, y);
    let pick_element = create_edit(
        hwnd,
        hinstance,
        &initial.hotkeys.pick_element,
        ID_PICK_ELEMENT,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, pick_element, tips::PICK_ELEMENT);
    y += ROW_H;

    create_label(hwnd, hinstance, "Pick window:", LEFT_LABEL_X, y);
    let pick_window = create_edit(
        hwnd,
        hinstance,
        &initial.hotkeys.pick_window,
        ID_PICK_WINDOW,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, pick_window, tips::PICK_WINDOW);
    y += ROW_H;

    create_label(hwnd, hinstance, "Open settings:", LEFT_LABEL_X, y);
    let open_settings = create_edit(
        hwnd,
        hinstance,
        &initial.hotkeys.open_settings,
        ID_OPEN_SETTINGS,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, open_settings, tips::OPEN_SETTINGS);
    y += ROW_H;

    create_label(hwnd, hinstance, "Scroll mode:", LEFT_LABEL_X, y);
    let scroll_mode = create_edit(
        hwnd,
        hinstance,
        &initial.hotkeys.scroll_mode,
        ID_SCROLL_MODE,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, scroll_mode, &tips::scroll_mode(initial));
    y += ROW_H + SECTION_GAP;

    create_section(
        hwnd,
        hinstance,
        "Hints",
        LEFT_LABEL_X,
        y,
        LEFT_LABEL_X + LABEL_W + LEFT_FIELD_W,
    );
    y += SECTION_H;

    create_label(hwnd, hinstance, "Strategy:", LEFT_LABEL_X, y);
    let hint_strategy = create_combo(
        hwnd,
        hinstance,
        STRATEGY_OPTIONS.iter().map(|(_, label)| *label),
        STRATEGY_OPTIONS
            .iter()
            .position(|(s, _)| *s == initial.hints.strategy)
            .unwrap_or(0),
        ID_HINT_STRATEGY,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, hint_strategy, tips::STRATEGY);
    y += ROW_H;

    create_label(hwnd, hinstance, "Label order:", LEFT_LABEL_X, y);
    let hint_order = create_combo(
        hwnd,
        hinstance,
        ORDER_OPTIONS.iter().map(|(_, label)| *label),
        ORDER_OPTIONS
            .iter()
            .position(|(o, _)| *o == initial.hints.order)
            .unwrap_or(0),
        ID_HINT_ORDER,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, hint_order, tips::ORDER);
    y += ROW_H;

    let detected_layout = keyboard_layout::detect();
    let initial_layout = Layout::resolve(initial.keyboard.layout, detected_layout.clone());
    let preset_labels: Vec<String> = ALL_PRESETS
        .iter()
        .map(|p| alphabet_presets::preset_label_for(*p, &initial_layout))
        .collect();
    create_label(hwnd, hinstance, "Alphabet preset:", LEFT_LABEL_X, y);
    let alphabet_preset = create_combo(
        hwnd,
        hinstance,
        preset_labels.iter().map(String::as_str),
        ALL_PRESETS
            .iter()
            .position(|p| *p == initial.hints.preset)
            .unwrap_or(0),
        ID_ALPHABET_PRESET,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, alphabet_preset, tips::PRESET);
    y += ROW_H;

    create_label(hwnd, hinstance, "Custom alphabet:", LEFT_LABEL_X, y);
    let alphabet = create_edit(
        hwnd,
        hinstance,
        &initial.hints.alphabet,
        ID_ALPHABET,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, alphabet, tips::ALPHABET);
    y += ROW_H;

    create_label(hwnd, hinstance, "Custom additions:", LEFT_LABEL_X, y);
    let custom_additions = create_edit(
        hwnd,
        hinstance,
        &initial.hints.custom_additions,
        ID_CUSTOM_ADDITIONS,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, custom_additions, tips::CUSTOM_ADDITIONS);
    y += ROW_H;

    let column_w = LABEL_W + LEFT_FIELD_W + 4;
    let include_numbers = create_checkbox(
        hwnd,
        hinstance,
        "Include numbers (0-9)",
        initial.hints.include_numbers,
        ID_INCLUDE_NUMBERS,
        LEFT_LABEL_X,
        y,
        column_w,
    );
    add_tip(tooltip, hwnd, include_numbers, tips::INCLUDE_NUMBERS);
    y += ROW_H;
    let include_extended = create_checkbox(
        hwnd,
        hinstance,
        "Include extended keys (; ')",
        initial.hints.include_extended,
        ID_INCLUDE_EXTENDED,
        LEFT_LABEL_X,
        y,
        column_w,
    );
    add_tip(tooltip, hwnd, include_extended, tips::INCLUDE_EXTENDED);
    y += ROW_H;
    let exclude_ambiguous = create_checkbox(
        hwnd,
        hinstance,
        "Exclude ambiguous (O 0)",
        initial.hints.exclude_ambiguous,
        ID_EXCLUDE_AMBIGUOUS,
        LEFT_LABEL_X,
        y,
        column_w,
    );
    add_tip(tooltip, hwnd, exclude_ambiguous, tips::EXCLUDE_AMBIGUOUS);
    y += ROW_H;

    create_label(hwnd, hinstance, "Min single-key:", LEFT_LABEL_X, y);
    let min_singles = create_spinner(
        hwnd,
        hinstance,
        ID_MIN_SINGLES,
        ID_MIN_SINGLES_UD,
        LEFT_FIELD_X,
        y,
        80,
        0,
        99,
        initial.hints.min_singles as i32,
    );
    add_tip(tooltip, hwnd, min_singles, tips::MIN_SINGLES);
    y += ROW_H;

    create_label(hwnd, hinstance, "Consecutive keys:", LEFT_LABEL_X, y);
    let consecutive_keys = create_combo(
        hwnd,
        hinstance,
        CONSECUTIVE_OPTIONS.iter().map(|(_, label)| *label),
        CONSECUTIVE_OPTIONS
            .iter()
            .position(|(c, _)| *c == initial.hints.consecutive_keys)
            .unwrap_or(0),
        ID_CONSECUTIVE_KEYS,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, consecutive_keys, tips::CONSECUTIVE_KEYS);
    y += ROW_H + SECTION_GAP;

    create_section(
        hwnd,
        hinstance,
        "Keyboard",
        LEFT_LABEL_X,
        y,
        LEFT_LABEL_X + LABEL_W + LEFT_FIELD_W,
    );
    y += SECTION_H;

    create_label(hwnd, hinstance, "Layout:", LEFT_LABEL_X, y);
    let layout_labels: Vec<String> = ALL_LAYOUT_CHOICES
        .iter()
        .map(|c| layout_option_label(*c, detected_layout.as_ref()))
        .collect();
    let keyboard_layout = create_combo(
        hwnd,
        hinstance,
        layout_labels.iter().map(String::as_str),
        ALL_LAYOUT_CHOICES
            .iter()
            .position(|c| *c == initial.keyboard.layout)
            .unwrap_or(0),
        ID_KEYBOARD_LAYOUT,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, keyboard_layout, tips::KEYBOARD_LAYOUT);
    y += ROW_H;

    create_label(hwnd, hinstance, "Keyboard type:", LEFT_LABEL_X, y);
    let keyboard_geometry = create_combo(
        hwnd,
        hinstance,
        GEOMETRY_OPTIONS.iter().map(|(_, label)| *label),
        GEOMETRY_OPTIONS
            .iter()
            .position(|(g, _)| *g == initial.keyboard.geometry)
            .unwrap_or(0),
        ID_KEYBOARD_GEOMETRY,
        LEFT_FIELD_X,
        y,
        LEFT_FIELD_W,
    );
    add_tip(tooltip, hwnd, keyboard_geometry, tips::KEYBOARD_GEOMETRY);

    // ──────────────── RIGHT COLUMN ────────────────
    let mut y = PADDING;
    let right_col_end = RIGHT_LABEL_X + LABEL_W + RIGHT_FIELD_W;

    create_section(
        hwnd,
        hinstance,
        "Colors (#RRGGBB)",
        RIGHT_LABEL_X,
        y,
        right_col_end,
    );
    y += SECTION_H;

    create_label(hwnd, hinstance, "Element badge bg:", RIGHT_LABEL_X, y);
    let element_bg_initial = color_or_default(&initial.colors.element.badge_bg, "#FFE500");
    let element_bg = create_edit(
        hwnd,
        hinstance,
        &element_bg_initial,
        ID_ELEMENT_BG,
        RIGHT_FIELD_X,
        y,
        RIGHT_FIELD_W - SWATCH_W - 4,
    );
    create_swatch_button(
        hwnd,
        hinstance,
        ID_ELEMENT_BG_SWATCH,
        RIGHT_FIELD_X + RIGHT_FIELD_W - SWATCH_W,
        y,
    );
    add_tip(tooltip, hwnd, element_bg, tips::ELEMENT_BG);
    y += ROW_H;

    create_label(hwnd, hinstance, "Window badge bg:", RIGHT_LABEL_X, y);
    let window_bg_initial = color_or_default(&initial.colors.window.badge_bg, "#33AAFF");
    let window_bg = create_edit(
        hwnd,
        hinstance,
        &window_bg_initial,
        ID_WINDOW_BG,
        RIGHT_FIELD_X,
        y,
        RIGHT_FIELD_W - SWATCH_W - 4,
    );
    create_swatch_button(
        hwnd,
        hinstance,
        ID_WINDOW_BG_SWATCH,
        RIGHT_FIELD_X + RIGHT_FIELD_W - SWATCH_W,
        y,
    );
    add_tip(tooltip, hwnd, window_bg, tips::WINDOW_BG);
    y += ROW_H + SECTION_GAP;

    create_section(hwnd, hinstance, "Opacity", RIGHT_LABEL_X, y, right_col_end);
    y += SECTION_H;

    let value_label_w = 36;
    let track_w = RIGHT_FIELD_W - value_label_w - 4;
    create_label(hwnd, hinstance, "Element opacity:", RIGHT_LABEL_X, y);
    let element_opacity = create_trackbar(
        hwnd,
        hinstance,
        ID_ELEMENT_OPACITY,
        RIGHT_FIELD_X,
        y,
        track_w,
        initial.colors.element.opacity as i32,
    );
    create_value_label(
        hwnd,
        hinstance,
        ID_ELEMENT_OPACITY_LABEL,
        &format!("{}", initial.colors.element.opacity),
        RIGHT_FIELD_X + track_w + 4,
        y,
        value_label_w,
    );
    add_tip(tooltip, hwnd, element_opacity, tips::ELEMENT_OPACITY);
    y += ROW_H;

    create_label(hwnd, hinstance, "Window opacity:", RIGHT_LABEL_X, y);
    let window_opacity = create_trackbar(
        hwnd,
        hinstance,
        ID_WINDOW_OPACITY,
        RIGHT_FIELD_X,
        y,
        track_w,
        initial.colors.window.opacity as i32,
    );
    create_value_label(
        hwnd,
        hinstance,
        ID_WINDOW_OPACITY_LABEL,
        &format!("{}", initial.colors.window.opacity),
        RIGHT_FIELD_X + track_w + 4,
        y,
        value_label_w,
    );
    add_tip(tooltip, hwnd, window_opacity, tips::WINDOW_OPACITY);
    y += ROW_H;

    let element_auto = overlay::font_size_is_auto(
        initial.colors.element.font_size,
        overlay::default_element_font_size(),
    );
    let el_fs = if !element_auto {
        initial.colors.element.font_size as i32
    } else {
        overlay::default_element_font_size()
    };
    create_label(hwnd, hinstance, "Element badge size:", RIGHT_LABEL_X, y);
    let element_font_size = create_spinner(
        hwnd,
        hinstance,
        ID_ELEMENT_FONT_SIZE,
        ID_ELEMENT_FONT_SIZE_UD,
        RIGHT_FIELD_X,
        y,
        FONT_SPINNER_W,
        6,
        120,
        el_fs,
    );
    add_tip(tooltip, hwnd, element_font_size, tips::ELEMENT_FONT_SIZE);
    let element_font_auto = create_checkbox(
        hwnd,
        hinstance,
        "Auto",
        element_auto,
        ID_ELEMENT_FONT_AUTO,
        RIGHT_FIELD_X + FONT_SPINNER_W + 12,
        y,
        RIGHT_FIELD_W - FONT_SPINNER_W - 12,
    );
    add_tip(tooltip, hwnd, element_font_auto, tips::FONT_SIZE_AUTO);
    apply_font_auto(hwnd, ID_ELEMENT_FONT_AUTO);
    y += ROW_H;

    let window_auto = overlay::font_size_is_auto(
        initial.colors.window.font_size,
        overlay::default_window_font_size(),
    );
    let win_fs = if !window_auto {
        initial.colors.window.font_size as i32
    } else {
        overlay::default_window_font_size()
    };
    create_label(hwnd, hinstance, "Window badge size:", RIGHT_LABEL_X, y);
    let window_font_size = create_spinner(
        hwnd,
        hinstance,
        ID_WINDOW_FONT_SIZE,
        ID_WINDOW_FONT_SIZE_UD,
        RIGHT_FIELD_X,
        y,
        FONT_SPINNER_W,
        10,
        120,
        win_fs,
    );
    add_tip(tooltip, hwnd, window_font_size, tips::WINDOW_FONT_SIZE);
    let window_font_auto = create_checkbox(
        hwnd,
        hinstance,
        "Auto",
        window_auto,
        ID_WINDOW_FONT_AUTO,
        RIGHT_FIELD_X + FONT_SPINNER_W + 12,
        y,
        RIGHT_FIELD_W - FONT_SPINNER_W - 12,
    );
    add_tip(tooltip, hwnd, window_font_auto, tips::FONT_SIZE_AUTO);
    apply_font_auto(hwnd, ID_WINDOW_FONT_AUTO);
    y += ROW_H;

    create_label(hwnd, hinstance, "Element badge shape:", RIGHT_LABEL_X, y);
    let initial_shape = overlay::BadgeShape::from_config(&initial.colors.element.shape)
        .unwrap_or(overlay::HintStyle::elements().layout.shape);
    let badge_shape = create_combo(
        hwnd,
        hinstance,
        BADGE_SHAPE_OPTIONS.iter().map(|(_, label)| *label),
        BADGE_SHAPE_OPTIONS
            .iter()
            .position(|(shape, _)| *shape == initial_shape)
            .unwrap_or(0),
        ID_BADGE_SHAPE,
        RIGHT_FIELD_X,
        y,
        RIGHT_FIELD_W,
    );
    add_tip(tooltip, hwnd, badge_shape, tips::BADGE_SHAPE);
    y += ROW_H;

    // Element picker only: the window picker keeps whatever the file
    // says (preset default: off).
    let initial_show_leader = initial.colors.element.show_leader;
    let show_leader_checked =
        initial_show_leader.unwrap_or(overlay::HintStyle::elements().show_leader);
    let right_column_w = LABEL_W + RIGHT_FIELD_W + 4;
    let show_leader = create_checkbox(
        hwnd,
        hinstance,
        "Draw arrow from badge to target",
        show_leader_checked,
        ID_SHOW_LEADER,
        RIGHT_LABEL_X,
        y,
        right_column_w,
    );
    add_tip(tooltip, hwnd, show_leader, tips::SHOW_LEADER);
    y += ROW_H + SECTION_GAP;

    create_section(hwnd, hinstance, "Scope", RIGHT_LABEL_X, y, right_col_end);
    y += SECTION_H;

    create_label(hwnd, hinstance, "Target windows:", RIGHT_LABEL_X, y);
    let scope_mode = create_combo(
        hwnd,
        hinstance,
        SCOPE_OPTIONS.iter().map(|(_, label)| *label),
        SCOPE_OPTIONS
            .iter()
            .position(|(m, _)| *m == initial.scope.mode)
            .unwrap_or(0),
        ID_SCOPE_MODE,
        RIGHT_FIELD_X,
        y,
        RIGHT_FIELD_W,
    );
    add_tip(tooltip, hwnd, scope_mode, tips::SCOPE);
    y += ROW_H;

    create_label(hwnd, hinstance, "Max elements:", RIGHT_LABEL_X, y);
    let max_elements = create_spinner(
        hwnd,
        hinstance,
        ID_MAX_ELEMENTS,
        ID_MAX_ELEMENTS_UD,
        RIGHT_FIELD_X,
        y,
        100,
        1,
        9999,
        initial.scope.max_elements as i32,
    );
    add_tip(tooltip, hwnd, max_elements, tips::MAX_ELEMENTS);
    y += ROW_H + SECTION_GAP;

    create_section(
        hwnd,
        hinstance,
        "Performance",
        RIGHT_LABEL_X,
        y,
        right_col_end,
    );
    y += SECTION_H;

    let enable_caching = create_checkbox(
        hwnd,
        hinstance,
        "Cache element enumeration",
        initial.performance.enable_caching,
        ID_ENABLE_CACHING,
        RIGHT_LABEL_X,
        y,
        right_column_w,
    );
    add_tip(tooltip, hwnd, enable_caching, tips::ENABLE_CACHING);
    y += ROW_H;

    create_label(hwnd, hinstance, "Cache TTL (ms):", RIGHT_LABEL_X, y);
    let cache_ttl_ms = create_spinner(
        hwnd,
        hinstance,
        ID_CACHE_TTL_MS,
        ID_CACHE_TTL_UD,
        RIGHT_FIELD_X,
        y,
        100,
        0,
        60_000,
        initial.performance.cache_ttl_ms as i32,
    );
    add_tip(tooltip, hwnd, cache_ttl_ms, tips::CACHE_TTL);
    y += ROW_H + SECTION_GAP;

    let startup_now = startup::is_enabled().unwrap_or(initial.startup.launch_at_startup);
    let launch_startup = create_checkbox(
        hwnd,
        hinstance,
        "Launch jumpkey at Windows startup",
        startup_now,
        ID_LAUNCH_STARTUP,
        RIGHT_LABEL_X,
        y,
        right_column_w,
    );
    add_tip(tooltip, hwnd, launch_startup, tips::LAUNCH_STARTUP);

    // ──────────────── BUTTON ROW ────────────────
    // Anchor to the bottom of the inner client area so resizing the
    // window (if we ever add it) doesn't strand the buttons.
    let button_y = WINDOW_H - 76;
    let button_w = 140;
    let button_gap = 12;
    let total_w = button_w * 3 + button_gap * 2;
    let button_x = (WINDOW_W - total_w) / 2;

    let save_btn = create_button(
        hwnd, hinstance, "Save", ID_SAVE, button_x, button_y, button_w, true,
    );
    let cancel_btn = create_button(
        hwnd,
        hinstance,
        "Cancel",
        ID_CANCEL,
        button_x + button_w + button_gap,
        button_y,
        button_w,
        false,
    );
    let reset_btn = create_button(
        hwnd,
        hinstance,
        "Reset to Defaults",
        ID_RESET,
        button_x + (button_w + button_gap) * 2,
        button_y,
        button_w,
        false,
    );
    add_tip(tooltip, hwnd, save_btn, tips::SAVE);
    add_tip(tooltip, hwnd, cancel_btn, tips::CANCEL);
    add_tip(tooltip, hwnd, reset_btn, tips::RESET);

    let state = Box::new(State {
        pick_element,
        pick_window,
        open_settings,
        scroll_mode,
        alphabet,
        hint_strategy,
        hint_order,
        alphabet_preset,
        keyboard_layout,
        keyboard_geometry,
        consecutive_keys,
        detected_layout,
        include_numbers,
        include_extended,
        exclude_ambiguous,
        custom_additions,
        min_singles,
        element_bg,
        window_bg,
        element_opacity,
        window_opacity,
        show_leader,
        badge_shape,
        scope_mode,
        max_elements,
        enable_caching,
        cache_ttl_ms,
        element_font_size,
        window_font_size,
        element_font_auto,
        window_font_auto,
        launch_startup,
        initial_colors: initial.colors.clone(),
        initial_scroll: initial.scroll.clone(),
        saved_config: None,
    });
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

fn color_or_default(value: &str, default_hex: &str) -> String {
    if value.trim().is_empty() {
        default_hex.to_string()
    } else {
        value.to_string()
    }
}

// ──────────────────── Win32 control helpers ────────────────────

unsafe fn create_section(
    parent: HWND,
    hinstance: HINSTANCE,
    text: &str,
    x: i32,
    y: i32,
    end_x: i32,
) {
    let text_w = to_wide(text);
    let _ = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE,
        x,
        y,
        end_x - x,
        20,
        parent,
        HMENU::default(),
        hinstance,
        None,
    );
}

unsafe fn create_label(parent: HWND, hinstance: HINSTANCE, text: &str, x: i32, y: i32) {
    let text_w = to_wide(text);
    let _ = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE),
        x,
        y + 6,
        LABEL_W,
        20,
        parent,
        HMENU::default(),
        hinstance,
        None,
    );
}

unsafe fn create_value_label(
    parent: HWND,
    hinstance: HINSTANCE,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
) -> HWND {
    let text_w = to_wide(text);
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_LEFT_STYLE),
        x,
        y + 6,
        w,
        20,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()))
}

unsafe fn create_edit(
    parent: HWND,
    hinstance: HINSTANCE,
    initial_text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
) -> HWND {
    let text_w = to_wide(initial_text);
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD
            | WS_VISIBLE
            | WS_BORDER
            | WS_TABSTOP
            | WINDOW_STYLE((ES_AUTOHSCROLL | ES_LEFT) as u32),
        x,
        y,
        w,
        24,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()))
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_checkbox(
    parent: HWND,
    hinstance: HINSTANCE,
    text: &str,
    checked: bool,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
) -> HWND {
    let text_w = to_wide(text);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        x,
        y + 4,
        w,
        24,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()));
    if checked && !hwnd.0.is_null() {
        SendMessageW(hwnd, BM_SETCHECK, WPARAM(BST_CHECKED.0 as usize), LPARAM(0));
    }
    hwnd
}

/// Create a non-editable dropdown (CBS_DROPDOWNLIST) with the given
/// items and pre-select `selected_index`. Returns the combobox HWND so
/// the caller can read the active selection on Save.
#[allow(clippy::too_many_arguments)]
unsafe fn create_combo<'a, I: IntoIterator<Item = &'a str>>(
    parent: HWND,
    hinstance: HINSTANCE,
    items: I,
    selected_index: usize,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
) -> HWND {
    let style = CBS_DROPDOWNLIST | CBS_HASSTRINGS;
    let height = 200;
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("COMBOBOX"),
        PCWSTR::null(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(style as u32),
        x,
        y,
        w,
        height,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()));
    if hwnd.0.is_null() {
        return hwnd;
    }
    for item in items {
        let wide = to_wide(item);
        SendMessageW(
            hwnd,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
        );
    }
    SendMessageW(hwnd, CB_SETCURSEL, WPARAM(selected_index), LPARAM(0));
    hwnd
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_button(
    parent: HWND,
    hinstance: HINSTANCE,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    default: bool,
) -> HWND {
    let text_w = to_wide(text);
    let style_bits = if default {
        BS_DEFPUSHBUTTON
    } else {
        BS_PUSHBUTTON
    };
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style_bits as u32),
        x,
        y,
        w,
        30,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()))
}

/// Owner-drawn color swatch button. We hand-paint it in
/// [`window_proc`]'s `WM_DRAWITEM` handler by reading the *adjacent*
/// edit field's text on each repaint, so the swatch always reflects
/// whatever the user typed without an extra state field. Clicking it
/// opens [`ChooseColorW`].
unsafe fn create_swatch_button(
    parent: HWND,
    hinstance: HINSTANCE,
    id: usize,
    x: i32,
    y: i32,
) -> HWND {
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
        x,
        y,
        SWATCH_W,
        24,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()))
}

/// Horizontal trackbar (`msctls_trackbar32`) with a fixed 0..=100
/// range tuned for opacity. WM_HSCROLL events flow back to the
/// parent's window proc for the live-update sibling label.
unsafe fn create_trackbar(
    parent: HWND,
    hinstance: HINSTANCE,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    initial: i32,
) -> HWND {
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        TRACKBAR_CLASS,
        PCWSTR::null(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(TBS_HORZ | TBS_AUTOTICKS),
        x,
        y + 2,
        w,
        28,
        parent,
        HMENU(id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()));
    if hwnd.0.is_null() {
        return hwnd;
    }
    // Range encoded as MAKELONG(min, max) per TBM_SETRANGE convention.
    let range = (0i16 as u16 as i32) | ((100i32) << 16);
    SendMessageW(hwnd, TBM_SETRANGE, WPARAM(1), LPARAM(range as isize));
    SendMessageW(hwnd, TBM_SETPAGESIZE, WPARAM(0), LPARAM(10));
    SendMessageW(hwnd, TBM_SETTICFREQ, WPARAM(10), LPARAM(0));
    SendMessageW(
        hwnd,
        TBM_SETPOS,
        WPARAM(1),
        LPARAM(initial.clamp(0, 100) as isize),
    );
    hwnd
}

/// Bounded integer spinner: an [edit | ▲▼] composite where the
/// UpDown is an `msctls_updown32` control auto-buddied to the edit
/// field created immediately before it. The returned HWND is the
/// **spinner** (read with `UDM_GETPOS32`), not the edit; UDS_SETBUDDYINT
/// keeps the edit text in sync with the spinner's integer value.
#[allow(clippy::too_many_arguments)]
unsafe fn create_spinner(
    parent: HWND,
    hinstance: HINSTANCE,
    edit_id: usize,
    spinner_id: usize,
    x: i32,
    y: i32,
    w: i32,
    min: i32,
    max: i32,
    initial: i32,
) -> HWND {
    let _edit = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        PCWSTR::null(),
        WS_CHILD
            | WS_VISIBLE
            | WS_BORDER
            | WS_TABSTOP
            | WINDOW_STYLE((ES_AUTOHSCROLL | ES_NUMBER | ES_LEFT) as u32),
        x,
        y,
        w,
        24,
        parent,
        HMENU(edit_id as *mut c_void),
        hinstance,
        None,
    );
    let spinner = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        UPDOWN_CLASS,
        PCWSTR::null(),
        WS_CHILD
            | WS_VISIBLE
            | WINDOW_STYLE(UDS_AUTOBUDDY | UDS_SETBUDDYINT | UDS_ALIGNRIGHT | UDS_ARROWKEYS),
        0,
        0,
        0,
        0,
        parent,
        HMENU(spinner_id as *mut c_void),
        hinstance,
        None,
    )
    .unwrap_or(HWND(std::ptr::null_mut()));
    if spinner.0.is_null() {
        return spinner;
    }
    SendMessageW(
        spinner,
        UDM_SETRANGE32,
        WPARAM(min as usize),
        LPARAM(max as isize),
    );
    SendMessageW(spinner, UDM_SETPOS32, WPARAM(0), LPARAM(initial as isize));
    spinner
}

/// Register `tool_hwnd` with `tooltip` so hovering the tool surfaces
/// `text` after the system's tooltip delay. `TTF_SUBCLASS` lets the
/// tooltip control auto-handle WM_MOUSEMOVE on the tool — we don't
/// have to forward events manually.
unsafe fn add_tip(tooltip: HWND, parent: HWND, tool: HWND, text: &str) {
    if tooltip.0.is_null() || tool.0.is_null() {
        return;
    }
    let mut text_w = to_wide(text);
    let mut ti = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TOOLTIP_FLAGS(TTF_IDISHWND.0 | TTF_SUBCLASS.0),
        hwnd: parent,
        uId: tool.0 as usize,
        lpszText: PWSTR(text_w.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(
        tooltip,
        TTM_ADDTOOLW,
        WPARAM(0),
        LPARAM(&mut ti as *mut _ as isize),
    );
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if notif == CBN_SELCHANGE && id == ID_KEYBOARD_LAYOUT {
                refresh_preset_labels();
            }
            if notif == BN_CLICKED {
                match id {
                    ID_SAVE => on_save(hwnd),
                    ID_CANCEL => {
                        let _ = DestroyWindow(hwnd);
                    }
                    ID_RESET => on_reset(hwnd),
                    ID_ELEMENT_FONT_AUTO | ID_WINDOW_FONT_AUTO => apply_font_auto(hwnd, id),
                    other if is_swatch_id(other) => on_swatch_clicked(hwnd, other),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        // Trackbar drags / arrow keys arrive as WM_HSCROLL on the
        // *parent*. We mirror the new position into the sibling
        // value-label so the user sees the number live as they drag.
        WM_HSCROLL => {
            let track_hwnd = HWND(lparam.0 as *mut c_void);
            update_trackbar_label(hwnd, track_hwnd);
            LRESULT(0)
        }
        // Owner-drawn swatch buttons. We paint the rectangle with the
        // color the adjacent edit field currently holds, so editing
        // the hex updates the swatch with no extra plumbing.
        WM_DRAWITEM => {
            let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let id = dis.CtlID as usize;
            if is_swatch_id(id) {
                draw_swatch(dis);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // Close the settings window when Escape is pressed
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        // The pump in `show` ends when the window is gone; posting a quit
        // here would reach the main loop if the dialog closed some other
        // way, and stop jumpkey.
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Paint a swatch button with the color encoded in its sibling
/// edit field. Falls back to a white rectangle when the hex parse
/// fails so the button stays visible (instead of the system
/// default gradient, which would suggest "no color set").
unsafe fn draw_swatch(dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as usize;
    let edit_id = swatch_to_edit_id(id);
    let swatch_hwnd = dis.hwndItem;
    let parent_window = GetParent(swatch_hwnd).unwrap_or(HWND(std::ptr::null_mut()));
    let edit_hwnd = GetDlgItem(parent_window, edit_id as i32).unwrap_or(HWND(std::ptr::null_mut()));
    let hex = if edit_hwnd.0.is_null() {
        String::new()
    } else {
        read_text(edit_hwnd)
    };
    let rgb = match overlay::parse_hex_color(&hex) {
        // overlay::parse_hex_color returns COLORREF in 0x00BBGGRR
        // already, which is exactly what FillRect wants.
        Ok(c) => COLORREF(c.0 & 0x00FF_FFFF),
        Err(_) => COLORREF(0x00FFFFFF),
    };
    let brush = CreateSolidBrush(rgb);
    if !brush.is_invalid() {
        FillRect(dis.hDC, &dis.rcItem, brush);
        let _ = DeleteObject(brush);
    }
    // 1px frame so the swatch reads as a clickable control even when
    // its colour matches the dialog's white background.
    let frame_brush = CreateSolidBrush(COLORREF(0x00808080));
    if !frame_brush.is_invalid() {
        FrameRect(dis.hDC, &dis.rcItem, frame_brush);
        let _ = DeleteObject(frame_brush);
    }
}

/// Map a swatch button id back to the edit-field id whose text it
/// mirrors. Centralising the pairing here means the WM_DRAWITEM and
/// click handlers never disagree.
fn swatch_to_edit_id(swatch_id: usize) -> usize {
    match swatch_id {
        ID_ELEMENT_BG_SWATCH => ID_ELEMENT_BG,
        ID_WINDOW_BG_SWATCH => ID_WINDOW_BG,
        _ => swatch_id,
    }
}

/// Open `ChooseColorW` with the swatch's current color as the seed,
/// and write the picked color back to the sibling edit field on OK.
/// `InvalidateRect`-ing the swatch forces an immediate repaint with
/// the new colour.
unsafe fn on_swatch_clicked(parent: HWND, swatch_id: usize) {
    let edit_id = swatch_to_edit_id(swatch_id);
    let edit_hwnd = match GetDlgItem(parent, edit_id as i32) {
        Ok(h) if !h.0.is_null() => h,
        _ => return,
    };
    let initial_hex = read_text(edit_hwnd);
    let initial_rgb = overlay::parse_hex_color(&initial_hex)
        .map(|c| c.0 & 0x00FF_FFFF)
        .unwrap_or(0x00FFFFFF);
    // ChooseColorW requires a writable 16-element COLORREF table for
    // user-defined "custom" colors; we don't persist them between
    // openings (could be added if requested) but the API insists on
    // a buffer regardless.
    let mut custom: [COLORREF; 16] = [COLORREF(0xFFFFFF); 16];
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: parent,
        rgbResult: COLORREF(initial_rgb),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        ..Default::default()
    };
    let picked = ChooseColorW(&mut cc).as_bool();
    if !picked {
        return;
    }
    // ChooseColorW returns the value as 0x00BBGGRR (Windows COLORREF),
    // but our config stores #RRGGBB. Swap the byte order.
    let bgr = cc.rgbResult.0;
    let r = bgr & 0xFF;
    let g = (bgr >> 8) & 0xFF;
    let b = (bgr >> 16) & 0xFF;
    let hex = format!("#{:02X}{:02X}{:02X}", r, g, b);
    let hex_w = to_wide(&hex);
    let _ = SetWindowTextW(edit_hwnd, PCWSTR(hex_w.as_ptr()));
    if let Ok(swatch_hwnd) = GetDlgItem(parent, swatch_id as i32) {
        if !swatch_hwnd.0.is_null() {
            let _ = InvalidateRect(swatch_hwnd, None, true);
        }
    }
}

/// On every drag/keystroke of a trackbar, refresh the matching
/// numeric label so the user sees the current value without having
/// to release the slider. Unknown trackbar HWNDs are silently
/// ignored — better than crashing if a future control sneaks past.
unsafe fn update_trackbar_label(parent: HWND, track: HWND) {
    if track.0.is_null() {
        return;
    }
    let pos = SendMessageW(track, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;

    let label_id = STATE.with(|s| {
        let st = s.borrow();
        let st = st.as_ref()?;
        if track == st.element_opacity {
            Some(ID_ELEMENT_OPACITY_LABEL)
        } else if track == st.window_opacity {
            Some(ID_WINDOW_OPACITY_LABEL)
        } else {
            None
        }
    });
    if let Some(id) = label_id {
        if let Ok(label_hwnd) = GetDlgItem(parent, id as i32) {
            if !label_hwnd.0.is_null() {
                let text = format!("{}", pos.clamp(0, 100));
                let text_w = to_wide(&text);
                let _ = SetWindowTextW(label_hwnd, PCWSTR(text_w.as_ptr()));
            }
        }
    }
}

unsafe fn on_save(hwnd: HWND) {
    let (cfg, launch_startup) = match collect_config() {
        Some(v) => v,
        None => return,
    };

    if let Err(e) = validate(&cfg) {
        notification::error(
            "Invalid settings",
            &format!("{e}\n\nPlease fix and try again."),
        );
        return;
    }

    if let Err(e) = cfg.save() {
        notification::error("Failed to save config", &format!("{e}"));
        return;
    }

    if let Err(e) = startup::set_enabled(launch_startup) {
        notification::warn(
            "Couldn't update Windows startup",
            &format!("Settings were saved, but the startup registry update failed:\n{e}"),
        );
    }

    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.saved_config = Some(cfg);
        }
    });

    let _ = DestroyWindow(hwnd);
}

/// Apply built-in defaults: delete the on-disk config (so a fresh
/// `Config::default()` is what next launch would also see), persist
/// a fresh `Config::default()` so the [`show`] caller can hot-apply
/// it immediately (matching the user's expectation that "Reset"
/// applies right now, not on next launch), and turn off the
/// launch-at-startup registry entry to match the default `false`.
/// Selected layout choice in the Keyboard → Layout combo.
unsafe fn selected_layout_choice(st: &State) -> LayoutChoice {
    ALL_LAYOUT_CHOICES
        .get(combo_selection(st.keyboard_layout))
        .copied()
        .unwrap_or_default()
}

/// Re-label the alphabet-preset combo for the currently selected layout
/// (e.g. "Home row (aoeuidhtn)" after switching to Dvorak), keeping the
/// selection.
fn refresh_preset_labels() {
    STATE.with(|s| {
        let state = s.borrow();
        let Some(st) = state.as_ref() else { return };
        unsafe {
            let layout = Layout::resolve(selected_layout_choice(st), st.detected_layout.clone());
            let selected = combo_selection(st.alphabet_preset);
            SendMessageW(st.alphabet_preset, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for p in ALL_PRESETS {
                let wide = to_wide(&alphabet_presets::preset_label_for(*p, &layout));
                SendMessageW(
                    st.alphabet_preset,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide.as_ptr() as isize),
                );
            }
            SendMessageW(
                st.alphabet_preset,
                CB_SETCURSEL,
                WPARAM(selected),
                LPARAM(0),
            );
        }
    });
}

unsafe fn on_reset(hwnd: HWND) {
    let defaults = Config::default();

    if let Err(e) = Config::delete_file() {
        notification::error("Couldn't reset config", &format!("{e}"));
        return;
    }
    // Re-write defaults so any external watcher (and the next launch
    // load path) sees a known-good file rather than relying on the
    // implicit `Default` fallback. Best-effort: a write failure here
    // is non-fatal because the running process gets the defaults
    // returned regardless.
    if let Err(e) = defaults.save() {
        tracing::warn!(error = ?e, "couldn't re-write defaults to config.toml after reset");
    }
    if let Err(e) = startup::set_enabled(defaults.startup.launch_at_startup) {
        notification::warn(
            "Reset partially complete",
            &format!("Config was reset, but the startup registry update failed:\n{e}"),
        );
    }

    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.saved_config = Some(defaults);
        }
    });

    let _ = DestroyWindow(hwnd);
}

fn collect_config() -> Option<(Config, bool)> {
    STATE.with(|s| {
        let state = s.borrow();
        let st = state.as_ref()?;
        let pick_element = unsafe { read_text(st.pick_element) };
        let pick_window = unsafe { read_text(st.pick_window) };
        let open_settings = unsafe { read_text(st.open_settings) };
        let scroll_mode = unsafe { read_text(st.scroll_mode) };
        let alphabet = unsafe { read_text(st.alphabet) };
        let custom_additions = unsafe { read_text(st.custom_additions) };
        let element_bg = unsafe { read_text(st.element_bg) };
        let window_bg = unsafe { read_text(st.window_bg) };
        let element_opacity = unsafe { trackbar_pos(st.element_opacity) };
        let window_opacity = unsafe { trackbar_pos(st.window_opacity) };
        let strategy_idx = unsafe { combo_selection(st.hint_strategy) };
        let strategy = STRATEGY_OPTIONS
            .get(strategy_idx)
            .map(|(s, _)| *s)
            .unwrap_or_default();
        let order_idx = unsafe { combo_selection(st.hint_order) };
        let order = ORDER_OPTIONS
            .get(order_idx)
            .map(|(o, _)| *o)
            .unwrap_or_default();
        let consecutive_keys = CONSECUTIVE_OPTIONS
            .get(unsafe { combo_selection(st.consecutive_keys) })
            .map(|(c, _)| *c)
            .unwrap_or_default();
        let layout_choice = unsafe { selected_layout_choice(st) };
        let geometry = GEOMETRY_OPTIONS
            .get(unsafe { combo_selection(st.keyboard_geometry) })
            .map(|(g, _)| *g)
            .unwrap_or_default();
        let layout = Layout::resolve(layout_choice, st.detected_layout.clone());
        let preset_idx = unsafe { combo_selection(st.alphabet_preset) };
        let preset = ALL_PRESETS
            .get(preset_idx)
            .copied()
            .unwrap_or(AlphabetPreset::HomeRow);
        let scope_idx = unsafe { combo_selection(st.scope_mode) };
        let scope_mode = SCOPE_OPTIONS
            .get(scope_idx)
            .map(|(m, _)| *m)
            .unwrap_or_default();
        let max_elements = unsafe { spinner_value(st.max_elements) }.max(1) as usize;
        let cache_ttl_ms = unsafe { spinner_value(st.cache_ttl_ms) }.max(0) as u64;
        let include_numbers = unsafe { is_checked(st.include_numbers) };
        let include_extended = unsafe { is_checked(st.include_extended) };
        let exclude_ambiguous = unsafe { is_checked(st.exclude_ambiguous) };
        let min_singles = unsafe { spinner_value(st.min_singles) }.max(0) as usize;
        let enable_caching = unsafe { is_checked(st.enable_caching) };
        let show_leader_checked = unsafe { is_checked(st.show_leader) };
        // Keep the file's value (often None = preset default) unless the
        // user actually changed the checkbox from how we showed it, so
        // saving other settings never hard-pins the leader preference.
        let init = &st.initial_colors;
        let shown_show_leader = init
            .element
            .show_leader
            .unwrap_or(overlay::HintStyle::elements().show_leader);
        let show_leader = if show_leader_checked == shown_show_leader {
            init.element.show_leader
        } else {
            Some(show_leader_checked)
        };
        // Same idea for the shape: an untouched combo keeps whatever the
        // file had (usually "" = preset default).
        let chosen_shape = BADGE_SHAPE_OPTIONS
            .get(unsafe { combo_selection(st.badge_shape) })
            .map(|(shape, _)| *shape)
            .unwrap_or(overlay::BadgeShape::Callout);
        let initial_shape = overlay::BadgeShape::from_config(&init.element.shape)
            .unwrap_or(overlay::HintStyle::elements().layout.shape);
        let element_shape = if chosen_shape == initial_shape {
            init.element.shape.clone()
        } else {
            match chosen_shape {
                overlay::BadgeShape::Callout => "callout".to_string(),
                overlay::BadgeShape::Rect => "rect".to_string(),
            }
        };
        // `0` = auto (DPI-scaled preset size), chosen by the Auto boxes.
        let element_font_size = if unsafe { is_checked(st.element_font_auto) } {
            0
        } else {
            unsafe { spinner_value(st.element_font_size) }.clamp(6, 120) as u8
        };
        let window_font_size = if unsafe { is_checked(st.window_font_auto) } {
            0
        } else {
            unsafe { spinner_value(st.window_font_size) }.clamp(10, 120) as u8
        };
        let launch_startup = unsafe { is_checked(st.launch_startup) };

        // For non-Custom presets the "custom alphabet" field is a
        // preview / power-user override only — we always rebuild the
        // final alphabet from the preset on Save so the dropdown is
        // the source of truth. Users wanting a fully bespoke alphabet
        // pick the "Custom" preset, which preserves the field
        // verbatim through `build_alphabet`.
        let hints_partial = HintConfig {
            alphabet: if alphabet.trim().is_empty() {
                DEFAULT_ALPHABET.to_string()
            } else {
                alphabet
            },
            strategy,
            preset,
            include_numbers,
            include_extended,
            exclude_ambiguous,
            custom_additions,
            min_singles,
            order,
            consecutive_keys,
        };
        // Materialise the preset choices into a concrete alphabet
        // string before we save. This way `config.toml` always has a
        // ready-to-use alphabet — even if a future build can't read
        // the preset enum (or someone hand-edits the field), the
        // engine still gets a usable character set.
        let resolved_alphabet =
            alphabet_presets::build_alphabet_for(&hints_partial, &layout, geometry);
        let hints = HintConfig {
            alphabet: resolved_alphabet,
            ..hints_partial
        };

        let cfg = Config {
            hotkeys: HotkeyBindings {
                pick_element,
                pick_window,
                open_settings,
                scroll_mode,
            },
            hints,
            colors: ColorConfig {
                element: BadgeColors {
                    badge_bg: element_bg,
                    opacity: element_opacity,
                    show_leader,
                    font_size: element_font_size,
                    shape: element_shape,
                    ..init.element.clone()
                },
                window: BadgeColors {
                    badge_bg: window_bg,
                    opacity: window_opacity,
                    font_size: window_font_size,
                    ..init.window.clone()
                },
            },
            startup: StartupConfig {
                launch_at_startup: launch_startup,
            },
            scope: ScopeConfig {
                mode: scope_mode,
                max_elements,
            },
            performance: PerformanceConfig {
                enable_caching,
                cache_ttl_ms,
            },
            keyboard: KeyboardConfig {
                layout: layout_choice,
                geometry,
            },
            scroll: st.initial_scroll.clone(),
        };
        Some((cfg, launch_startup))
    })
}

/// Read the currently selected index of a CBS_DROPDOWNLIST combobox.
/// Returns 0 when the box is empty or in error so the caller can
/// dispatch through `STRATEGY_OPTIONS` / `SCOPE_OPTIONS` arrays
/// without needing an Option dance.
unsafe fn combo_selection(hwnd: HWND) -> usize {
    let r = SendMessageW(hwnd, CB_GETCURSEL, WPARAM(0), LPARAM(0));
    if r.0 < 0 {
        0
    } else {
        r.0 as usize
    }
}

/// True when the BS_AUTOCHECKBOX `hwnd` is currently checked.
unsafe fn is_checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize
}

/// Current trackbar position, clamped to the 0..=100 opacity range
/// the dialog uses everywhere. A null HWND (e.g. trackbar creation
/// failed) returns the "use preset default" sentinel of 0.
unsafe fn trackbar_pos(hwnd: HWND) -> u8 {
    if hwnd.0.is_null() {
        return 0;
    }
    let raw = SendMessageW(hwnd, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
    raw.clamp(0, 100) as u8
}

/// Sync a size spinner with its "Auto" checkbox: auto greys out the
/// spinner and shows the built-in size at 100 %; manual re-enables it.
unsafe fn apply_font_auto(parent: HWND, auto_id: usize) {
    let (edit_id, ud_id, suggested) = match auto_id {
        ID_ELEMENT_FONT_AUTO => (
            ID_ELEMENT_FONT_SIZE,
            ID_ELEMENT_FONT_SIZE_UD,
            overlay::default_element_font_size(),
        ),
        _ => (
            ID_WINDOW_FONT_SIZE,
            ID_WINDOW_FONT_SIZE_UD,
            overlay::default_window_font_size(),
        ),
    };
    let item = |id: usize| GetDlgItem(parent, id as i32).unwrap_or(HWND(std::ptr::null_mut()));
    let auto = is_checked(item(auto_id));
    let ud = item(ud_id);
    if auto && !ud.0.is_null() {
        SendMessageW(ud, UDM_SETPOS32, WPARAM(0), LPARAM(suggested as isize));
    }
    for h in [item(edit_id), ud] {
        if !h.0.is_null() {
            let _ = EnableWindow(h, !auto);
        }
    }
}

/// Current value of an UpDown spinner, read via UDM_GETPOS32 so the
/// signed range stays intact (UDM_GETPOS would clamp to 16 bits).
unsafe fn spinner_value(spinner: HWND) -> i32 {
    if spinner.0.is_null() {
        return 0;
    }
    SendMessageW(spinner, UDM_GETPOS32, WPARAM(0), LPARAM(0)).0 as i32
}

fn validate(cfg: &Config) -> Result<()> {
    hotkey::parse_hotkey(&cfg.hotkeys.pick_element)
        .map_err(|e| anyhow::anyhow!("Pick element hotkey is invalid:\n  {e}"))?;
    hotkey::parse_hotkey(&cfg.hotkeys.pick_window)
        .map_err(|e| anyhow::anyhow!("Pick window hotkey is invalid:\n  {e}"))?;
    hotkey::parse_hotkey(&cfg.hotkeys.open_settings)
        .map_err(|e| anyhow::anyhow!("Open settings hotkey is invalid:\n  {e}"))?;
    hotkey::chord_from_str(&cfg.hotkeys.scroll_mode)
        .map_err(|e| anyhow::anyhow!("Scroll mode hotkey is invalid:\n  {e}"))?;

    if cfg.hints.alphabet.trim().is_empty() {
        anyhow::bail!("Hint alphabet must not be empty.");
    }

    if !cfg.colors.element.badge_bg.trim().is_empty() {
        overlay::parse_hex_color(&cfg.colors.element.badge_bg)
            .map_err(|e| anyhow::anyhow!("Element badge color is invalid:\n  {e}"))?;
    }
    if !cfg.colors.window.badge_bg.trim().is_empty() {
        overlay::parse_hex_color(&cfg.colors.window.badge_bg)
            .map_err(|e| anyhow::anyhow!("Window badge color is invalid:\n  {e}"))?;
    }

    Ok(())
}

unsafe fn read_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let read = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..read as usize])
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
