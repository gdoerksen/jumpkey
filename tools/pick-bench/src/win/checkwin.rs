//! A small Win32 window owned by the harness, for `check` cases that
//! need a classic Win32 target: a menu bar (lone-Alt check) and a popup
//! menu that must stay open while jumpkey's labels show (menu check),
//! and a popup with a submenu (going into submenus and back up).
//!
//! It runs on its own thread because `TrackPopupMenu` runs a modal loop
//! until the menu closes, and the harness's main thread must keep
//! pumping its WinEvent hook meanwhile.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateMenu, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EnumWindows, GetClassNameW, GetClientRect, GetGUIThreadInfo, GetMessageW,
    IsWindowVisible, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    ShowWindow, TrackPopupMenu, TranslateMessage, BS_PUSHBUTTON, GUITHREADINFO, GUI_INMENUMODE,
    HMENU, MF_POPUP, MF_STRING, MSG, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};

use super::window::{hwnd, raw, window_pid};

/// Posted to the window: open the popup menu (modal until it closes).
/// `wParam` 1: the popup with a submenu.
const WM_OPEN_POPUP: u32 = WM_APP + 1;

/// The last menu command chosen, or 0: 100 + item index for the popup,
/// 110 + item index for its submenu, 200 + 10 × menu + item for the
/// menu bar's menus.
static LAST_COMMAND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub struct CheckWindow {
    hwnd: isize,
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_OPEN_POPUP => {
            let popup = CreatePopupMenu().unwrap_or_default();
            if w.0 == 1 {
                let _ = AppendMenuW(popup, MF_STRING, 100, w!("Alpha"));
                let _ = AppendMenuW(popup, MF_STRING, 101, w!("Bravo"));
                let sub = CreatePopupMenu().unwrap_or_default();
                for (i, text) in [w!("Xray"), w!("Yankee"), w!("Zulu")]
                    .into_iter()
                    .enumerate()
                {
                    let _ = AppendMenuW(sub, MF_STRING, 110 + i, text);
                }
                let _ = AppendMenuW(popup, MF_POPUP, sub.0 as usize, w!("More"));
            } else {
                for (i, text) in [w!("Alpha"), w!("Bravo"), w!("Charlie"), w!("Delta")]
                    .into_iter()
                    .enumerate()
                {
                    let _ = AppendMenuW(popup, MF_STRING, 100 + i, text);
                }
            }
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let mut pt = windows::Win32::Foundation::POINT {
                x: r.right / 2,
                y: r.bottom / 2,
            };
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(h, &mut pt);
            // Required for the menu to close normally when it loses focus.
            let _ = SetForegroundWindow(h);
            let _ = TrackPopupMenu(
                popup,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                h,
                None,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyMenu(popup);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_COMMAND => {
            let id = w.0 & 0xFFFF;
            if (100..300).contains(&id) {
                LAST_COMMAND.store(id, std::sync::atomic::Ordering::SeqCst);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

unsafe fn menu_bar() -> HMENU {
    let bar = CreateMenu().unwrap_or_default();
    for (j, (title, items)) in [
        (w!("File"), [w!("Open"), w!("Save")]),
        (w!("Edit"), [w!("Copy"), w!("Paste")]),
    ]
    .into_iter()
    .enumerate()
    {
        let sub = CreatePopupMenu().unwrap_or_default();
        for (i, text) in items.into_iter().enumerate() {
            let _ = AppendMenuW(sub, MF_STRING, 200 + 10 * j + i, text);
        }
        let _ = AppendMenuW(bar, MF_POPUP, sub.0 as usize, title);
    }
    bar
}

impl CheckWindow {
    pub fn create(rect: [i32; 4]) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Result<(isize, u32)>>();
        let join = std::thread::Builder::new()
            .name("pick-bench-checkwin".into())
            .spawn(move || {
                // SAFETY: standard window creation and message loop on this thread.
                unsafe {
                    let made = (|| -> Result<isize> {
                        let class = w!("pick-bench-check");
                        let hinstance = GetModuleHandleW(PCWSTR::null())?;
                        let wc = WNDCLASSW {
                            lpfnWndProc: Some(proc),
                            hInstance: hinstance.into(),
                            lpszClassName: class,
                            ..Default::default()
                        };
                        RegisterClassW(&wc);
                        let h = CreateWindowExW(
                            Default::default(),
                            class,
                            w!("pick-bench check window"),
                            WS_OVERLAPPEDWINDOW,
                            rect[0],
                            rect[1],
                            rect[2],
                            rect[3],
                            None,
                            menu_bar(),
                            hinstance,
                            None,
                        )
                        .context("creating the check window")?;
                        for (i, text) in [w!("One"), w!("Two"), w!("Three"), w!("Four")]
                            .into_iter()
                            .enumerate()
                        {
                            let _ = CreateWindowExW(
                                Default::default(),
                                w!("BUTTON"),
                                text,
                                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                                20 + 130 * i as i32,
                                20,
                                110,
                                36,
                                h,
                                HMENU((300 + i) as *mut core::ffi::c_void),
                                hinstance,
                                None,
                            );
                        }
                        let _ = ShowWindow(h, SW_SHOWNORMAL);
                        Ok(raw(h))
                    })();
                    let ok = made.is_ok();
                    let _ = tx.send(made.map(|h| (h, GetCurrentThreadId())));
                    if !ok {
                        return;
                    }
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })?;
        let (hwnd, thread_id) = rx
            .recv_timeout(Duration::from_secs(5))
            .context("check window thread didn't start")??;
        Ok(Self {
            hwnd,
            thread_id,
            join: Some(join),
        })
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// Open the popup menu (asynchronously; it stays open until closed).
    pub fn open_popup(&self) {
        unsafe {
            let _ = PostMessageW(hwnd(self.hwnd), WM_OPEN_POPUP, WPARAM(0), LPARAM(0));
        }
    }

    /// Open the popup menu whose third item, More, has a submenu.
    pub fn open_nested_popup(&self) {
        unsafe {
            let _ = PostMessageW(hwnd(self.hwnd), WM_OPEN_POPUP, WPARAM(1), LPARAM(0));
        }
    }

    /// The popup-menu item chosen since the last [`Self::reset_command`]
    /// (0-based), if any.
    pub fn last_command(&self) -> Option<usize> {
        self.last_id().map(|id| id - 100)
    }

    /// The command id chosen since the last [`Self::reset_command`] (see
    /// `LAST_COMMAND`), if any.
    pub fn last_id(&self) -> Option<usize> {
        match LAST_COMMAND.load(std::sync::atomic::Ordering::SeqCst) {
            0 => None,
            id => Some(id),
        }
    }

    /// Where the menu bar's item `i` is (`[x, y, w, h]`).
    pub fn menu_bar_item_rect(&self, i: u32) -> Option<[i32; 4]> {
        use windows::Win32::UI::WindowsAndMessaging::{GetMenu, GetMenuItemRect};
        let mut r = RECT::default();
        // SAFETY: plain queries on this window's menu bar.
        unsafe {
            let bar = GetMenu(hwnd(self.hwnd));
            GetMenuItemRect(hwnd(self.hwnd), bar, i, &mut r).ok()?;
        }
        Some([r.left, r.top, r.right - r.left, r.bottom - r.top])
    }

    /// The open popup menus' rectangles, topmost (the innermost submenu)
    /// first.
    pub fn popup_rects(&self) -> Vec<[i32; 4]> {
        self.popup_windows()
            .into_iter()
            .filter_map(super::window::rect)
            .collect()
    }

    pub fn reset_command(&self) {
        LAST_COMMAND.store(0, std::sync::atomic::Ordering::SeqCst);
    }

    /// Where the open popup menu is (`[x, y, w, h]`), if one is.
    pub fn popup_rect(&self) -> Option<[i32; 4]> {
        self.popup_window().and_then(super::window::rect)
    }

    /// Whether a popup menu (`#32768`) of this process is visible.
    pub fn popup_open(&self) -> bool {
        self.popup_window().is_some()
    }

    fn popup_window(&self) -> Option<isize> {
        self.popup_windows().into_iter().next()
    }

    /// This process's visible popup menus (`#32768`), in z-order.
    fn popup_windows(&self) -> Vec<isize> {
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
            let found = &mut *(lp.0 as *mut Vec<isize>);
            if IsWindowVisible(h).as_bool() && window_pid(h) == std::process::id() {
                let mut buf = [0u16; 16];
                let n = GetClassNameW(h, &mut buf) as usize;
                if String::from_utf16_lossy(&buf[..n]) == "#32768" {
                    found.push(super::window::raw(h));
                }
            }
            BOOL(1)
        }
        let mut found: Vec<isize> = Vec::new();
        // SAFETY: the callback only runs during this call.
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
        }
        found
    }

    /// Whether the window's thread is in a menu loop (menu bar activated
    /// by Alt, or a popup menu open).
    pub fn in_menu_mode(&self) -> bool {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetGUIThreadInfo(self.thread_id, &mut info).is_ok()
                && (info.flags.0 & GUI_INMENUMODE.0) != 0
        }
    }
}

impl Drop for CheckWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(hwnd(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}
