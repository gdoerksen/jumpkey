//! The `pick` root span and the real-usage timing recorded on it.
//!
//! One [`PickTrace`] per pick, from the hotkey to the pick's end. The
//! root span is never left entered: the main thread enters it while it
//! works on that pick (so the root's `cpu_cycles` count the main thread
//! only), and the UI Automation worker's spans name it as their parent,
//! so a search and an action on the worker land in the same trace.
//!
//! Besides timing the pick itself, each `pick` record answers "how do I
//! actually use the picker?":
//!
//! - `since_foreground_change_ms`: how long the target window had been
//!   in front when the hotkey arrived (the 500 ms cache only helps if
//!   this is often short).
//! - `since_last_pick_ms` and `same_window_as_last_pick`: repeat presses.
//! - `queue_ms`: how long `WM_HOTKEY` sat in the queue before the main
//!   loop picked it up.

use std::cell::Cell;
use std::sync::atomic::{AtomicI64, AtomicIsize, Ordering};

use tracing::field::Empty;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, CHILDID_SELF, EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_HOTKEY,
};

use super::clock::{private_bytes, process_cycles, qpc, qpc_us};
use super::{layer, machine, SessionInfo, TARGET};
use crate::app::{PickEnd, PickSummary};

/// HWND of the last foreground window seen by the hook.
static LAST_FG_HWND: AtomicIsize = AtomicIsize::new(0);
/// QPC time it came to the front; 0 = not seen since startup.
static LAST_FG_QPC: AtomicI64 = AtomicI64::new(0);

thread_local! {
    /// `(qpc, queue_ms)` of the `WM_HOTKEY` the main loop is handling.
    static HOTKEY: Cell<Option<(i64, u32)>> = const { Cell::new(None) };
    /// `(end qpc, foreground hwnd)` of the previous pick.
    static LAST_PICK: Cell<Option<(i64, isize)>> = const { Cell::new(None) };
}

/// Called by the main loop for every message, before dispatch. Stashes
/// the arrival time of a `WM_HOTKEY` so the pick it triggers can record
/// its queue time; any other message clears the stash, so a stale one
/// can't be attributed to a later pick.
pub fn note_message(message: u32, time: u32) {
    let v = (message == WM_HOTKEY).then(|| {
        // SAFETY: no preconditions.
        let now_tick = unsafe { GetTickCount() };
        (qpc(), now_tick.wrapping_sub(time))
    });
    HOTKEY.with(|h| h.set(v));
}

/// Root of one picker trace: created when the hotkey is handled,
/// written when [`PickTrace::finish`]ed (or dropped) and every worker
/// span under it has closed. Main thread only.
pub struct PickTrace {
    span: tracing::Span,
    foreground: isize,
    cycles_before: u64,
    finished: bool,
}

impl PickTrace {
    /// Start the trace for one hotkey press. `kind` is `element` or
    /// `window`.
    pub fn begin(kind: &'static str, scope: &dyn std::fmt::Debug) -> Self {
        let now = qpc();
        let cycles_before = process_cycles();
        // SAFETY: no preconditions.
        let foreground = unsafe { GetForegroundWindow() }.0 as isize;
        let (hotkey_qpc, queue_ms, hotkey_source) = match HOTKEY.with(|h| h.take()) {
            Some((q, ms)) => (q, Some(ms), "message"),
            None => (now, None, "dispatch"),
        };
        let fg_qpc = LAST_FG_QPC.load(Ordering::Relaxed);
        let since_fg = (fg_qpc != 0).then(|| qpc_us(fg_qpc, hotkey_qpc) / 1000);
        let last = LAST_PICK.with(|l| l.get());
        let since_last = last.map(|(end, _)| qpc_us(end, hotkey_qpc) / 1000);
        let same_window = last.map(|(_, hwnd)| hwnd == foreground);

        // An explicit root: a pick that starts while another's span is
        // entered (a hotkey that switches pickers) is still its own trace.
        let span = tracing::info_span!(
            target: TARGET,
            parent: None,
            "pick",
            kind,
            scope = ?scope,
            count = Empty,
            outcome = Empty,
            cancel_by = Empty,
            modifier = Empty,
            keystrokes = Empty,
            backspaces = Empty,
            from_cache = Empty,
            menu_source = Empty,
            search_queue_us = Empty,
            reply_us = Empty,
            hook_install_us = Empty,
            overlay_activated = Empty,
            overlay_px = Empty,
            researches = Empty,
            submenus = Empty,
            menu_backs = Empty,
            hotkey_source,
            queue_ms,
            since_foreground_change_ms = since_fg,
            since_last_pick_ms = since_last,
            same_window_as_last_pick = same_window,
            process_cpu_cycles = Empty,
            private_bytes_before = private_bytes(),
            private_bytes_after = Empty,
        );
        span.in_scope(|| {
            tracing::info!(target: TARGET, milestone = "hotkey", at_qpc = hotkey_qpc);
        });
        Self {
            span,
            foreground,
            cycles_before,
            finished: false,
        }
    }

