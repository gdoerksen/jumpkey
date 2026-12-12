//! Spike (roadmap step 6, before PR 4; branch `spike/foreground`, never
//! merged): once the pick overlay no longer takes focus, can jumpkey
//! still bring the window the user picked to the front?
//!
//! Today the overlay is jumpkey's foreground window when the window
//! picker calls `SetForegroundWindow`, which is why it's allowed. With a
//! no-activate overlay, the foreground stays with the user's app while
//! the label keys are typed (and swallowed by the low-level hook), so
//! Windows may refuse.
//!
//! Two processes, so the harness's own input and focus calls can't give
//! the process under test any rights:
//! - **agent** (acts like jumpkey): a `RegisterHotKey` hotkey
//!   (Ctrl+Shift+F8), a `WH_KEYBOARD_LL` hook on its own thread that
//!   swallows the label keys, and a no-activate topmost overlay. When the
//!   second label key goes down it brings the target to the front with
//!   one technique.
//! - **driver** (this process): opens the target windows, puts another
//!   window in front, presses the hotkey, waits, types two label keys,
//!   then checks which window is in front, whether a modifier is stuck
//!   and whether a menu bar is active.
//!
//! Techniques:
//! - `plain`: `SetForegroundWindow` on the main thread.
//! - `in-hook`: `SetForegroundWindow` inside the hook callback, while
//!   the completing key is being processed.
//! - `mask-key`: a tagged unassigned key (0xE8) down + up through
//!   `SendInput`, then `SetForegroundWindow`.
//! - `attach`: `AttachThreadInput` to the foreground thread, then
//!   `SetForegroundWindow` + `BringWindowToTop`, then detach.
//! - `switch`: `SwitchToThisWindow`.
//!
//! A minimized target is restored first (as the window picker does).
//! Pass bar: ≥ 99 % in front, no stuck modifier, no menu bar active.
//! A technique with two failures can't reach it and is dropped from the
//! later (slower) delays.
//!
//! Control (`-- control 10 0 0`): `plain` only, and the pick starts
//! without the hotkey. It should fail, showing the trials can fail and
//! that the hotkey is what grants the right.
//!
//! Run (hands off the keyboard and mouse; Vivaldi and Calculator are
//! opened and closed):
//! `cargo run --release --example fg_spike [-- <trials at 0 s> <at 5 s> <at 30 s>]`
//! (default 66 24 10 per technique). Only window kinds are recorded,
//! never titles.

#[cfg(windows)]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("agent") {
        agent::main();
    } else {
        driver::main();
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("fg_spike tests Windows foreground rules; run it on Windows.");
}

#[cfg(windows)]
const TECHNIQUES: [&str; 5] = ["plain", "in-hook", "mask-key", "attach", "switch"];

/// `dwExtraInfo` on the agent's own injected keys (its hook skips them).
#[cfg(windows)]
const AGENT_TAG: usize = 0x6667_5350;
/// `dwExtraInfo` on the driver's keys (only so they're recognisable).
#[cfg(windows)]
const DRIVER_TAG: usize = 0x6667_4452;

