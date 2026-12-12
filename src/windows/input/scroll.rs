//! Scroll mode on the input thread: the key logic runs in the hook
//! callback, on the input thread, so a busy main thread never delays a
//! verdict.
//!
//! The callback stays tiny:
//! 1. map the event to a [`KeyEvent`] (`key_from_ll` + [`KeyTracker`]);
//! 2. ask the pure [`ScrollMode`] for a verdict and effects;
//! 3. queue the effects for the main thread and wake it with a thread
//!    message.
//!
//! The session also ends on:
//! - a mouse button press (never swallowed: the click reaches the app);
//! - another window coming to the foreground (`EVENT_SYSTEM_FOREGROUND`);
//! - a desktop switch (UAC, Ctrl+Alt+Del: `EVENT_SYSTEM_DESKTOPSWITCH`)
//!   or a session lock. The hook can't see keys on the secure desktop,
//!   so held-key state would go stale.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RCONTROL, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, PostThreadMessageW, GA_ROOT, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLMHF_INJECTED,
    MSLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};

use super::Link;
use crate::input::{Key, KeyEvent, KeyTracker, Mods, NamedKey};
use crate::scroll::{Area, Chords, Effect, ExitReason, ScrollMode, Verdict};
use crate::windows::keyboard_layout::{is_key_down, key_from_ll};
use crate::windows::scroll::engine::{RealMods, MOD_LCTRL, MOD_LSHIFT, MOD_RCTRL, MOD_RSHIFT};
use crate::windows::JUMPKEY_INPUT_TAG;

/// An unassigned virtual key, injected between a lone Alt's press and
/// release so the app sees Alt+key instead of an Alt tap (which would
/// open its menu bar). AutoHotkey's "menu mask key" uses the same one.
const VK_MASK: u16 = 0xE8;

/// What starting a session needs from the caller.
#[derive(Debug, Clone, Copy)]
pub struct HookConfig {
    /// jumpkey's hotkeys, matched in the hook.
    pub chords: Chords,
    /// Thread to wake when effects are queued (jumpkey's main thread).
    pub main_thread_id: u32,
    /// Thread message posted to `main_thread_id` with each batch of
    /// effects (`wParam`/`lParam` 0). Drain with [`ScrollHook::drain`].
    pub wake_message: u32,
    /// The foreground window when the session started: a foreground event
    /// for this window doesn't end the session.
    pub foreground: HWND,
}

/// Something the main thread tells a running session.
pub(super) enum Command {
    Areas(Vec<Area>, usize),
    Exit(ExitReason),
}

/// Scroll mode's input session, from [`super::InputThread::enter_scroll`].
/// Dropping it removes the hooks (and returns once they're gone).
pub struct ScrollHook {
    pub(super) link: Link,
    pub(super) mode: u64,
    pub(super) real_mods: RealMods,
    pub(super) effects: Receiver<Effect>,
    pub(super) user_moved_pointer: Arc<AtomicBool>,
    pub(super) install_us: u64,
}

impl ScrollHook {
    /// Effects queued since the last call, in order.
    pub fn drain(&self) -> Vec<Effect> {
        self.effects.try_iter().collect()
    }

    /// Discovery finished: hand the areas to the session.
    pub fn set_areas(&self, areas: Vec<Area>, active: usize) {
        self.link.scroll(self.mode, Command::Areas(areas, active));
    }

    /// End the session from outside (e.g. the main thread saw a reason).
    /// The resulting `Exit` effect arrives through [`Self::drain`].
    pub fn exit(&self, reason: ExitReason) {
        self.link.scroll(self.mode, Command::Exit(reason));
    }

    /// The physically held Shift / Ctrl sides, kept up to date by the hook
    /// (for the engine).
    pub fn real_mods(&self) -> RealMods {
        Arc::clone(&self.real_mods)
    }

    /// True once the user moved the mouse during the session (physical
    /// moves only), so the pointer shouldn't be put back on exit.
    pub fn user_moved_pointer(&self) -> bool {
        self.user_moved_pointer.load(Ordering::Relaxed)
    }

    /// How long entering the mode took on the input thread: installing
    /// the hooks and WinEvents and seeding the held keys (telemetry
    /// `hook_install_us`).
    pub fn install_us(&self) -> u64 {
        self.install_us
    }
}

impl Drop for ScrollHook {
    fn drop(&mut self) {
        self.link.leave(self.mode);
    }
}

/// Modifiers really held right now (`GetAsyncKeyState`), to seed the
/// session: the hotkey's own Ctrl+Alt are usually still down.
fn held_mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
    Mods {
        shift: down(VK_SHIFT),
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        meta: down(VK_LWIN) || down(VK_RWIN),
    }
}

/// What the input thread needs to build a [`ScrollState`] once the hooks
/// are in.
pub(super) struct Setup {
    pub(super) chords: Chords,
    pub(super) out: Sender<Effect>,
    pub(super) main_tid: u32,
    pub(super) wake: u32,
    pub(super) foreground: isize,
    pub(super) user_moved_pointer: Arc<AtomicBool>,
    pub(super) real_mods: RealMods,
}

