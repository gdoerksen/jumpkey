//! A pick on the input thread (roadmap step 6, PR 4a): the keyboard
//! hook decides with [`PickFilter`] which keys the pick takes, and posts
//! what the main thread needs to hear: label keys, jumpkey's hotkeys,
//! and the click, wheel, foreground change or lock that cancel a pick.
//!
//! The main thread sets the [`Phase`] (searching → labels showing)
//! through an atomic before it shows the labels, so no key typed after
//! they appear can reach the app.
//!
//! **Watchdog:** if the main thread hasn't taken what was posted for
//! [`STALL`], the hook stops taking keys (only releases of keys already
//! taken) and posts a `Stalled` cancel, so a hung main thread never
//! leaves the keyboard dead.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PostThreadMessageW, KBDLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};

use super::{held_mods, same_top_level, send_masked_alt_release, Link};
use crate::app::keys::{Emit, Hotkey, Phase, PickFilter};
use crate::app::{CancelBy, PickKey, PickModifier};
use crate::input::{Key, KeyTracker, NamedKey};
use crate::scroll::{Chords, Verdict};
use crate::windows::keyboard_layout::{is_key_down, key_chars, key_from_ll};

/// How long posted input may wait for the main thread before the hook
/// gives the keyboard back.
pub const STALL: Duration = Duration::from_secs(2);

/// `WM_MOUSEHWHEEL` (not re-exported by every `windows` version).
const WM_MOUSEHWHEEL: u32 = 0x020E;

/// What starting a pick's input needs from the caller.
#[derive(Debug, Clone, Copy)]
pub struct PickConfig {
    /// jumpkey's hotkeys, matched in the hook.
    pub chords: Chords,
    /// Thread to wake when events are queued (jumpkey's main thread).
    pub main_thread_id: u32,
    /// Thread message posted to `main_thread_id` with each event
    /// (`wParam`/`lParam` 0). Drain with [`PickHook::drain`].
    pub wake_message: u32,
    /// The window in front when the pick started: another top-level
    /// window coming to the front cancels the pick.
    pub foreground: HWND,
    /// The pick starts from a hotkey just pressed, so a hotkey's key that
    /// reads as down is that press: its repeats and release are taken.
    /// False for a later search of the same pick (a menu step, a
    /// re-search): the hook took the hotkey key's release then, and
    /// Windows, which never saw it, still reads the key as down; taking
    /// it as held would keep the hook in until the key's next press, and
    /// take that press (the next hotkey).
    pub hotkey_pressed: bool,
}

/// What the hook tells the main thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickEvent {
    /// A key for the pick (Esc while searching, any key while labels
    /// show), with the Ctrl / Shift pressed since the hotkey.
    Key {
        /// The key.
        key: PickKey,
        /// Its modifier.
        modifier: PickModifier,
    },
    /// One of jumpkey's hotkeys.
    Hotkey(Hotkey),
    /// Something that closes the pick.
    Cancel(CancelBy),
}

/// A pick's input, from [`super::InputThread::enter_pick`]. Dropping it
/// ends the pick's input; the hooks stay until the keys the pick took
/// are released (at most 2 s), so the app never sees half a key.
pub struct PickHook {
    pub(super) link: Link,
    pub(super) mode: u64,
    pub(super) phase: Arc<AtomicU8>,
    pub(super) events: Receiver<(i64, PickEvent)>,
    pub(super) posted: Arc<AtomicU64>,
    pub(super) taken: Arc<AtomicU64>,
    pub(super) install_us: u64,
}

impl PickHook {
    /// Labels are about to show: call **before** showing them, so no
    /// key typed once they show reaches the app. `activated`: the
    /// overlay takes focus (an elevated target), so focus moving to any
    /// other window, the target included, cancels the pick (the hook
    /// can't see the target's keys, so labels would be stuck).
    pub fn set_picking(&self, activated: bool) {
        let code = if activated {
            PICKING_ACTIVATED
        } else {
            PICKING
        };
        self.phase.store(code, Ordering::Release);
    }

    /// Events posted since the last call, in order, each with the QPC
    /// time the hook saw it. Also tells the watchdog the main thread is
    /// alive.
    pub fn drain(&self) -> Vec<(i64, PickEvent)> {
        let posted = self.posted.load(Ordering::Acquire);
        let events = self.events.try_iter().collect();
        self.taken.store(posted, Ordering::Release);
        events
    }

    /// How long entering took on the input thread (telemetry
    /// `hook_install_us`).
    pub fn install_us(&self) -> u64 {
        self.install_us
    }
}

impl Drop for PickHook {
    fn drop(&mut self) {
        self.link.leave(self.mode);
    }
}