    /// The root span, as the parent of the worker's spans.
    pub fn span(&self) -> tracing::Span {
        self.span.clone()
    }

    /// Make the root current on this (the main) thread while the guard
    /// lives: spans and milestones created meanwhile join this trace.
    pub fn enter(&self) -> tracing::span::Entered<'_> {
        self.span.enter()
    }

    /// The search's wait for the worker (`search_queue_us`) and its
    /// reply's wait for the main loop (`reply_us`).
    pub fn search_timing(&self, queue_us: u64, reply_us: u64) {
        self.span.record("search_queue_us", queue_us);
        self.span.record("reply_us", reply_us);
    }

    /// Record how long installing the pick's keyboard and mouse hooks
    /// took on the input thread.
    pub fn hook_installed(&self, micros: u64) {
        self.span.record("hook_install_us", micros);
    }

    /// Record whether the overlay takes focus (an elevated target).
    pub fn overlay_activated(&self, yes: bool) {
        self.span.record("overlay_activated", yes);
    }

    /// Record how the pick ended. The record is written once every
    /// worker span under it has closed too.
    pub fn finish(mut self, summary: &PickSummary) {
        let s = &self.span;
        s.record("outcome", summary.end.as_str());
        if let PickEnd::Cancelled(by) = summary.end {
            s.record("cancel_by", by.as_str());
        }
        s.record("count", summary.count as u64);
        s.record("from_cache", summary.from_cache);
        if let Some(m) = summary.menu {
            s.record("menu_source", m.as_str());
        }
        s.record("keystrokes", summary.keys);
        s.record("backspaces", summary.backspaces);
        s.record("researches", summary.researches);
        s.record("submenus", summary.submenus);
        s.record("menu_backs", summary.menu_backs);
        if let Some(m) = summary.modifier {
            s.record("modifier", m.as_str());
        }
        self.finished = true;
    }
}

impl Drop for PickTrace {
    fn drop(&mut self) {
        if !self.finished {
            self.span.record("outcome", "error");
        }
        self.span.record(
            "process_cpu_cycles",
            process_cycles().saturating_sub(self.cycles_before),
        );
        self.span.record("private_bytes_after", private_bytes());
        LAST_PICK.with(|l| l.set(Some((qpc(), self.foreground))));
        // Closing the root (if no worker span still holds it) makes the
        // layer write the trace.
        drop(std::mem::replace(&mut self.span, tracing::Span::none()));
        log_finished();
    }
}

/// Log the one-line summary of a trace this thread just finished, if
/// any. The main thread does it when a pick ends; the worker calls it
/// after each job, for the traces whose last span closes there.
pub fn log_finished() {
    if let Some(summary) = layer::take_summary() {
        // Explicit target: this module's default target
        // (`jumpkey::telemetry::pick`) is filtered out of the log along
        // with the telemetry spans.
        tracing::info!(target: "jumpkey", "{summary}");
    }
}

/// Handle from [`start`]: unhooks the foreground tracker when dropped.
pub struct Started {
    hook: Option<HWINEVENTHOOK>,
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(h) = self.hook.take() {
            // SAFETY: hook handle from SetWinEventHook on this thread.
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    }
}

/// Start foreground tracking (call on the main thread, which pumps
/// messages) and write the `session` record from a background thread.
pub fn start(info: SessionInfo) -> Started {
    // SAFETY: no preconditions.
    let fg = unsafe { GetForegroundWindow() }.0 as isize;
    LAST_FG_HWND.store(fg, Ordering::Relaxed);
    // SAFETY: out-of-context hook with a valid callback; the callback
    // only touches atomics.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let hook = (!hook.is_invalid()).then_some(hook);
    if hook.is_none() {
        tracing::warn!("telemetry: foreground hook failed; since_foreground_change_ms unavailable");
    }

    if let Some(shared) = layer::global() {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("telemetry-session".into())
            .spawn(move || {
                let rec = machine::session_record(shared.session(), &info);
                shared.write_line(&rec);
            });
    }
    Started { hook }
}

/// Foreground-change hook. Only counts a change when the window differs
/// from the last one seen: when the overlay closes, Windows hands focus
/// back to the app it covered, and that event (from the app's process,
/// so not filtered by `WINEVENT_SKIPOWNPROCESS`) must not reset the
/// clock.
unsafe extern "system" fn foreground_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.0.is_null() {
        return;
    }
    record_foreground(hwnd.0 as isize, qpc());
}

