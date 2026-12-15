//! jumpkey's input thread: one long-lived thread that installs the
//! `WH_KEYBOARD_LL` and `WH_MOUSE_LL` hooks only while a mode runs
//! (roadmap step 6, PR 3).
//!
//! Why a thread of its own (spike #34): Windows lets a low-level hook
//! callback take about 320 ms (`LowLevelHooksTimeout`) before it passes
//! the event on anyway. jumpkey's main thread draws and runs dialogs, so
//! the hooks get a thread that does nothing else.
//!
//! - **Idle:** nothing is hooked. The thread only keeps a hidden window
//!   for session-lock notifications.
//! - **In a mode** ([`InputThread::enter_scroll`],
//!   [`InputThread::enter_pick`]): the hooks plus the
//!   foreground and desktop-switch WinEvents are installed, and the
//!   mode's state lives on this thread, so its verdicts never wait for
//!   the main thread. Entering returns once the hooks are in, so no key
//!   typed after it returns is missed; leaving (dropping the mode's
//!   handle) returns once they're out, except that a mode keeps them
//!   until the keys it took are released (at most [`DRAIN_MS`]), so the
//!   app never sees a release without its press. A mode that starts
//!   meanwhile takes those keys over.
//!
//! Each mode gets a number; a command for a mode that has already ended
//! is ignored. Events carrying [`JUMPKEY_INPUT_TAG`] are jumpkey's own
//! and are ignored; every other event, injected or not, counts as real
//! (keys remapped by PowerToys or AutoHotkey arrive injected).

pub mod pick;
pub mod scroll;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result};
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    PeekMessageW, PostThreadMessageW, RegisterClassExW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_QUIT,
    WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_POPUP, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT,
    WTS_SESSION_LOCK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, KillTimer, SetTimer, GA_ROOT, LLKHF_EXTENDED, WM_TIMER,
};

use crate::input::{Key, Mods};
use crate::scroll::ExitReason;
use crate::windows::JUMPKEY_INPUT_TAG;
use pick::{PickConfig, PickHook, PickState};
use scroll::{HookConfig, ScrollHook, ScrollState};

/// Thread message to the input thread: a [`Request`] is waiting.
const WM_INPUT_REQUEST: u32 = WM_APP + 0x51;
/// Thread message to the input thread from its own hook: an ended pick
/// has no taken key down any more, so its hooks can go.
const WM_INPUT_DRAINED: u32 = WM_APP + 0x52;

/// Longest an ended pick keeps its hooks waiting for the keys it took
/// to be released.
pub const DRAIN_MS: u32 = 2000;

/// What the main thread asks of the input thread.
enum Request {
    /// Install the hooks and start a scroll session. Replies with the
    /// time it took (µs) once the hooks are in.
    EnterScroll {
        mode: u64,
        setup: scroll::Setup,
        done: Sender<Result<u64>>,
    },
    /// Install the hooks and start a pick's input. Replies like
    /// `EnterScroll`.
    EnterPick {
        mode: u64,
        setup: pick::Setup,
        done: Sender<Result<u64>>,
    },
    /// A command for scroll mode `mode`.
    Scroll { mode: u64, cmd: scroll::Command },
    /// End mode `mode` and remove the hooks (a pick: once its taken keys
    /// are up). Replies once the mode has ended.
    Leave { mode: u64, done: Sender<()> },
}

/// The way to the input thread, shared by the mode handles.
#[derive(Clone)]
pub(crate) struct Link {
    tid: u32,
    requests: Sender<Request>,
}

impl Link {
    fn send(&self, req: Request) -> bool {
        if self.requests.send(req).is_err() {
            return false;
        }
        // SAFETY: posting a message with no pointers in it.
        unsafe { PostThreadMessageW(self.tid, WM_INPUT_REQUEST, WPARAM(0), LPARAM(0)).is_ok() }
    }