/// Phase codes: 0 searching (the initial value), then one of these.
const PICKING: u8 = 1;
const PICKING_ACTIVATED: u8 = 2;

/// What the input thread needs to build a [`PickState`].
pub(super) struct Setup {
    pub(super) chords: Chords,
    pub(super) out: Sender<(i64, PickEvent)>,
    pub(super) main_tid: u32,
    pub(super) wake: u32,
    pub(super) foreground: isize,
    pub(super) phase: Arc<AtomicU8>,
    pub(super) posted: Arc<AtomicU64>,
    pub(super) taken: Arc<AtomicU64>,
    pub(super) hotkey_pressed: bool,
}

impl Setup {
    /// Build the pick from the keys held right now. Called after the
    /// hooks are in and before the thread pumps again (see
    /// `scroll::Setup::into_state`).
    ///
    /// `carried`: keys the previous pick took that may still be down
    /// (the label key, when a stale element's re-search starts a few ms
    /// after it was typed); those still down stay taken.
    pub(super) fn into_state(self, carried: &[Key]) -> PickState {
        let held = held_mods();
        let mut tracker = KeyTracker::new();
        let mut filter = PickFilter::new(self.chords, held);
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
        // A hotkey's own key, if still down: its repeats and release are
        // taken instead of closing the pick or reaching the app.
        let chords = self.chords;
        let hotkeys = [
            chords.pick_element,
            chords.pick_window,
            chords.scroll,
            chords.open_settings,
        ];
        for chord in hotkeys
            .into_iter()
            .flatten()
            .filter(|_| self.hotkey_pressed)
        {
            if is_key_down(chord.key) {
                tracker.track(chord.key, true);
                filter.seed_held_key(chord.key);
            }
        }
        for &key in carried {
            if is_key_down(key) {
                tracker.track(key, true);
                filter.seed_held_key(key);
            }
        }
        PickState {
            filter,
            tracker,
            out: self.out,
            main_tid: self.main_tid,
            wake: self.wake,
            foreground: self.foreground,
            phase: self.phase,
            posted: self.posted,
            taken: self.taken,
            sent: 0,
            waiting_since: None,
            ended: false,
        }
    }
}

/// A running (or ending) pick, owned by the input thread.
pub(super) struct PickState {
    filter: PickFilter,
    tracker: KeyTracker,
    out: Sender<(i64, PickEvent)>,
    main_tid: u32,
    wake: u32,
    foreground: isize,
    phase: Arc<AtomicU8>,
    posted: Arc<AtomicU64>,
    taken: Arc<AtomicU64>,
    /// Events posted so far.
    sent: u64,
    /// When the oldest event the main thread hasn't taken was posted.
    waiting_since: Option<Instant>,
    /// The pick is over (left, or stalled): only releases of taken keys
    /// still matter.
    ended: bool,
}

impl PickState {
    fn phase(&self) -> Phase {
        match self.phase.load(Ordering::Acquire) {
            PICKING | PICKING_ACTIVATED => Phase::Picking,
            _ => Phase::Searching,
        }
    }

    /// Labels show on an overlay that took focus.
    fn post(&mut self, e: PickEvent) {
        if self.ended || self.out.send((now_qpc(), e)).is_err() {
            return;
        }
        if self.taken.load(Ordering::Acquire) == self.sent {
            self.waiting_since = Some(Instant::now());
        }
        self.sent += 1;
        self.posted.store(self.sent, Ordering::Release);
        // SAFETY: a message with no pointers in it.
        unsafe {
            let _ = PostThreadMessageW(self.main_tid, self.wake, WPARAM(0), LPARAM(0));
        }
    }

    /// The main thread has sat on posted input for too long: give the
    /// keyboard back and tell it (whenever it wakes) the pick is over.
    fn check_stall(&mut self) {
        if self.ended {
            return;
        }
        if self.taken.load(Ordering::Acquire) == self.sent {
            self.waiting_since = None;
            return;
        }
        if self.waiting_since.is_some_and(|t| t.elapsed() >= STALL) {
            tracing::warn!("main thread stalled; the pick lets keys through");
            self.post(PickEvent::Cancel(CancelBy::Stalled));
            self.end();
        }
    }

    /// The pick is over. Returns whether the hooks can go now (no taken
    /// key is still down).
    pub(super) fn end(&mut self) -> bool {
        self.ended = true;
        self.filter.exit();
        !self.filter.holding()
    }

    /// Keys this pick took whose release hasn't come yet.
    pub(super) fn taken_keys(&self) -> Vec<Key> {
        self.filter.taken_keys()
    }

    /// True once ended and every taken key is up.
    pub(super) fn drained(&self) -> bool {
        self.ended && !self.filter.holding()
    }

