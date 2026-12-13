//! Pick any visible top-level window across all monitors using a
//! Vimium-style hint overlay.
//!
//! The flow is:
//!
//! 1. [`enumerate_visible`] walks every top-level HWND with [`EnumWindows`]
//!    and filters out the noise (cloaked UWP shells, tool windows, the
//!    desktop, zero-size or off-screen windows).
//! 2. [`window_hints`] places each window's label on its frame, with its
//!    title beside it. The pick machine (`crate::app`) shows them and
//!    reads the keys, like the element picker's.
//! 3. [`focus`] brings the chosen window to the foreground.

use anyhow::{Context, Result};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
    IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow, ShowWindow, GA_ROOTOWNER,
    GWL_EXSTYLE, SW_RESTORE, WS_EX_TOOLWINDOW,
};

use crate::windows::overlay::Hint;
use crate::Bounds;

/// Metadata about a candidate top-level window.
#[derive(Debug, Clone)]
pub struct TopLevelWindow {
    /// Native window handle.
    pub hwnd: HWND,
    /// Title bar text. May be empty for some apps; we filter those out
    /// during enumeration so callers never see them.
    pub title: String,
    /// Visible frame in screen coordinates. We use DWM's "extended frame
    /// bounds" when available, which excludes the invisible 7px shadow
    /// border `GetWindowRect` reports on Win10+.
    pub bounds: Bounds,
    /// True when the window is minimized. `bounds` is then a synthetic
    /// placeholder (top-left of the primary monitor) for badge placement
    /// in the window picker, not a real on-screen frame — callers doing
    /// geometry (e.g. occlusion) must ignore it.
    pub is_minimized: bool,
}

// SAFETY: HWND is just a wrapper around a raw pointer used as an opaque
// handle. We never deref it; we hand it back to Win32 APIs. Sending it
// across threads is fine in practice.
unsafe impl Send for TopLevelWindow {}

struct EnumData {
    windows: Vec<TopLevelWindow>,
    total: usize,
}

/// Enumerate every visible, user-pickable top-level window.
///
/// Filters applied (in order, cheapest first):
///
/// - `IsWindowVisible` must be true.
/// - Window must not be cloaked (`DWMWA_CLOAKED == 0`). This skips the
///   ghost windows UWP/Win10+ leaves behind for closed Store apps.
/// - Must be its own root owner (`GetAncestor(GA_ROOTOWNER) == hwnd`).
///   Filters out child popups / tooltips that EnumWindows still surfaces.
/// - `WS_EX_TOOLWINDOW` must not be set. Filters trayed utilities and
///   floating tool palettes that don't show in Alt-Tab either.
/// - Class name must not be the desktop shell (`Progman`, `WorkerW`).
/// - Title must be non-empty (a window with no title is rarely something
///   the user means to pick).
/// - Frame must have positive area.
pub fn enumerate_visible() -> Result<Vec<TopLevelWindow>> {
    let mut data = EnumData {
        windows: Vec::with_capacity(32),
        total: 0,
    };
    let data_ptr: *mut EnumData = &mut data;

    // SAFETY: We pass our data via LPARAM; the callback's lifetime is
    // bounded by EnumWindows itself, which is synchronous.
    unsafe {
        EnumWindows(Some(enum_proc), LPARAM(data_ptr as isize)).context("EnumWindows failed")?;
    }

    tracing::debug!(
        found = data.windows.len(),
        total = data.total,
        filtered = data.total - data.windows.len(),
        "enumerate_visible complete"
    );
    Ok(data.windows)
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let data = &mut *(lparam.0 as *mut EnumData);
    data.total += 1;

    if let Some(w) = describe(hwnd) {
        data.windows.push(w);
    }
    // Always continue enumeration, even on errors for individual windows.
    BOOL(1)
}

