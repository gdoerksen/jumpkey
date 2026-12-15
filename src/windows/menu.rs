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
//!   Asking for the focus takes UI Automation a few milliseconds, so
//!   [`FocusWatcher`] keeps track of it in the background, and a pick
//!   only asks right after the focus has changed.
//!
//! Every menu window seen is a popup (`WS_POPUP`) that doesn't take
//! focus or is always on top (Chromium: no-activate and topmost; XAML and
//! WinUI: no-activate; `#32768`: topmost). Browsers keep other windows
//! above their main one (Vivaldi's small non-popup windows, a fresh Edge
//! profile's bubble), and searching one for menu items cost about 9 ms a
//! pick, so only windows that look like menus are searched.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use uiautomation::core::{UICacheRequest, UICondition};
use uiautomation::types::{ControlType, Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetClassNameW, GetGUIThreadInfo, GetMessageW, GetWindow,
    GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, KillTimer, SetTimer,
    EVENT_OBJECT_FOCUS, GA_ROOT, GUITHREADINFO, GUI_INMENUMODE, GUI_POPUPMENUMODE, GWL_EXSTYLE,
    GWL_STYLE, GW_HWNDPREV, MSG, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER,
    WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_POPUP,
};

use crate::app::menu::{menu_candidates, FocusRecord, TopWindow};
use crate::app::{MenuKind, MenuProbe, PickContext, Snapshot, WindowRef};
use crate::model::{Bounds, Element, ElementId, Role};

use super::{cached_bool, hwnd_of, hwnd_to_key, merged_snapshot, UiaHandle};

/// At most this many items from one menu.
const MAX_MENU_ITEMS: usize = 200;
/// How far up from the focused element a menu may be.
const MAX_FOCUS_DEPTH: usize = 12;
/// How far up from the menu the window that holds it may be.
const MAX_WINDOW_DEPTH: usize = 40;

/// Look for a menu open in the app of `ctx.target` in its own popup
/// window (see the module docs).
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
    let span = crate::tel_span!("menu_windows", candidates = 0u64).entered();
    let windows = windows_down_to(hwnd, process);
    let candidates = menu_candidates(&windows, target);
    crate::tel_record!(span, "candidates", candidates.len() as u64);
    // Built only when there is a window to search (most picks have none).
    let (request, item) = if candidates.is_empty() {
        (None, None)
    } else {
        (
            Some(cache_request(automation)?),
            Some(menu_item_condition(automation)?),
        )
    };
    for w in candidates {
        let (Some(request), Some(item)) = (&request, &item) else {
            break;
        };
        let items = match popup_items(automation, hwnd_of(w), item, request) {
            Ok(items) => items,
            Err(e) => {
                tracing::debug!(error = %e, "reading a window above the target failed");
                continue;
            }
        };
        tracing::debug!(
            window = w.0,
            class = %class_name(hwnd_of(w)),
            items = items.len(),
            "menu candidate"
        );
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
    drop(span);

    Ok(if in_menu_mode(thread) {
        // A Win32 menu is open, but UI Automation has no items for it
        // (yet): the first menu an app opens can take a moment.
        MenuProbe::Empty
    } else {
        MenuProbe::None
    })
}

