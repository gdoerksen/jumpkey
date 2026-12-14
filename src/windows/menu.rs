//! Finding a menu open in the target's app (roadmap step 7b): the
//! Windows half of [`crate::app::menu`], which decides what to do with
//! it.
//!
//! Two shapes, from the menu spike (branch `spike/menus`):
//!
//! - **Popup menus** are top-level windows of the app's process, above
//!   its window: `#32768` (Win32), `Chrome_WidgetWin_*` (Chromium,
//!   Vivaldi), `Xaml_WindowedPopupClass` (Windows Terminal) and
//!   `Microsoft.UI.Content.PopupWindowSiteBridge` (Explorer's Windows 11
//!   menu). The first candidate window with menu items is the menu
//!   (the topmost one when a submenu is open). Only `#32768` menus also
//!   set the thread's menu-mode flags.
//! - **In-window menus** (VS Code) are drawn inside the app's window and
//!   send no menu events. While one is open the keyboard focus is on its
//!   `Menu` or one of its items, so the menu is found from the focus.
//!
//! Items are kept by their bounds, not `IsOffscreen`: VS Code's menu
//! items report `IsOffscreen` while they're drawn. Disabled items are
//! left out, as a pick on one would do nothing.

use uiautomation::core::UICacheRequest;
use uiautomation::types::{ControlType, Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetGUIThreadInfo, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, GA_ROOT, GUITHREADINFO, GUI_INMENUMODE,
    GUI_POPUPMENUMODE,
};

use crate::app::menu::{menu_candidates, TopWindow};
use crate::app::{MenuKind, MenuProbe, PickContext, WindowRef};
use crate::model::{Bounds, Element, ElementId, Role};

use super::{cached_bool, hwnd_of, hwnd_to_key, merged_snapshot, UiaHandle};

/// At most this many items from one menu.
const MAX_MENU_ITEMS: usize = 200;
/// How far up from the focused element a menu may be.
const MAX_FOCUS_DEPTH: usize = 12;
/// How far up from the menu the window that holds it may be.
const MAX_WINDOW_DEPTH: usize = 40;

/// Look for a menu open in the app of `ctx.target` (see the module docs).
pub(super) fn find_open_menu(
    automation: &UIAutomation,
    ctx: &PickContext,
) -> anyhow::Result<MenuProbe<UiaHandle>> {
    let Some(target) = ctx.target else {
        return Ok(MenuProbe::None);
    };
    let hwnd = hwnd_of(target);
    let mut process = 0u32;
    // SAFETY: a plain query; a stale handle yields 0.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
    if thread == 0 {
        return Ok(MenuProbe::None);
    }
    let request = cache_request(automation)?;
    let item = automation.create_property_condition(
        UIProperty::ControlType,
        Variant::from(ControlType::MenuItem as i32),
        None,
    )?;

    let windows = windows_down_to(hwnd, process);
    for w in menu_candidates(&windows, target) {
        let items = match popup_items(automation, hwnd_of(w), &item, &request) {
            Ok(items) => items,
            Err(e) => {
                tracing::debug!(error = %e, "reading a window above the target failed");
                continue;
            }
        };
        if !items.is_empty() {
            tracing::debug!(
                class = %class_name(hwnd_of(w)),
                items = items.len(),
                "labelling an open popup menu"
            );
            return Ok(MenuProbe::Found(
                merged_snapshot(items).in_menu(MenuKind::Popup),
            ));
        }
    }

    if let Some(menu) = focused_menu(automation, hwnd) {
        let items = menu_items(&menu, &item, &request)?;
        if !items.is_empty() {
            tracing::debug!(items = items.len(), "labelling an open in-window menu");
            return Ok(MenuProbe::Found(
                merged_snapshot(items).in_menu(MenuKind::InWindow),
            ));
        }
    }

    Ok(if in_menu_mode(thread) {
        // A Win32 menu is open, but UI Automation has no items for it
        // (yet): the first menu an app opens can take a moment.
        MenuProbe::Empty
    } else {
        MenuProbe::None
    })
}

/// The properties a menu item is read with, in one cross-process call.
fn cache_request(automation: &UIAutomation) -> uiautomation::Result<UICacheRequest> {
    let req = automation.create_cache_request()?;
    for p in [
        UIProperty::ControlType,
        UIProperty::BoundingRectangle,
        UIProperty::Name,
        UIProperty::IsEnabled,
    ] {
        req.add_property(p)?;
    }
    Ok(req)
}

/// Whether the target's UI thread is in a Win32 menu's modal loop.
fn in_menu_mode(thread: u32) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, sized out-parameter.
    let ok = unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok();
    ok && info.flags.0 & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0) != 0
}