unsafe fn describe(hwnd: HWND) -> Option<TopLevelWindow> {
    if !IsWindowVisible(hwnd).as_bool() {
        return None;
    }

    // Skip *any* cloaked window. In practice, cloaked != 0 covers:
    // - DWM_CLOAKED_APP (1): hidden by the app itself.
    // - DWM_CLOAKED_SHELL (2): suspended by the shell. On Win10/11 this is
    //   what you get for backgrounded UWP apps the user opened months ago
    //   (Calculator, Media Player, Settings, Photos, …) — they show up in
    //   `EnumWindows` even though the user hasn't touched them in this
    //   session, and including them clutters the picker with apps that
    //   aren't actually visible on any monitor.
    // - DWM_CLOAKED_INHERITED (4): inherited from owner.
    //
    // True "this window is on another Windows virtual desktop" is also
    // surfaced as cloaked=2, but excluding those is the lesser of two
    // evils: most users don't run multiple virtual desktops, and the ones
    // that do can switch desktops with Win+Ctrl+Arrow first.
    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut _ as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        tracing::trace!(?hwnd, cloaked = %cloaked, "skipped: cloaked window");
        return None;
    }

    // Skip child popups / tool tips that EnumWindows still walks.
    if GetAncestor(hwnd, GA_ROOTOWNER) != hwnd {
        return None;
    }

    // Skip tool windows (tray utilities, floating palettes).
    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return None;
    }

    // Skip the desktop shell and worker windows.
    let class = window_class_name(hwnd);
    if is_shell_class(&class) {
        tracing::trace!(?hwnd, class = %class, "skipped: shell class");
        return None;
    }

    let title = window_title(hwnd);
    if title.is_empty() {
        tracing::trace!(?hwnd, class = %class, "skipped: empty title");
        return None;
    }

    // For minimized windows, GetWindowRect returns off-screen coordinates
    // (-32000, -32000). Anchor the badge at the top-left of the primary
    // monitor so the user can still see and pick it; `focus()` will
    // restore the window when chosen.
    let is_minimized = IsIconic(hwnd).as_bool();
    let bounds = if is_minimized {
        Bounds {
            x: 0,
            y: 0,
            width: 200,
            height: 40,
        }
    } else {
        visible_frame(hwnd)?
    };

    if bounds.width <= 0 || bounds.height <= 0 {
        tracing::trace!(?hwnd, title = %title, "skipped: invalid dimensions");
        return None;
    }

    tracing::trace!(
        ?hwnd,
        title = %title,
        class = %class,
        x = bounds.x,
        y = bounds.y,
        width = bounds.width,
        height = bounds.height,
        is_minimized,
        "window included"
    );

    Some(TopLevelWindow {
        hwnd,
        title,
        bounds,
        is_minimized,
    })
}

unsafe fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// True for the desktop shell's own windows: the desktop (`Progman`,
/// `WorkerW`) and the taskbar (`Shell_TrayWnd`). These are never pick
/// targets, and when one of them has focus there is no meaningful
/// "active window".
pub(crate) fn is_shell_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd")
}

/// True when `hwnd` is one of the desktop shell's windows (see
/// [`is_shell_class`]).
pub(crate) unsafe fn is_shell_window(hwnd: HWND) -> bool {
    is_shell_class(&window_class_name(hwnd))
}

unsafe fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Prefer DWM's extended frame bounds over `GetWindowRect`. The latter
/// includes the invisible drop-shadow margin Win10+ adds around top-level
/// windows (~7px on each side), which would offset our hint badge into
/// empty space.
pub(crate) unsafe fn visible_frame(hwnd: HWND) -> Option<Bounds> {
    let mut rect = RECT::default();
    let dwm = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut _ as *mut _,
        std::mem::size_of::<RECT>() as u32,
    );
    if dwm.is_err() {
        // Fall back to plain GetWindowRect on older Windows or on errors.
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
    }
    Some(Bounds {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    })
}

/// The window picker's hints: `labels[i]` at the top-left of
/// `windows[i]`'s visible frame (anchored to the title bar, which is
/// predictable and rarely hidden by the window's own content), with
/// the window's title in a pill beside it, so two maximized windows on
/// one monitor can be told apart.
pub fn window_hints<'a>(
    windows: impl IntoIterator<Item = &'a TopLevelWindow>,
    labels: &[String],
) -> Vec<Hint> {
    windows
        .into_iter()
        .zip(labels)
        .map(|(w, l)| Hint {
            bounds: w.bounds,
            label: l.clone(),
            extra: Some(w.title.clone()),
        })
        .collect()
}

/// Whether `hwnd` still names a window (the pre-action check for
/// window picks: a window that closed while its label showed). A
/// minimized window still counts; focusing restores it.
pub fn exists(hwnd: HWND) -> bool {
    // SAFETY: IsWindow accepts any value.
    unsafe { IsWindow(hwnd).as_bool() }
}

/// Bring the given window to the foreground, restoring it first if it was
/// minimized.
///
/// Windows only lets a process take the foreground in certain cases;
/// one is that it received the last input event. The pick overlay never
/// takes focus, but jumpkey received the pick's hotkey (`WM_HOTKEY`),
/// and the label keys since then were swallowed by its keyboard hook, so
/// the call is allowed. The `spike/foreground` branch measured this:
/// plain `SetForegroundWindow` 100/100 across Win32, Explorer, browser,
/// UWP and minimized targets at 0, 5 and 30 s after the hotkey, with
/// the foreground lock on; without the hotkey it failed on Explorer and
/// Calculator.
pub fn focus(hwnd: HWND) -> Result<()> {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            tracing::debug!(?hwnd, "restoring minimized window");
            // ShowWindow returns BOOL = previous-visible state, not an
            // error code; we don't care about the value.
            let _ = ShowWindow(hwnd, SW_RESTORE);
            // Give the window a moment to restore before trying to focus
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if !SetForegroundWindow(hwnd).as_bool() {
            tracing::warn!(?hwnd, "SetForegroundWindow returned false");
        } else {
            tracing::debug!(?hwnd, "window focused successfully");
        }
    }
    Ok(())
}