impl Setup {
    /// Build the session from the keys held right now.
    ///
    /// Called **after** the hooks are installed and before the thread
    /// pumps messages again: a key event that arrives meanwhile waits for
    /// this thread, so `GetAsyncKeyState` still shows the state before
    /// it, and the event is then tracked on top. Seeding before
    /// installing would miss a release in between and leave a modifier
    /// stuck.
    pub(super) fn into_state(self) -> ScrollState {
        let held = held_mods();
        let mut tracker = KeyTracker::new();
        let mut mode = ScrollMode::new(self.chords, held);
        // Feed held modifiers as presses so their auto-repeats are
        // recognised as repeats.
        for (on, key) in [
            (held.shift, NamedKey::Shift),
            (held.ctrl, NamedKey::Ctrl),
            (held.alt, NamedKey::Alt),
            (held.meta, NamedKey::Meta),
        ] {
            if on {
                tracker.track(Key::Named(key), true);
            }
        }
        // The hotkey's own key, if still down: its repeats and release
        // are swallowed instead of toggling the mode off.
        if let Some(key) = self.chords.scroll.map(|c| c.key) {
            if is_key_down(key) {
                tracker.track(key, true);
                mode.seed_held_key(key);
            }
        }
        let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
        let mut bits = 0u8;
        for (vk, bit) in MOD_SIDES {
            if down(vk) {
                bits |= bit;
            }
        }
        self.real_mods.store(bits, Ordering::Release);
        ScrollState {
            mode,
            tracker,
            out: self.out,
            main_tid: self.main_tid,
            wake: self.wake,
            foreground: self.foreground,
            user_moved_pointer: self.user_moved_pointer,
            real_mods: self.real_mods,
        }
    }
}

/// Side-specific Shift / Ctrl virtual keys and their [`RealMods`] bits.
const MOD_SIDES: [(VIRTUAL_KEY, u8); 4] = [
    (VK_LSHIFT, MOD_LSHIFT),
    (VK_RSHIFT, MOD_RSHIFT),
    (VK_LCONTROL, MOD_LCTRL),
    (VK_RCONTROL, MOD_RCTRL),
];

/// A running scroll session, owned by the input thread.
pub(super) struct ScrollState {
    mode: ScrollMode,
    tracker: KeyTracker,
    out: Sender<Effect>,
    main_tid: u32,
    wake: u32,
    foreground: isize,
    user_moved_pointer: Arc<AtomicBool>,
    real_mods: RealMods,
}

impl ScrollState {
    fn emit(&self, fx: Vec<Effect>) {
        if fx.is_empty() {
            return;
        }
        for e in fx {
            let _ = self.out.send(e);
        }
        unsafe {
            let _ = PostThreadMessageW(self.main_tid, self.wake, WPARAM(0), LPARAM(0));
        }
    }

    pub(super) fn exit(&mut self, reason: ExitReason) {
        let fx = self.mode.exit(reason);
        self.emit(fx);
    }

    pub(super) fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Areas(areas, active) => self.mode.on_areas(areas, active),
            Command::Exit(reason) => self.exit(reason),
        }
    }

    /// A key event (not jumpkey's own). `true` = swallow it.
    pub(super) fn on_key(&mut self, info: &KBDLLHOOKSTRUCT) -> bool {
        let (key, down) = key_from_ll(info);
        if let Some(&(_, bit)) = MOD_SIDES.iter().find(|(vk, _)| vk.0 as u32 == info.vkCode) {
            if down {
                self.real_mods.fetch_or(bit, Ordering::Release);
            } else {
                self.real_mods.fetch_and(!bit, Ordering::Release);
            }
        }
        let ev: KeyEvent = self.tracker.track(key, down);
        let (verdict, mut fx) = self.mode.on_key(ev);
        let mask = fx.contains(&Effect::MaskAlt);
        fx.retain(|e| *e != Effect::MaskAlt);
        self.emit(fx);
        if mask {
            send_masked_alt_release(info);
            return true;
        }
        verdict == Verdict::Swallow
    }

    /// A mouse event (not jumpkey's own). Never swallowed.
    pub(super) fn on_mouse(&mut self, msg: u32, info: &MSLLHOOKSTRUCT) {
        if matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        ) {
            // The click still reaches the app.
            self.exit(ExitReason::Click);
        } else if msg == WM_MOUSEMOVE && info.flags & LLMHF_INJECTED == 0 {
            self.user_moved_pointer.store(true, Ordering::Relaxed);
        }
    }

    /// `hwnd` came to the foreground.
    pub(super) fn on_foreground(&mut self, hwnd: HWND) {
        if !same_top_level(hwnd, self.foreground) {
            tracing::debug!("scroll: another window came to the foreground");
            self.exit(ExitReason::Foreground);
        }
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