/// The top-level windows from the top of the z-order down to `target`
/// (included), as [`menu_candidates`] needs them. Only windows of
/// `process` are looked at closely.
fn windows_down_to(target: HWND, process: u32) -> Vec<TopWindow> {
    struct Walk {
        target: HWND,
        process: u32,
        out: Vec<TopWindow>,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` is the `Walk` below, alive for the whole EnumWindows.
        let walk = &mut *(l.0 as *mut Walk);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let ours = pid == walk.process;
        walk.out.push(TopWindow {
            window: WindowRef(hwnd_to_key(h)),
            process: pid,
            shown: ours && IsWindowVisible(h).as_bool() && has_area(h),
            shadow: ours && class_name(h) == "SysShadow",
        });
        // Stop at the target: nothing below it can be its menu.
        BOOL::from(h != walk.target)
    }
    let mut walk = Walk {
        target,
        process,
        out: Vec::new(),
    };
    // SAFETY: the callback only uses `walk` through the LPARAM, during
    // the call. EnumWindows reports an error when the callback stops it
    // early, which is expected here.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut walk as *mut Walk as isize));
    }
    walk.out
}

fn has_area(h: HWND) -> bool {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid out-parameter.
    unsafe { GetWindowRect(h, &mut r) }.is_ok() && r.right > r.left && r.bottom > r.top
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: writes at most `buf.len()` code units.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The menu items in a popup window.
fn popup_items(
    automation: &UIAutomation,
    hwnd: HWND,
    item: &uiautomation::core::UICondition,
    request: &UICacheRequest,
) -> anyhow::Result<Vec<(Element, UIElement)>> {
    let root = automation.element_from_handle(Handle::from(hwnd.0 as isize))?;
    menu_items(&root, item, request)
}

/// The enabled menu items with a size under `root`.
fn menu_items(
    root: &UIElement,
    item: &uiautomation::core::UICondition,
    request: &UICacheRequest,
) -> anyhow::Result<Vec<(Element, UIElement)>> {
    let found = root.find_all_build_cache(TreeScope::Descendants, item, request)?;
    Ok(found
        .into_iter()
        .filter_map(|el| {
            let enabled = cached_bool(&el, UIProperty::IsEnabled).unwrap_or(true);
            let r = el.get_cached_bounding_rectangle().ok()?;
            let bounds = Bounds {
                x: r.get_left(),
                y: r.get_top(),
                width: r.get_width(),
                height: r.get_height(),
            };
            if !enabled || bounds.width <= 0 || bounds.height <= 0 {
                return None;
            }
            let name = el.get_cached_name().ok().filter(|s| !s.is_empty());
            Some((
                Element {
                    id: ElementId(0),
                    role: Role::MenuItem,
                    name,
                    bounds,
                },
                el,
            ))
        })
        .take(MAX_MENU_ITEMS)
        .collect())
}

/// The menu the keyboard focus is in, if it is inside `target`: the
/// nearest `Menu` at or above the focused element, below the first
/// native window on the way up (which must be the target's). A focused
/// menu-bar item with no menu open has none.
///
/// With the focus on anything but a menu or a menu item, which is the
/// usual case, this costs one cross-process call.
fn focused_menu(automation: &UIAutomation, target: HWND) -> Option<UIElement> {
    let req = automation.create_cache_request().ok()?;
    req.add_property(UIProperty::ControlType).ok()?;
    req.add_property(UIProperty::NativeWindowHandle).ok()?;
    let mut el = automation.get_focused_element_build_cache(&req).ok()?;
    if !matches!(
        el.get_cached_control_type(),
        Ok(ControlType::MenuItem | ControlType::Menu)
    ) {
        return None;
    }
    let walker = automation.get_control_view_walker().ok()?;
    let mut menu = None;
    for depth in 0..MAX_FOCUS_DEPTH + MAX_WINDOW_DEPTH {
        if menu.is_none() {
            if depth >= MAX_FOCUS_DEPTH {
                return None;
            }
            if el.get_cached_control_type().ok() == Some(ControlType::Menu) {
                menu = Some(el.clone());
            }
        }
        let h: isize = el
            .get_cached_native_window_handle()
            .map(Into::into)
            .unwrap_or(0);
        if h != 0 {
            // The first native window on the way up holds the element:
            // an in-window menu is below it, in the target.
            return menu.filter(|_| root_of(h) == target);
        }
        el = walker.get_parent_build_cache(&el, &req).ok()?;
    }
    None
}

fn root_of(h: isize) -> HWND {
    // SAFETY: a plain query; an invalid handle yields null.
    unsafe { GetAncestor(HWND(h as *mut std::ffi::c_void), GA_ROOT) }
}