/// The items of the menu drawn inside `ctx.target`'s window that has
/// the keyboard focus, if any (see [`FocusWatcher`]).
///
/// Costs nothing when the watcher has checked the focus since it last
/// changed and it wasn't in a menu of the target, which is almost every
/// pick. Right after a focus change (or with no watcher) the focus is
/// checked here, which takes UI Automation a few milliseconds.
pub(super) fn find_in_window_menu(
    automation: &UIAutomation,
    ctx: &PickContext,
) -> anyhow::Result<Option<Snapshot<UiaHandle>>> {
    let Some(target) = ctx.target else {
        return Ok(None);
    };
    let span = crate::tel_span!("menu_focus", checked_now = false).entered();
    let seq = FOCUS_SEQ.load(Ordering::SeqCst);
    match focus_record().known(seq) {
        Some(None) => return Ok(None),
        Some(Some(root)) if root != target => return Ok(None),
        // In a menu of the target: find it.
        Some(Some(_)) => {}
        None => {
            crate::tel_record!(span, "checked_now", true);
        }
    }
    let focused = focused_menu(automation);
    // What this check saw also answers later picks, until the focus
    // changes (while the watcher runs; see `FocusRecord`).
    focus_record().record(seq, focused.as_ref().map(|(_, root)| window_ref(*root)));
    let Some((menu, root)) = focused else {
        return Ok(None);
    };
    if window_ref(root) != target {
        return Ok(None);
    }
    let menu = innermost_menu(automation, menu)?;
    let items = menu_items(
        &menu,
        &in_window_item_condition(automation)?,
        &cache_request(automation)?,
    )?;
    if items.is_empty() {
        return Ok(None);
    }
    tracing::debug!(items = items.len(), "labelling an open in-window menu");
    Ok(Some(merged_snapshot(items).in_menu(MenuKind::InWindow)))
}

/// Close the innermost menu open in `ctx.target`'s app: an Esc key
/// press, which every menu shape the spike saw takes as "close this
/// level" (Win32, Chromium, XAML, WinUI and VS Code). Tagged as
/// jumpkey's own input, so the pick's keyboard hook lets it through.
/// Only sent while the target is still the foreground window, so the
/// key can't reach another app.
pub(super) fn close_menu_level(ctx: &PickContext) -> anyhow::Result<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VK_ESCAPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let Some(target) = ctx.target else {
        anyhow::bail!("no target window");
    };
    // SAFETY: plain queries.
    let front = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    if window_ref(front) != target {
        anyhow::bail!("the target is no longer in front");
    }
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_ESCAPE,
                wScan: 0x01,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: super::JUMPKEY_INPUT_TAG,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    // SAFETY: `inputs` is a valid array of INPUT for the call.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        anyhow::bail!("SendInput sent {sent} of {} events", inputs.len());
    }
    Ok(())
}

/// Focus changes seen, bumped by the WinEvent hook.
static FOCUS_SEQ: AtomicU64 = AtomicU64::new(1);
/// The latest focus check and whether the watcher is running (see
/// [`FocusRecord`]). Written by the watcher and by picks.
static LAST_CHECK: Mutex<FocusRecord> = Mutex::new(FocusRecord::new());

fn focus_record() -> std::sync::MutexGuard<'static, FocusRecord> {
    LAST_CHECK.lock().unwrap_or_else(|e| e.into_inner())
}

fn window_ref(h: HWND) -> WindowRef {
    WindowRef(hwnd_to_key(h))
}
/// A check is scheduled on the watcher's thread.
static CHECK_PENDING: AtomicBool = AtomicBool::new(false);

/// How long after a focus change the watcher checks it, so a burst of
/// changes costs one check.
const SETTLE_MS: u32 = 30;

/// Keeps track, in the background, of whether the keyboard focus is in a
/// menu drawn inside a window (VS Code's), so a pick doesn't have to ask
/// the app (1.7–4 ms of UI Automation, whatever the app, measured; the
/// first ask from a new client took up to 1.2 s in the A/B run).
///
/// A thread with its own UI Automation client hooks focus changes
/// (`EVENT_OBJECT_FOCUS`, out of context, so the hook costs apps
/// nothing), checks the focus once at start, and again [`SETTLE_MS`]
/// after each change: one cached UI Automation call unless the focus is
/// on a menu item. Started with jumpkey ([`start_focus_watcher`]); lives
/// as long as it.
struct FocusWatcher;

/// Start the [`FocusWatcher`] thread, once per process.
pub(super) fn start_focus_watcher() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(FocusWatcher::start);
}