#[cfg(windows)]
mod agent {
    use std::io::{BufRead, Write};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};

    use windows::core::w;
    use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VIRTUAL_KEY, VK_F8,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
        GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, IsIconic, PeekMessageW,
        PostThreadMessageW, RegisterClassExW, SetForegroundWindow, SetLayeredWindowAttributes,
        SetWindowPos, SetWindowsHookExW, ShowWindow, ShowWindowAsync, SwitchToThisWindow,
        HC_ACTION, HHOOK, HWND_TOPMOST, KBDLLHOOKSTRUCT, LLKHF_UP, LWA_ALPHA, MSG, PM_NOREMOVE,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE,
        WH_KEYBOARD_LL, WINDOW_EX_STYLE, WM_APP, WM_HOTKEY, WNDCLASSEXW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    use super::{AGENT_TAG, TECHNIQUES};

    const WM_ARM: u32 = WM_APP + 1;
    const WM_COMPLETE: u32 = WM_APP + 2;
    const WM_PICK: u32 = WM_APP + 3;

    static MAIN_TID: AtomicU32 = AtomicU32::new(0);
    static ARMED: AtomicBool = AtomicBool::new(false);
    static PICKING: AtomicBool = AtomicBool::new(false);
    static KEYS: AtomicUsize = AtomicUsize::new(0);
    static TECH: AtomicUsize = AtomicUsize::new(0);
    static TARGET: AtomicIsize = AtomicIsize::new(0);
    /// Result of the in-hook call (1 = true, 0 = false).
    static HOOK_RESULT: AtomicIsize = AtomicIsize::new(-1);
    /// Virtual keys swallowed on the way down, whose releases are
    /// swallowed too (bit per vk).
    static SWALLOWED: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

    fn say(s: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{s}");
        let _ = out.flush();
    }

    fn mark(vk: u32, on: bool) -> bool {
        let (i, bit) = ((vk as usize / 32) % 8, 1u32 << (vk % 32));
        if on {
            SWALLOWED[i].fetch_or(bit, Ordering::Relaxed);
            true
        } else {
            SWALLOWED[i].fetch_and(!bit, Ordering::Relaxed) & bit != 0
        }
    }

    fn target() -> HWND {
        HWND(TARGET.load(Ordering::Relaxed) as *mut core::ffi::c_void)
    }

    fn is_modifier(vk: u32) -> bool {
        matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
    }

    unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let info = &*(l.0 as *const KBDLLHOOKSTRUCT);
            let up = info.flags.0 & LLKHF_UP.0 != 0;
            if info.dwExtraInfo != AGENT_TAG && !is_modifier(info.vkCode) {
                if up {
                    if mark(info.vkCode, false) {
                        return LRESULT(1);
                    }
                } else if PICKING.load(Ordering::Acquire) {
                    mark(info.vkCode, true);
                    if KEYS.fetch_add(1, Ordering::AcqRel) + 1 == 2 {
                        PICKING.store(false, Ordering::Release);
                        if TECHNIQUES[TECH.load(Ordering::Relaxed)] == "in-hook" {
                            let t = target();
                            if IsIconic(t).as_bool() {
                                let _ = ShowWindowAsync(t, SW_RESTORE);
                            }
                            let ok = SetForegroundWindow(t).as_bool();
                            HOOK_RESULT.store(ok as isize, Ordering::Relaxed);
                        }
                        let _ = PostThreadMessageW(
                            MAIN_TID.load(Ordering::Relaxed),
                            WM_COMPLETE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(HHOOK::default(), code, w, l)
    }

    fn hook_thread() {
        // SAFETY: a hook and a message loop on this thread.
        unsafe {
            let _h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0).expect("keyboard hook");
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn overlay_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    unsafe fn overlay() -> HWND {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("fg-spike-overlay");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_proc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex: WINDOW_EX_STYLE =
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT;
        let h = CreateWindowExW(
            ex, class, None, WS_POPUP, 200, 200, 300, 120, None, None, hinst, None,
        )
        .unwrap();
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 90, LWA_ALPHA);
        h
    }

    fn tagged(vk: u16, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: AGENT_TAG,
                },
            },
        }
    }

    /// Run the armed technique on the main thread. Returns what its
    /// focus call returned.
    unsafe fn act(tech: &str, t: HWND) -> bool {
        if tech == "in-hook" {
            return HOOK_RESULT.load(Ordering::Relaxed) == 1;
        }
        if IsIconic(t).as_bool() {
            let _ = ShowWindow(t, SW_RESTORE);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        match tech {
            "plain" => SetForegroundWindow(t).as_bool(),
            "mask-key" => {
                let inputs = [tagged(0xE8, false), tagged(0xE8, true)];
                SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                SetForegroundWindow(t).as_bool()
            }
            "attach" => {
                let me = GetCurrentThreadId();
                let fg = GetWindowThreadProcessId(GetForegroundWindow(), None);
                let attached = fg != 0 && fg != me && AttachThreadInput(me, fg, BOOL(1)).as_bool();
                let ok = SetForegroundWindow(t).as_bool();
                let _ = BringWindowToTop(t);
                if attached {
                    let _ = AttachThreadInput(me, fg, BOOL(0));
                }
                ok
            }
            "switch" => {
                SwitchToThisWindow(t, BOOL(1));
                true
            }
            other => panic!("unknown technique {other}"),
        }
    }

    pub fn main() {
        // SAFETY: Win32 calls on this process's own threads and windows.
        unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let tid = GetCurrentThreadId();
            MAIN_TID.store(tid, Ordering::Relaxed);
            if let Err(e) = RegisterHotKey(
                HWND::default(),
                1,
                MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                VK_F8.0 as u32,
            ) {
                say(&format!("error hotkey {e}"));
                return;
            }
            std::thread::spawn(hook_thread);
            let ov = overlay();
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    match parts.as_slice() {
                        ["arm", tech, hwnd] => {
                            let i = TECHNIQUES.iter().position(|t| t == tech).unwrap();
                            TECH.store(i, Ordering::Relaxed);
                            TARGET.store(hwnd.parse().unwrap(), Ordering::Relaxed);
                            HOOK_RESULT.store(-1, Ordering::Relaxed);
                            let _ = PostThreadMessageW(tid, WM_ARM, WPARAM(0), LPARAM(0));
                        }
                        ["pick", tech, hwnd] => {
                            // Control: the pick starts without the hotkey.
                            let i = TECHNIQUES.iter().position(|t| t == tech).unwrap();
                            TECH.store(i, Ordering::Relaxed);
                            TARGET.store(hwnd.parse().unwrap(), Ordering::Relaxed);
                            HOOK_RESULT.store(-1, Ordering::Relaxed);
                            let _ = PostThreadMessageW(tid, WM_PICK, WPARAM(0), LPARAM(0));
                        }
                        _ => break,
                    }
                }
                std::process::exit(0);
            });
            // Give the hook thread a moment to install.
            std::thread::sleep(std::time::Duration::from_millis(200));
            say("ready");
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                match msg.message {
                    WM_ARM => {
                        ARMED.store(true, Ordering::Relaxed);
                        say("armed");
                    }
                    m if m == WM_PICK
                        || (m == WM_HOTKEY && ARMED.swap(false, Ordering::Relaxed)) =>
                    {
                        KEYS.store(0, Ordering::Relaxed);
                        PICKING.store(true, Ordering::Release);
                        let _ = ShowWindow(ov, SW_SHOWNOACTIVATE);
                        let _ = SetWindowPos(
                            ov,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                        );
                        say("shown");
                    }
                    WM_COMPLETE => {
                        let _ = ShowWindow(ov, SW_HIDE);
                        let tech = TECHNIQUES[TECH.load(Ordering::Relaxed)];
                        let ok = act(tech, target());
                        say(&format!("done {}", ok as u8));
                    }
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
mod driver {
    use std::collections::{BTreeMap, HashSet};
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use windows::core::w;
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
        KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
        VK_CONTROL, VK_F8, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows,
        GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW,
        GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PeekMessageW,
        PostMessageW, RegisterClassExW, SetForegroundWindow, ShowWindow, TranslateMessage, GA_ROOT,
        GUITHREADINFO, GUI_INMENUMODE, GWL_STYLE, MSG, PM_REMOVE, SW_MINIMIZE, SW_RESTORE,
        SW_SHOWNORMAL, WINDOW_EX_STYLE, WM_CLOSE, WNDCLASSEXW, WS_CAPTION, WS_OVERLAPPEDWINDOW,
        WS_VISIBLE,
    };

    use super::{DRIVER_TAG, TECHNIQUES};

    struct Target {
        kind: &'static str,
        hwnd: isize,
        /// Minimize before each trial.
        minimize: bool,
        /// Opened by the driver in another app: close at the end.
        close: bool,
    }

    fn hwnd(h: isize) -> HWND {
        HWND(h as *mut core::ffi::c_void)
    }

    fn pump_for(d: Duration) {
        pump_until(d, || false);
    }

    fn pump_until(d: Duration, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + d;
        loop {
            // SAFETY: draining this thread's own queue.
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if done() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn foreground_root() -> isize {
        // SAFETY: read-only window queries.
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return 0;
            }
            let root = GetAncestor(fg, GA_ROOT);
            if root.0.is_null() {
                fg.0 as isize
            } else {
                root.0 as isize
            }
        }
    }

    fn key(vk: u16, up: bool) -> INPUT {
        // SAFETY: pure lookup.
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let mut flags = if up {
            KEYEVENTF_KEYUP
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        if vk == VK_F8.0 {
            flags |= KEYBD_EVENT_FLAGS(0);
        }
        if matches!(vk, 0x5B | 0x5C) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: DRIVER_TAG,
                },
            },
        }
    }

    fn send(inputs: &[INPUT]) {
        // SAFETY: plain SendInput with a valid slice.
        unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    }

    fn send_hotkey() {
        let (c, s, f) = (VK_CONTROL.0, VK_SHIFT.0, VK_F8.0);
        send(&[key(c, false), key(s, false), key(f, false)]);
        pump_for(Duration::from_millis(30));
        send(&[key(f, true), key(s, true), key(c, true)]);
    }

    fn tap(vk: u16) {
        send(&[key(vk, false)]);
        pump_for(Duration::from_millis(30));
        send(&[key(vk, true)]);
    }

    /// Put `h` in front (the driver may use any trick: it isn't what's
    /// being tested).
    fn focus(h: isize) -> bool {
        for attempt in 0..6 {
            if foreground_root() == h {
                return true;
            }
            // SAFETY: focus calls on a live window.
            unsafe {
                if attempt > 0 {
                    send(&[key(0xE8, false), key(0xE8, true)]);
                }
                let t = hwnd(h);
                if IsIconic(t).as_bool() {
                    let _ = ShowWindow(t, SW_RESTORE);
                }
                let me = GetCurrentThreadId();
                let fg = GetWindowThreadProcessId(GetForegroundWindow(), None);
                let attached = fg != 0 && fg != me && AttachThreadInput(me, fg, BOOL(1)).as_bool();
                let _ = BringWindowToTop(t);
                let _ = SetForegroundWindow(t);
                if attached {
                    let _ = AttachThreadInput(me, fg, BOOL(0));
                }
            }
            if pump_until(Duration::from_millis(300), || foreground_root() == h) {
                return true;
            }
        }
        false
    }

    fn stuck_modifiers() -> Vec<&'static str> {
        let mut v = Vec::new();
        for (vk, name) in [
            (VK_CONTROL, "ctrl"),
            (VK_SHIFT, "shift"),
            (VK_MENU, "alt"),
            (VK_LWIN, "lwin"),
            (VK_RWIN, "rwin"),
        ] {
            // SAFETY: plain key state read.
            if unsafe { GetAsyncKeyState(vk.0 as i32) } < 0 {
                v.push(name);
            }
        }
        v
    }

    fn in_menu_mode(h: isize) -> bool {
        // SAFETY: read-only thread query.
        unsafe {
            let tid = GetWindowThreadProcessId(hwnd(h), None);
            if tid == 0 {
                return false;
            }
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(tid, &mut info).is_ok() && info.flags.0 & GUI_INMENUMODE.0 != 0
        }
    }

    unsafe extern "system" fn target_proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    fn own_window(rect: RECT) -> isize {
        // SAFETY: creating a plain window on this thread.
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let class = w!("fg-spike-target");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(target_proc),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("fg-spike target"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                hinst,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNORMAL);
            h.0 as isize
        }
    }

    fn monitors() -> Vec<(RECT, bool)> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
            let v = &mut *(data.0 as *mut Vec<(RECT, bool)>);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(m, &mut info).as_bool() {
                v.push((
                    info.rcWork,
                    info.dwFlags & 1 != 0, /* MONITORINFOF_PRIMARY */
                ));
            }
            BOOL(1)
        }
        let mut v: Vec<(RECT, bool)> = Vec::new();
        // SAFETY: the callback only touches `v` during the call.
        unsafe {
            let _ = EnumDisplayMonitors(
                HDC::default(),
                None,
                Some(each),
                LPARAM(&mut v as *mut _ as isize),
            );
        }
        v
    }

    fn class_of(h: HWND) -> String {
        let mut buf = [0u16; 128];
        // SAFETY: buffer sized as passed.
        let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..n])
    }

    /// Visible, uncloaked top-level windows with a caption, of `class`.
    fn windows_of(class: &str) -> HashSet<isize> {
        unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
            let (class, out) = &mut *(data.0 as *mut (String, HashSet<isize>));
            if IsWindowVisible(h).as_bool() && class_of(h) == *class {
                let style = GetWindowLongW(h, GWL_STYLE) as u32;
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(
                    h,
                    DWMWA_CLOAKED,
                    &mut cloaked as *mut u32 as *mut core::ffi::c_void,
                    4,
                );
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                if style & WS_CAPTION.0 == WS_CAPTION.0
                    && cloaked == 0
                    && r.right - r.left > 300
                    && r.bottom - r.top > 200
                {
                    out.insert(h.0 as isize);
                }
            }
            BOOL(1)
        }
        let mut data = (class.to_string(), HashSet::new());
        // SAFETY: the callback only touches `data` during the call.
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut data as *mut _ as isize));
        }
        data.1
    }

    /// Launch `cmd` and wait for a new window of `class`.
    fn launch(kind: &'static str, cmd: &mut Command, class: &str) -> Option<Target> {
        let before = windows_of(class);
        if let Err(e) = cmd.spawn() {
            println!("  {kind}: not opened ({e})");
            return None;
        }
        let mut found = None;
        pump_until(Duration::from_secs(15), || {
            found = windows_of(class).difference(&before).next().copied();
            found.is_some()
        });
        match found {
            Some(h) => {
                // Let it finish opening.
                pump_for(Duration::from_millis(1500));
                Some(Target {
                    kind,
                    hwnd: h,
                    minimize: false,
                    close: true,
                })
            }
            None => {
                println!("  {kind}: no new window appeared; skipped");
                None
            }
        }
    }

    fn vivaldi() -> Option<std::path::PathBuf> {
        let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
        let pf = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from);
        [local, pf]
            .into_iter()
            .flatten()
            .map(|d| d.join("Vivaldi").join("Application").join("vivaldi.exe"))
            .find(|p| p.exists())
    }

    struct Agent {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<String>,
    }

    impl Agent {
        fn start() -> Agent {
            let exe = std::env::current_exe().unwrap();
            let mut child = Command::new(exe)
                .arg("agent")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("starting the agent");
            let stdin = child.stdin.take().unwrap();
            let out = child.stdout.take().unwrap();
            let (tx, lines) = mpsc::channel();
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines() {
                    let Ok(l) = l else { break };
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
            let mut a = Agent {
                child,
                stdin,
                lines,
            };
            match a.wait("") {
                Some(l) if l == "ready" => a,
                other => panic!("agent didn't start: {other:?}"),
            }
        }

        /// The next line starting with `prefix`, pumping meanwhile.
        fn wait(&mut self, prefix: &str) -> Option<String> {
            let mut got = None;
            let lines = &self.lines;
            pump_until(Duration::from_secs(3), || {
                while let Ok(l) = lines.try_recv() {
                    if l.starts_with(prefix) {
                        got = Some(l);
                        return true;
                    }
                }
                false
            });
            got
        }

        fn drain(&mut self) {
            while self.lines.try_recv().is_ok() {}
        }
    }

    #[derive(Default)]
    struct Tally {
        ok: u32,
        fail: u32,
        notes: BTreeMap<String, u32>,
    }

    pub fn main() {
        let control = std::env::args().any(|a| a == "control");
        let args: Vec<u32> = std::env::args()
            .skip(1)
            .filter_map(|a| a.parse().ok())
            .collect();
        let plan = [
            (0u64, *args.first().unwrap_or(&66)),
            (5, *args.get(1).unwrap_or(&24)),
            (30, *args.get(2).unwrap_or(&10)),
        ];
        println!("fg_spike: hands off the keyboard and mouse. Ctrl+C to stop.");

        let mons = monitors();
        let primary = mons.iter().find(|m| m.1).map(|m| m.0).unwrap();
        let other = mons.iter().find(|m| !m.1).map(|m| m.0);
        let at = |r: RECT, dx: i32, dy: i32| RECT {
            left: r.left + dx,
            top: r.top + dy,
            right: r.left + dx + 700,
            bottom: r.top + dy + 500,
        };

        let mut targets = vec![
            Target {
                kind: "win32",
                hwnd: own_window(at(primary, 60, 60)),
                minimize: false,
                close: false,
            },
            Target {
                kind: "win32-minimized",
                hwnd: own_window(at(primary, 120, 120)),
                minimize: true,
                close: false,
            },
        ];
        if let Some(r) = other {
            targets.push(Target {
                kind: "win32-other-monitor",
                hwnd: own_window(at(r, 60, 60)),
                minimize: false,
                close: false,
            });
        }
        println!("opening Explorer, Calculator and Vivaldi windows…");
        if let Some(t) = launch(
            "explorer",
            Command::new("explorer.exe").arg(r"C:\Windows"),
            "CabinetWClass",
        ) {
            targets.push(t);
        }
        if let Some(t) = launch(
            "uwp-calculator",
            &mut Command::new("calc.exe"),
            "ApplicationFrameWindow",
        ) {
            targets.push(t);
        }
        if let Some(p) = vivaldi() {
            if let Some(t) = launch(
                "vivaldi",
                Command::new(p).args(["--new-window", "about:blank"]),
                "Chrome_WidgetWin_1",
            ) {
                targets.push(t);
            }
        } else {
            println!("  vivaldi: not installed; skipped");
        }
        let kinds: Vec<&str> = targets.iter().map(|t| t.kind).collect();
        println!("targets: {}", kinds.join(", "));

        let mut agent = Agent::start();
        let ts = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Date -Format yyyyMMdd-HHmmss"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "now".into());
        let out_dir = std::path::Path::new("bench").join("results");
        let _ = std::fs::create_dir_all(&out_dir);
        let out_path = out_dir.join(format!("{ts}-fg-spike.jsonl"));
        let mut out = std::fs::File::create(&out_path).unwrap();
        println!("results: {}\n", out_path.display());

        let mut tally: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut per: BTreeMap<(&str, &str, u64), (u32, u32)> = BTreeMap::new();
        let mut setup_fail = 0u32;
        let mut n = 0usize;
        for (delay, count) in plan {
            for i in 0..count as usize {
                for (k, tech) in TECHNIQUES.into_iter().enumerate() {
                    if control && tech != "plain" {
                        continue;
                    }
                    if tally.get(tech).map(|t| t.fail >= 2).unwrap_or(false) {
                        continue; // can't reach 99 %
                    }
                    n += 1;
                    // Each technique cycles through every target.
                    let b = &targets[(i + k) % targets.len()];
                    // The window in front before: another target, never
                    // the minimized one.
                    let mut j = (i + k + 1 + n % 2) % targets.len();
                    while targets[j].minimize || targets[j].hwnd == b.hwnd {
                        j = (j + 1) % targets.len();
                    }
                    let a = &targets[j];
                    // SAFETY: plain window calls.
                    let alive = unsafe {
                        IsWindow(hwnd(b.hwnd)).as_bool() && IsWindow(hwnd(a.hwnd)).as_bool()
                    };
                    if !alive {
                        println!("a target window closed; stopping");
                        return finish(&targets, agent, tally, per, setup_fail);
                    }
                    if b.minimize {
                        // SAFETY: the driver's own window.
                        unsafe {
                            let _ = ShowWindow(hwnd(b.hwnd), SW_MINIMIZE);
                        }
                    }
                    if !focus(a.hwnd) {
                        setup_fail += 1;
                        continue;
                    }
                    pump_for(Duration::from_millis(250));
                    agent.drain();
                    if control {
                        // No hotkey: the agent starts the pick itself.
                        let _ = writeln!(agent.stdin, "pick {tech} {}", b.hwnd);
                        let _ = agent.stdin.flush();
                    } else {
                        let _ = writeln!(agent.stdin, "arm {tech} {}", b.hwnd);
                        let _ = agent.stdin.flush();
                        if agent.wait("armed").is_none() {
                            setup_fail += 1;
                            continue;
                        }
                        send_hotkey();
                    }
                    if agent.wait("shown").is_none() {
                        setup_fail += 1;
                        continue;
                    }
                    pump_for(Duration::from_secs(delay));
                    tap(b'F' as u16);
                    pump_for(Duration::from_millis(60));
                    tap(b'J' as u16);
                    let done = agent.wait("done");
                    let call_ok = done.as_deref() == Some("done 1");
                    let front = pump_until(Duration::from_secs(1), || foreground_root() == b.hwnd);
                    pump_for(Duration::from_millis(150));
                    let stuck = stuck_modifiers();
                    let menu = in_menu_mode(b.hwnd) || in_menu_mode(a.hwnd);
                    let pass = front && stuck.is_empty() && !menu;
                    let t = tally.entry(tech).or_default();
                    let p = per.entry((tech, b.kind, delay)).or_default();
                    if pass {
                        t.ok += 1;
                        p.0 += 1;
                    } else {
                        t.fail += 1;
                        p.1 += 1;
                        let why = if !front {
                            format!("not in front ({})", b.kind)
                        } else if !stuck.is_empty() {
                            format!("stuck {}", stuck.join("+"))
                        } else {
                            "menu bar active".to_string()
                        };
                        *t.notes.entry(why).or_default() += 1;
                        // Release anything stuck before the next trial.
                        for m in stuck {
                            let vk = match m {
                                "ctrl" => VK_CONTROL.0,
                                "shift" => VK_SHIFT.0,
                                "alt" => VK_MENU.0,
                                "lwin" => VK_LWIN.0,
                                _ => VK_RWIN.0,
                            };
                            send(&[key(vk, true)]);
                        }
                    }
                    let _ = writeln!(
                        out,
                        "{{\"technique\":\"{tech}\",\"target\":\"{}\",\"from\":\"{}\",\"delay_s\":{delay},\"call_ok\":{call_ok},\"in_front\":{front},\"stuck\":{},\"menu\":{menu},\"pass\":{pass}}}",
                        b.kind,
                        a.kind,
                        !stuck_modifiers().is_empty(),
                    );
                    println!(
                        "{tech:9} {delay:>2}s {:20} {}",
                        b.kind,
                        if pass { "pass" } else { "FAIL" }
                    );
                }
            }
        }
        finish(&targets, agent, tally, per, setup_fail);
    }

    fn finish(
        targets: &[Target],
        mut agent: Agent,
        tally: BTreeMap<&str, Tally>,
        per: BTreeMap<(&str, &str, u64), (u32, u32)>,
        setup_fail: u32,
    ) {
        let _ = writeln!(agent.stdin, "quit");
        let _ = agent.child.wait();
        for t in targets.iter().filter(|t| t.close) {
            // SAFETY: asking another app's window to close.
            unsafe {
                let _ = PostMessageW(hwnd(t.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        println!("\ntechnique  passed / tried   (failures)");
        for (tech, t) in &tally {
            let tried = t.ok + t.fail;
            let pct = 100.0 * t.ok as f64 / tried.max(1) as f64;
            let notes: Vec<String> = t.notes.iter().map(|(k, v)| format!("{k} ×{v}")).collect();
            println!(
                "{tech:9}  {:>3} / {tried:<3} {pct:5.1} %  {}",
                t.ok,
                notes.join(", ")
            );
        }
        println!("\nper technique / target / delay (pass-fail):");
        for ((tech, kind, delay), (ok, fail)) in &per {
            if *fail > 0 {
                println!("  {tech:9} {kind:20} {delay:>2}s  {ok}-{fail}");
            }
        }
        println!("setup failures (driver couldn't stage a trial): {setup_fail}");
    }
}