    fn scroll(&self, mode: u64, cmd: scroll::Command) {
        self.send(Request::Scroll { mode, cmd });
    }

    /// End `mode` and wait until the hooks are out. Returns at once if
    /// the thread is gone (its queued requests are dropped with it, so
    /// the reply channel closes).
    fn leave(&self, mode: u64) {
        let (tx, rx) = mpsc::channel();
        if self.send(Request::Leave { mode, done: tx }) {
            let _ = rx.recv();
        }
    }
}

/// The input thread. Start it once; dropping it ends any mode and joins
/// the thread.
pub struct InputThread {
    link: Link,
    next_mode: AtomicU64,
    join: Option<JoinHandle<()>>,
}

impl InputThread {
    /// Start the thread. Nothing is hooked until a mode starts.
    pub fn start() -> Result<Self> {
        let (req_tx, req_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<u32>();
        let join = std::thread::Builder::new()
            .name("jumpkey-input".into())
            .spawn(move || thread_main(req_rx, ready_tx))
            .context("spawning the input thread")?;
        let Ok(tid) = ready_rx.recv() else {
            let _ = join.join();
            anyhow::bail!("input thread exited during start-up");
        };
        Ok(Self {
            link: Link {
                tid,
                requests: req_tx,
            },
            next_mode: AtomicU64::new(1),
            join: Some(join),
        })
    }

    /// Start a scroll mode session: install the hooks and seed the held
    /// keys. Returns once the hooks are in. Only one mode runs at a
    /// time: drop the previous handle first.
    pub fn enter_scroll(&self, cfg: HookConfig) -> Result<ScrollHook> {
        let mode = self.next_mode.fetch_add(1, Ordering::Relaxed);
        let (fx_tx, fx_rx) = mpsc::channel();
        let moved = Arc::new(AtomicBool::new(false));
        let real_mods = Arc::new(AtomicU8::new(0));
        let setup = scroll::Setup {
            chords: cfg.chords,
            keys: cfg.keys,
            out: fx_tx,
            main_tid: cfg.main_thread_id,
            wake: cfg.wake_message,
            // HWND isn't Send; carry the raw value.
            foreground: cfg.foreground.0 as isize,
            user_moved_pointer: Arc::clone(&moved),
            real_mods: Arc::clone(&real_mods),
        };
        let (done_tx, done_rx) = mpsc::channel();
        if !self.link.send(Request::EnterScroll {
            mode,
            setup,
            done: done_tx,
        }) {
            anyhow::bail!("the input thread isn't running");
        }
        let install_us = done_rx
            .recv()
            .context("the input thread ended while starting scroll mode")??;
        Ok(ScrollHook {
            link: self.link.clone(),
            mode,
            real_mods,
            effects: fx_rx,
            user_moved_pointer: moved,
            install_us,
        })
    }
}

impl InputThread {
    /// Start a pick's input: install the hooks and seed the held keys,
    /// in the searching phase. Returns once the hooks are in. Only one
    /// mode runs at a time: drop the previous handle first.
    pub fn enter_pick(&self, cfg: PickConfig) -> Result<PickHook> {
        let mode = self.next_mode.fetch_add(1, Ordering::Relaxed);
        let (tx, events) = mpsc::channel();
        let phase = Arc::new(AtomicU8::new(0));
        let posted = Arc::new(AtomicU64::new(0));
        let taken = Arc::new(AtomicU64::new(0));
        let setup = pick::Setup {
            chords: cfg.chords,
            out: tx,
            main_tid: cfg.main_thread_id,
            wake: cfg.wake_message,
            foreground: cfg.foreground.0 as isize,
            phase: Arc::clone(&phase),
            posted: Arc::clone(&posted),
            taken: Arc::clone(&taken),
        };
        let (done_tx, done_rx) = mpsc::channel();
        if !self.link.send(Request::EnterPick {
            mode,
            setup,
            done: done_tx,
        }) {
            anyhow::bail!("the input thread isn't running");
        }
        let install_us = done_rx
            .recv()
            .context("the input thread ended while starting a pick")??;
        Ok(PickHook {
            link: self.link.clone(),
            mode,
            phase,
            events,
            posted,
            taken,
            install_us,
        })
    }
}

impl Drop for InputThread {
    fn drop(&mut self) {
        // SAFETY: posting a message with no pointers in it.
        unsafe {
            let _ = PostThreadMessageW(self.link.tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// The running mode's state.
enum Mode {
    Scroll(ScrollState),
    Pick(PickState),
}

impl Mode {
    fn on_lock(&mut self) {
        match self {
            Mode::Scroll(s) => s.exit(ExitReason::Lock),
            Mode::Pick(p) => p.on_lock(),
        }
    }

    /// The mode is over. Returns whether the hooks can go now (no key
    /// whose release it takes is still down).
    fn end(&mut self) -> bool {
        match self {
            Mode::Scroll(s) => s.end(),
            Mode::Pick(p) => p.end(),
        }
    }

    /// True once ended and every key it took is up.
    fn drained(&self) -> bool {
        match self {
            Mode::Scroll(s) => s.drained(),
            Mode::Pick(p) => p.drained(),
        }
    }

    /// Keys whose press the mode took and whose release hasn't come yet:
    /// a mode that starts while this one drains takes them over.
    fn taken_keys(&self) -> Vec<Key> {
        match self {
            Mode::Scroll(s) => s.taken_keys(),
            Mode::Pick(p) => p.taken_keys(),
        }
    }
}

/// What a running mode installed.
struct Hooks {
    keyboard: HHOOK,
    mouse: HHOOK,
    win_events: [HWINEVENTHOOK; 2],
}

thread_local! {
    /// The running mode and its number. The hook procs and the
    /// WinEvent / window procs all run on the input thread.
    static MODE: RefCell<Option<(u64, Mode)>> = const { RefCell::new(None) };
    /// The running mode's hooks (kept apart from [`MODE`] so removing
    /// them never needs the mode borrowed).
    static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
    /// The timer that ends an ended pick's wait for its keys (0 = none).
    static DRAIN_TIMER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Run `f` on the running mode. `None` when idle, or when re-entered
/// from inside a callback that already holds it.
fn with_mode<R>(f: impl FnOnce(&mut Mode) -> R) -> Option<R> {
    MODE.with(|m| {
        let mut m = m.try_borrow_mut().ok()?;
        m.as_mut().map(|(_, mode)| f(mode))
    })
}

fn current_mode() -> Option<u64> {
    MODE.with(|m| m.borrow().as_ref().map(|(n, _)| *n))
}

fn thread_main(requests: Receiver<Request>, ready: Sender<u32>) {
    // SAFETY: Win32 calls on this thread's own queue and windows.
    unsafe {
        // Make sure the thread has a message queue before anyone posts.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let session_wnd = create_session_window();
        let _ = ready.send(GetCurrentThreadId());

        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.hwnd.0.is_null() {
                match msg.message {
                    WM_INPUT_REQUEST => {
                        for req in requests.try_iter() {
                            handle(req);
                        }
                        continue;
                    }
                    // An ended mode's keys are all up, or it waited long
                    // enough.
                    WM_INPUT_DRAINED => {
                        if with_mode(|m| m.drained()) == Some(true) {
                            leave_mode();
                        }
                        continue;
                    }
                    WM_TIMER if msg.wParam.0 == DRAIN_TIMER.with(|t| t.get()) => {
                        leave_mode();
                        continue;
                    }
                    _ => {}
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        leave_mode();
        if let Some(h) = session_wnd {
            let _ = WTSUnRegisterSessionNotification(h);
            let _ = DestroyWindow(h);
        }
    }
}

fn handle(req: Request) {
    match req {
        // A mode still draining (its keys not all up) hands over the keys
        // it took, so the new mode keeps taking their repeats and
        // releases instead of passing them to the app.
        Request::EnterScroll { mode, setup, done } => {
            let carried = with_mode(|m| m.taken_keys()).unwrap_or_default();
            let _ = done.send(enter(mode, || Mode::Scroll(setup.into_state(&carried))));
        }
        Request::EnterPick { mode, setup, done } => {
            let carried = with_mode(|m| m.taken_keys()).unwrap_or_default();
            let _ = done.send(enter(mode, || Mode::Pick(setup.into_state(&carried))));
        }
        Request::Scroll { mode, cmd } => {
            if current_mode() == Some(mode) {
                with_mode(|m| {
                    if let Mode::Scroll(s) = m {
                        s.command(cmd);
                    }
                });
            }
        }
        Request::Leave { mode, done } => {
            if current_mode() == Some(mode) {
                // A mode waits for the keys it took to come up.
                let wait = with_mode(|m| !m.end()).unwrap_or(false);
                if wait {
                    // SAFETY: a thread timer on this thread.
                    let id = unsafe { SetTimer(HWND::default(), 0, DRAIN_MS, None) };
                    DRAIN_TIMER.with(|t| t.set(id));
                } else {
                    leave_mode();
                }
            }
            let _ = done.send(());
        }
    }
}

/// Start mode `mode`: install the hooks, then build its state (which
/// reads the held keys) before anything is pumped, then the WinEvents.
/// Returns the time it took (µs).
fn enter(mode: u64, state: impl FnOnce() -> Mode) -> Result<u64> {
    // One mode at a time: a handle the caller hasn't dropped yet loses
    // its mode (and an ended pick stops waiting for its keys).
    leave_mode();
    let t = Instant::now();
    let hooks = install_hooks()?;
    // Hooks are in, nothing pumped yet: seed now (see
    // `scroll::Setup::into_state`).
    let state = state();
    MODE.with(|m| *m.borrow_mut() = Some((mode, state)));
    let win_events = install_win_events();
    HOOKS.with(|h| {
        *h.borrow_mut() = Some(Hooks {
            win_events,
            ..hooks
        })
    });
    Ok(t.elapsed().as_micros() as u64)
}

/// Install both low-level hooks (WinEvents come after the mode is
/// seeded). Nothing stays installed on failure.
fn install_hooks() -> Result<Hooks> {
    // SAFETY: the procs are `extern "system"` with the hook signature;
    // `None` module + thread 0 is how low-level hooks are installed.
    unsafe {
        let keyboard =
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), HINSTANCE::default(), 0)
                .context("installing the keyboard hook")?;
        let mouse = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), HINSTANCE::default(), 0)
        {
            Ok(h) => h,
            Err(e) => {
                let _ = UnhookWindowsHookEx(keyboard);
                return Err(anyhow::anyhow!("installing the mouse hook: {e}"));
            }
        };
        Ok(Hooks {
            keyboard,
            mouse,
            win_events: [HWINEVENTHOOK::default(); 2],
        })
    }
}

fn install_win_events() -> [HWINEVENTHOOK; 2] {
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let hook = |event| unsafe {
        // SAFETY: out-of-context hook with a proc of the right signature.
        SetWinEventHook(event, event, None, Some(win_event_proc), 0, 0, flags)
    };
    [
        hook(EVENT_SYSTEM_FOREGROUND),
        hook(EVENT_SYSTEM_DESKTOPSWITCH),
    ]
}

/// Remove the running mode's hooks, then drop its state. No-op when
/// idle.
fn leave_mode() {
    let timer = DRAIN_TIMER.with(|t| t.replace(0));
    if timer != 0 {
        // SAFETY: a thread timer this thread set.
        unsafe {
            let _ = KillTimer(HWND::default(), timer);
        }
    }
    if let Some(h) = HOOKS.with(|h| h.borrow_mut().take()) {
        // SAFETY: handles this thread installed and hasn't removed.
        unsafe {
            for w in h.win_events {
                if !w.is_invalid() {
                    let _ = UnhookWinEvent(w);
                }
            }
            let _ = UnhookWindowsHookEx(h.mouse);
            let _ = UnhookWindowsHookEx(h.keyboard);
        }
    }
    MODE.with(|m| m.borrow_mut().take());
}

/// A hidden window that receives `WM_WTSSESSION_CHANGE`. Top-level and
/// never shown (no taskbar or Alt+Tab entry) rather than message-only:
/// session notifications are documented for windows, and a message-only
/// window can't be confirmed to receive them without locking the screen.
/// `None` if it couldn't be created (the desktop-switch WinEvent still
/// covers Ctrl+Alt+Del and UAC).
unsafe fn create_session_window() -> Option<HWND> {
    let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
    let class = w!("jumpkey-input-session");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(session_wnd_proc),
        hInstance: hinst,
        lpszClassName: class,
        ..Default::default()
    };
    // Already registered (a second input thread in tests): fine.
    let _ = RegisterClassExW(&wc);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        None,
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        hinst,
        None,
    )
    .ok()?;
    if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_err() {
        tracing::warn!("WTSRegisterSessionNotification failed; a lock won't end modes");
    }
    Some(hwnd)
}

unsafe extern "system" fn session_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_WTSSESSION_CHANGE {
        let event = wparam.0 as u32;
        if matches!(
            event,
            WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT
        ) {
            with_mode(Mode::on_lock);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    with_mode(|m| {
        if event == EVENT_SYSTEM_DESKTOPSWITCH {
            m.on_lock();
        } else if event == EVENT_SYSTEM_FOREGROUND {
            match m {
                Mode::Scroll(s) => s.on_foreground(hwnd),
                Mode::Pick(p) => p.on_foreground(hwnd),
            }
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if info.dwExtraInfo != JUMPKEY_INPUT_TAG {
            let (swallow, drained) = with_mode(|m| {
                let ended = m.drained();
                let swallow = match m {
                    Mode::Scroll(s) => s.on_key(info),
                    Mode::Pick(p) => p.on_key(info),
                };
                (swallow, !ended && m.drained())
            })
            .unwrap_or((false, false));
            if drained {
                // Not from inside the callback: the loop removes them.
                let _ = PostThreadMessageW(
                    GetCurrentThreadId(),
                    WM_INPUT_DRAINED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if info.dwExtraInfo != JUMPKEY_INPUT_TAG {
            let msg = wparam.0 as u32;
            with_mode(|m| match m {
                Mode::Scroll(s) => s.on_mouse(msg, info),
                Mode::Pick(p) => p.on_mouse(msg),
            });
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Modifiers really held right now (`GetAsyncKeyState`), to seed a
/// mode: the hotkey's own modifiers are usually still down.
fn held_mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
    Mods {
        shift: down(VK_SHIFT),
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        meta: down(VK_LWIN) || down(VK_RWIN),
    }
}

/// True when `hwnd` is `target` or one of its child windows. Chromium
/// raises `EVENT_SYSTEM_FOREGROUND` for its page child window
/// (`Chrome_RenderWidgetHostHWND`) when a ScrollPattern jump runs; that
/// isn't the user switching windows (found in the live test).
fn same_top_level(hwnd: HWND, target: isize) -> bool {
    if hwnd.0 as isize == target {
        return true;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    !root.0.is_null() && root.0 as isize == target
}

/// An unassigned virtual key, injected between a lone Alt's press and
/// release so the app sees Alt+key instead of an Alt tap (which would
/// open its menu bar). AutoHotkey's "menu mask key" uses the same one.
const VK_MASK: u16 = 0xE8;

/// One tagged keyboard event.
fn tagged_key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: JUMPKEY_INPUT_TAG,
            },
        },
    }
}

/// Replace a lone Alt release with mask-key press + release + the same
/// Alt release, all tagged and in one batch so their order is fixed. The
/// app sees Alt+mask (no menu bar); the real release is swallowed by the
/// caller.
fn send_masked_alt_release(info: &KBDLLHOOKSTRUCT) {
    let mut alt_flags = KEYEVENTF_KEYUP;
    if info.flags.0 & LLKHF_EXTENDED.0 != 0 {
        alt_flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let inputs = [
        tagged_key(VK_MASK, 0, KEYBD_EVENT_FLAGS(0)),
        tagged_key(VK_MASK, 0, KEYEVENTF_KEYUP),
        tagged_key(info.vkCode as u16, info.scanCode as u16, alt_flags),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        tracing::debug!(sent, "masked Alt release partly sent");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scroll::{Chords, Effect};

    fn cfg() -> HookConfig {
        HookConfig {
            chords: Chords {
                scroll: None,
                pick_element: None,
                pick_window: None,
                open_settings: None,
            },
            keys: Default::default(),
            // SAFETY: no preconditions.
            main_thread_id: unsafe { GetCurrentThreadId() },
            wake_message: WM_APP + 0x77,
            foreground: HWND::default(),
        }
    }

    /// Enter a mode, or `None` when this desktop can't take low-level
    /// hooks (a service session): the test then has nothing to check.
    fn enter(t: &InputThread) -> Option<ScrollHook> {
        match t.enter_scroll(cfg()) {
            Ok(h) => Some(h),
            Err(e) => {
                eprintln!("skipping: low-level hooks unavailable here ({e:#})");
                None
            }
        }
    }

    /// Wait until the thread has handled everything sent before (a
    /// leave for a mode that never existed is a no-op round trip).
    fn sync(t: &InputThread) {
        let (tx, rx) = mpsc::channel();
        assert!(t.link.send(Request::Leave {
            mode: u64::MAX,
            done: tx,
        }));
        rx.recv().unwrap();
    }

    #[test]
    fn enter_leave_and_enter_again() {
        let t = InputThread::start().expect("input thread");
        let Some(a) = enter(&t) else { return };
        let first = a.mode;
        drop(a);
        let Some(b) = enter(&t) else { return };
        assert!(b.mode > first, "each mode gets a new number");
        // The session works after re-entering: an exit request comes
        // back as an Exit effect.
        b.exit(ExitReason::Esc);
        sync(&t);
        assert!(b.drain().contains(&Effect::Exit(ExitReason::Esc)));
        drop(b);
    }

    #[test]
    fn commands_for_an_ended_mode_are_ignored() {
        let t = InputThread::start().expect("input thread");
        let Some(a) = enter(&t) else { return };
        let link = a.link.clone();
        let old = a.mode;
        drop(a);
        let Some(b) = enter(&t) else { return };
        // A late command for the old mode must not end the new one.
        link.scroll(old, scroll::Command::Exit(ExitReason::Esc));
        sync(&t);
        assert!(b.drain().is_empty());
    }

    #[test]
    fn a_pick_enters_and_leaves_and_scroll_mode_can_follow() {
        let t = InputThread::start().expect("input thread");
        let cfg = PickConfig {
            chords: cfg().chords,
            main_thread_id: cfg().main_thread_id,
            wake_message: cfg().wake_message,
            foreground: HWND::default(),
        };
        let p = match t.enter_pick(cfg) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("skipping: low-level hooks unavailable here ({e:#})");
                return;
            }
        };
        p.set_picking(false);
        assert!(p.drain().is_empty());
        let old = p.mode;
        // Nothing taken is down: the hooks go at once.
        drop(p);
        sync(&t);
        let Some(s) = enter(&t) else { return };
        assert!(s.mode > old);
    }

    #[test]
    fn a_mode_handle_outliving_the_thread_drops_cleanly() {
        let t = InputThread::start().expect("input thread");
        let Some(a) = enter(&t) else { return };
        drop(t);
        // The thread is gone: leaving must not wait for a reply.
        drop(a);
    }
}