    /// A key event (not jumpkey's own). `true` = swallow it.
    pub(super) fn on_key(&mut self, info: &KBDLLHOOKSTRUCT) -> bool {
        self.check_stall();
        let (key, down) = key_from_ll(info);
        // Releases the hook missed (see `PickFilter::reconcile`). The real
        // key state shows the moment before this event.
        let missed: Vec<Key> = self
            .tracker
            .held_keys()
            .filter(|&k| !really_down(k))
            .collect();
        for k in missed {
            self.tracker.track(k, false);
        }
        self.filter.reconcile(really_down);
        let ev = self.tracker.track(key, down);
        let (verdict, emit) = self.filter.on_key(ev, self.phase());
        match emit {
            Some(Emit::Key(modifier)) => {
                let key = pick_key(info);
                self.post(PickEvent::Key { key, modifier });
            }
            Some(Emit::Hotkey(h)) => self.post(PickEvent::Hotkey(h)),
            Some(Emit::MaskAlt) => {
                send_masked_alt_release(info);
                return true;
            }
            None => {}
        }
        verdict == Verdict::Swallow
    }

    /// A mouse event (not jumpkey's own). Never swallowed.
    pub(super) fn on_mouse(&mut self, msg: u32) {
        match msg {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                // The click still reaches the app.
                self.post(PickEvent::Cancel(CancelBy::Click));
            }
            // The page scrolls under the labels: they'd point at the wrong
            // places.
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => self.post(PickEvent::Cancel(CancelBy::Wheel)),
            _ => {}
        }
    }

    /// `hwnd` came to the front (jumpkey's own windows don't report).
    /// Once an activated overlay holds the focus, any other window
    /// coming to the front cancels, even the target.
    pub(super) fn on_foreground(&mut self, hwnd: HWND) {
        let phase = self.phase.load(Ordering::Acquire);
        if foreground_cancels(phase, same_top_level(hwnd, self.foreground)) {
            self.post(PickEvent::Cancel(CancelBy::FocusLost));
        }
    }

    pub(super) fn on_lock(&mut self) {
        self.post(PickEvent::Cancel(CancelBy::Lock));
    }
}

/// Whether a window coming to the front cancels the pick, given the
/// phase code and whether that window is the pick's target. Normally only
/// another window does. Once an activated overlay (an elevated target)
/// shows the labels it holds the focus, so the target coming back (a
/// click inside it) cancels too: the overlay would no longer get the keys.
fn foreground_cancels(phase: u8, is_target: bool) -> bool {
    phase == PICKING_ACTIVATED || !is_target
}

/// QPC ticks now (the same clock as telemetry's milestones).
fn now_qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out-pointer; QPC can't fail on XP and later.
    unsafe {
        let _ = windows::Win32::System::Performance::QueryPerformanceCounter(&mut v);
    }
    v
}

/// Whether `key` is down right now (`GetAsyncKeyState`). Modifiers
/// count either side.
fn really_down(key: Key) -> bool {
    let vk = |v: VIRTUAL_KEY| unsafe { GetAsyncKeyState(v.0 as i32) } < 0;
    match key {
        Key::Named(NamedKey::Shift) => vk(VK_SHIFT),
        Key::Named(NamedKey::Ctrl) => vk(VK_CONTROL),
        Key::Named(NamedKey::Alt) => vk(VK_MENU),
        Key::Named(NamedKey::Meta) => vk(VK_LWIN) || vk(VK_RWIN),
        other => is_key_down(other),
    }
}

/// The pick key a hooked key event stands for: Esc, Backspace, or the
/// characters it types on the active layout and on QWERTY (the matcher
/// decides which one counts).
fn pick_key(info: &KBDLLHOOKSTRUCT) -> PickKey {
    if info.vkCode == VK_ESCAPE.0 as u32 {
        PickKey::Esc
    } else if info.vkCode == VK_BACK.0 as u32 {
        PickKey::Backspace
    } else {
        let (os, qwerty) = key_chars(info.vkCode, info.scanCode);
        PickKey::Char { os, qwerty }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_activated_overlay_cancels_when_the_target_comes_back() {
        const SEARCHING: u8 = 0;
        for (phase, is_target, cancels) in [
            (SEARCHING, true, false),
            (SEARCHING, false, true),
            (PICKING, true, false),
            (PICKING, false, true),
            (PICKING_ACTIVATED, true, true),
            (PICKING_ACTIVATED, false, true),
        ] {
            assert_eq!(
                foreground_cancels(phase, is_target),
                cancels,
                "phase {phase}, target {is_target}"
            );
        }
    }
}