impl FocusWatcher {
    fn start() {
        let spawned = std::thread::Builder::new()
            .name("jumpkey-focus-watch".into())
            .spawn(|| {
                let automation = match super::new_automation() {
                    Ok(a) => a,
                    Err(e) => {
                        tracing::warn!(error = %format!("{e:#}"), "focus watcher: no UI Automation client");
                        return;
                    }
                };
                // SAFETY: the hook is out of context, so its callback runs
                // on this thread, inside the message loop below.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_OBJECT_FOCUS,
                        EVENT_OBJECT_FOCUS,
                        None,
                        Some(on_focus),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if hook.is_invalid() {
                    tracing::warn!("focus watcher: SetWinEventHook failed; menus are checked at each pick");
                    return;
                }
                // Focus changes are counted from here on. Anything a pick
                // recorded before couldn't see changes, so make it out of
                // date, check (which also warms this client up), and only
                // then trust recorded checks.
                FOCUS_SEQ.fetch_add(1, Ordering::SeqCst);
                check_focus(&automation);
                focus_record().set_watching(true);
                let mut msg = MSG::default();
                // SAFETY: a plain message loop on this thread.
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        if msg.message == WM_TIMER {
                            let _ = KillTimer(None, msg.wParam.0);
                            CHECK_PENDING.store(false, Ordering::SeqCst);
                            check_focus(&automation);
                        }
                        DispatchMessageW(&msg);
                    }
                }
                // Not reached (nothing posts WM_QUIT here), but if the
                // loop ever ends, stop trusting recorded checks.
                focus_record().set_watching(false);
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "couldn't start the focus watcher; menus are checked at each pick");
        }
    }
}

unsafe extern "system" fn on_focus(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    FOCUS_SEQ.fetch_add(1, Ordering::SeqCst);
    if !CHECK_PENDING.swap(true, Ordering::SeqCst) {
        // SAFETY: a thread timer (no window): WM_TIMER comes to this
        // thread's message loop.
        let id = SetTimer(None, 0, SETTLE_MS, None);
        if id == 0 {
            CHECK_PENDING.store(false, Ordering::SeqCst);
        }
    }
}

/// Check the focus and record the result for [`FocusRecord::known`].
fn check_focus(automation: &UIAutomation) {
    let seq = FOCUS_SEQ.load(Ordering::SeqCst);
    let root = focused_menu(automation).map(|(_, root)| window_ref(root));
    focus_record().record(seq, root);
}

fn menu_item_condition(automation: &UIAutomation) -> uiautomation::Result<UICondition> {
    automation.create_property_condition(
        UIProperty::ControlType,
        Variant::from(ControlType::MenuItem as i32),
        None,
    )
}

/// A menu item in a menu drawn inside a window: VS Code shows the items
/// that toggle (View > Appearance > Full Screen) as check boxes inside
/// the `Menu`, and could show radio buttons the same way. Only used
/// under a `Menu`; popup windows keep [`menu_item_condition`], so a
/// check box in some other floating window isn't taken for a menu.
fn in_window_item_condition(automation: &UIAutomation) -> uiautomation::Result<UICondition> {
    let of_type = |t: ControlType| {
        automation.create_property_condition(UIProperty::ControlType, Variant::from(t as i32), None)
    };
    let toggles = automation.create_or_condition(
        of_type(ControlType::CheckBox)?,
        of_type(ControlType::RadioButton)?,
    )?;
    automation.create_or_condition(of_type(ControlType::MenuItem)?, toggles)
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
    // Walk up from the target rather than `EnumWindows` down to it:
    // EnumWindows first copies the whole desktop's window list (most of
    // the ~0.7 ms this took), while few windows are above the target.
    let mut out = vec![top_window(target, process)];
    let mut h = target;
    for _ in 0..MAX_WINDOWS_ABOVE {
        // SAFETY: a plain query; a stale handle yields an error.
        match unsafe { GetWindow(h, GW_HWNDPREV) } {
            Ok(prev) if !prev.is_invalid() => {
                out.push(top_window(prev, process));
                h = prev;
            }
            _ => break,
        }
    }
    out.reverse();
    out
}

