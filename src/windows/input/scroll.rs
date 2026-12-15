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
    GetAsyncKeyState, VIRTUAL_KEY, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PostThreadMessageW, KBDLLHOOKSTRUCT, LLMHF_INJECTED, MSLLHOOKSTRUCT, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};

use super::{held_mods, same_top_level, send_masked_alt_release, Link};
use crate::input::{Key, KeyEvent, KeyTracker, NamedKey};
use crate::keymap::ScrollKeymap;
use crate::scroll::{Area, Chords, Effect, ExitReason, ScrollMode, Verdict};
use crate::windows::keyboard_layout::{is_key_down, key_from_ll};
use crate::windows::scroll::engine::{RealMods, MOD_LCTRL, MOD_LSHIFT, MOD_RCTRL, MOD_RSHIFT};

/// What starting a session needs from the caller.
#[derive(Debug, Clone)]
pub struct HookConfig {
    /// jumpkey's hotkeys, matched in the hook.
    pub chords: Chords,
    /// The rebindable scroll keys.
    pub keys: ScrollKeymap,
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

/// What the input thread needs to build a [`ScrollState`] once the hooks
/// are in.
pub(super) struct Setup {
    pub(super) chords: Chords,
    pub(super) keys: ScrollKeymap,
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
    ///
    /// `carried`: keys whose press the previous mode took and whose
    /// release it hasn't seen (a pick's label key still down): their
    /// repeats and release stay swallowed. The real key state reads them
    /// as up, so they're taken as down without asking it.
    pub(super) fn into_state(self, carried: &[Key]) -> ScrollState {
        let held = held_mods();
        let mut tracker = KeyTracker::new();
        let mut mode = ScrollMode::new(self.chords, self.keys, held);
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
        // The hotkey's own key, if still down: its repeats are swallowed
        // instead of toggling the mode off; its release passes (see
        // `ScrollMode::seed_held_key`).
        if let Some(key) = self.chords.scroll.map(|c| c.key) {
            if is_key_down(key) {
                tracker.track(key, true);
                mode.seed_held_key(key);
            }
        }
        for &key in carried {
            tracker.track(key, true);
            mode.seed_taken_key(key);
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
            ended: false,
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
    /// The handle was dropped: only releases of taken keys still matter.
    ended: bool,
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

    /// The session's handle was dropped. Returns whether the hooks can go
    /// now (no key whose release the session takes is still down).
    pub(super) fn end(&mut self) -> bool {
        self.ended = true;
        self.mode.end();
        !self.mode.holding()
    }

    /// True once ended (the handle dropped, not just the mode exited:
    /// the main thread may not have taken the exit yet) and every key
    /// it took is up.
    pub(super) fn drained(&self) -> bool {
        self.ended && !self.mode.holding()
    }

    /// Keys this session swallowed whose release hasn't come yet.
    pub(super) fn taken_keys(&self) -> Vec<Key> {
        self.mode.taken_keys()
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
        // A release of the hotkey's key the hook missed (see
        // `ScrollMode::reconcile`). The real key state shows the moment
        // before this event.
        self.mode.reconcile(&mut self.tracker, is_key_down);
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