/// Serializes tests that touch the foreground statics.
#[cfg(test)]
pub(super) static TEST_FG_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(super) fn record_foreground(hwnd: isize, at: i64) {
    if LAST_FG_HWND.swap(hwnd, Ordering::Relaxed) != hwnd {
        LAST_FG_QPC.store(at, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::layer::tests::capture;

    #[test]
    fn foreground_return_to_same_window_keeps_the_clock() {
        let _lock = TEST_FG_LOCK.lock();
        record_foreground(0x1111, 100);
        record_foreground(0x2222, 200);
        assert_eq!(LAST_FG_QPC.load(Ordering::Relaxed), 200);
        // Overlay closes, focus returns to the same window: not a switch.
        record_foreground(0x2222, 300);
        assert_eq!(LAST_FG_QPC.load(Ordering::Relaxed), 200);
        record_foreground(0x1111, 400);
        assert_eq!(LAST_FG_QPC.load(Ordering::Relaxed), 400);
    }

    #[test]
    fn pick_records_usage_and_keys() {
        use crate::app::{CancelBy, PickModifier, ReqId};
        use crate::scroll::PickKind;
        let summary = |end, keys| PickSummary {
            req: ReqId(1),
            kind: PickKind::Element,
            end,
            count: 12,
            from_cache: true,
            menu: Some(crate::app::MenuKind::InWindow),
            keys,
            backspaces: 1,
            modifier: Some(PickModifier::None),
            researches: 1,
            gave_up: false,
            submenus: 1,
            menu_backs: 0,
        };
        let lines = capture(|| {
            note_message(WM_HOTKEY, unsafe { GetTickCount() });
            PickTrace::begin("element", &"ActiveWindow").finish(&summary(
                PickEnd::Done(crate::app::Outcome::Done(crate::app::ActionPath::Invoke)),
                2,
            ));
            // A non-hotkey message clears the stash.
            note_message(0, 0);
            PickTrace::begin("element", &"ActiveWindow")
                .finish(&summary(PickEnd::Cancelled(CancelBy::Hotkey), 0));
            let _p = PickTrace::begin("window", &"ActiveWindow");
            // Dropped without finishing → "error".
        });
        assert_eq!(lines.len(), 3);
        let a = &lines[0]["attributes"];
        assert_eq!(a["kind"], "element");
        assert_eq!(a["count"], 12);
        assert_eq!(a["outcome"], "picked");
        assert_eq!(a["keystrokes"], 2);
        assert_eq!(a["backspaces"], 1);
        assert_eq!(a["from_cache"], true);
        assert_eq!(a["menu_source"], "in_window");
        assert_eq!(a["researches"], 1);
        assert_eq!(a["submenus"], 1);
        assert_eq!(a["menu_backs"], 0);
        assert_eq!(a["modifier"], "none");
        assert_eq!(a["hotkey_source"], "message");
        assert!(a["queue_ms"].is_u64());
        assert!(a.get("cancel_by").is_none());
        assert_eq!(lines[0]["events"][0]["name"], "hotkey");

        let b = &lines[1]["attributes"];
        assert_eq!(b["outcome"], "cancelled");
        assert_eq!(b["cancel_by"], "hotkey");
        assert_eq!(b["hotkey_source"], "dispatch");
        assert!(b.get("queue_ms").is_none());

        let c = &lines[2]["attributes"];
        assert_eq!(c["kind"], "window");
        assert_eq!(c["outcome"], "error");
        assert!(c["since_last_pick_ms"].is_i64());
        assert_eq!(c["same_window_as_last_pick"], true);
    }

    #[test]
    fn a_pick_begun_inside_another_is_its_own_trace() {
        let lines = capture(|| {
            let a = PickTrace::begin("element", &"ActiveWindow");
            let entered = a.enter();
            let b = PickTrace::begin("window", &"ActiveWindow");
            drop(entered);
            drop(a);
            drop(b);
        });
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0]["trace_id"], lines[1]["trace_id"]);
    }

    #[test]
    fn worker_spans_join_the_trace_and_root_cpu_is_main_only() {
        let lines = capture(|| {
            let p = PickTrace::begin("element", &"ActiveWindow");
            let parent = p.span();
            let dispatch = tracing::dispatcher::get_default(|d| d.clone());
            std::thread::spawn(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    let _s = crate::tel_span!(parent: &parent, "search_job").entered();
                    crate::tel_event!("elements_ready");
                    let start = std::time::Instant::now();
                    while start.elapsed() < std::time::Duration::from_millis(30) {
                        std::hint::black_box(0u64);
                    }
                })
            })
            .join()
            .unwrap();
            drop(p);
        });
        assert_eq!(lines.len(), 1);
        let rec = &lines[0];
        let job = &rec["spans"][0];
        assert_eq!(job["name"], "search_job");
        assert_eq!(job["parent"], 0);
        assert_ne!(job["thread"], rec["thread"]);
        assert!(rec["cpu_cycles"].as_u64().unwrap() < job["cpu_cycles"].as_u64().unwrap());
        let names: Vec<_> = rec["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].clone())
            .collect();
        assert_eq!(names, ["hotkey", "elements_ready"]);
    }
}