/// How many windows above the target are looked at (z-order can change
/// during the walk; this bounds it).
const MAX_WINDOWS_ABOVE: usize = 512;

fn top_window(h: HWND, process: u32) -> TopWindow {
    let mut pid = 0u32;
    // SAFETY: plain queries on a window handle; a stale one yields 0s.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        let ours = pid == process;
        TopWindow {
            window: WindowRef(hwnd_to_key(h)),
            process: pid,
            shown: ours && IsWindowVisible(h).as_bool() && has_area(h),
            popup: ours && GetWindowLongW(h, GWL_STYLE) as u32 & WS_POPUP.0 != 0,
            floating: ours
                && GetWindowLongW(h, GWL_EXSTYLE) as u32 & (WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0)
                    != 0,
            shadow: ours && class_name(h) == "SysShadow",
        }
    }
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
    item: &UICondition,
    request: &UICacheRequest,
) -> anyhow::Result<Vec<(Element, UIElement)>> {
    let root = automation.element_from_handle(Handle::from(hwnd.0 as isize))?;
    menu_items(&root, item, request)
}

/// The enabled menu items with a size under `root`.
fn menu_items(
    root: &UIElement,
    item: &UICondition,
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

/// The menu the keyboard focus is in, and the top-level window holding
/// it: the nearest `Menu` at or above the focused element, below the
/// first native window on the way up. A focused menu-bar item with no
/// menu open has none.
///
/// A focused check box or radio button counts only when its parent is a
/// `Menu` (VS Code's toggling menu items, see
/// [`in_window_item_condition`]).
///
/// With the focus on anything but a menu or a menu item, which is the
/// usual case, this costs one cross-process call (two for a check box
/// or radio button).
fn focused_menu(automation: &UIAutomation) -> Option<(UIElement, HWND)> {
    let req = automation.create_cache_request().ok()?;
    req.add_property(UIProperty::ControlType).ok()?;
    req.add_property(UIProperty::NativeWindowHandle).ok()?;
    let mut el = automation.get_focused_element_build_cache(&req).ok()?;
    let walker = automation.get_control_view_walker().ok()?;
    match el.get_cached_control_type() {
        Ok(ControlType::MenuItem | ControlType::Menu) => {}
        Ok(ControlType::CheckBox | ControlType::RadioButton) => {
            let parent = walker.get_parent_build_cache(&el, &req).ok()?;
            if parent.get_cached_control_type().ok() != Some(ControlType::Menu) {
                return None;
            }
            el = parent;
        }
        _ => return None,
    }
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
            // an in-window menu is below it.
            return menu.map(|m| (m, root_of(h)));
        }
        el = walker.get_parent_build_cache(&el, &req).ok()?;
    }
    None
}

/// The innermost menu open inside `menu`: VS Code draws a submenu
/// inside the menu it came from, and the focus can stay on the item
/// that opened it, so the menu found from the focus can hold an open
/// submenu, whose items are the ones to label. The last shown `Menu` in
/// tree order is the innermost; `menu` itself when none is open.
fn innermost_menu(automation: &UIAutomation, menu: UIElement) -> anyhow::Result<UIElement> {
    let request = automation.create_cache_request()?;
    request.add_property(UIProperty::BoundingRectangle)?;
    let condition = automation.create_property_condition(
        UIProperty::ControlType,
        Variant::from(ControlType::Menu as i32),
        None,
    )?;
    let nested = menu.find_all_build_cache(TreeScope::Descendants, &condition, &request)?;
    Ok(nested
        .into_iter()
        .rev()
        .find(|m| {
            m.get_cached_bounding_rectangle()
                .is_ok_and(|r| r.get_width() > 0 && r.get_height() > 0)
        })
        .unwrap_or(menu))
}

fn root_of(h: isize) -> HWND {
    // SAFETY: a plain query; an invalid handle yields null.
    unsafe { GetAncestor(HWND(h as *mut std::ffi::c_void), GA_ROOT) }
}
