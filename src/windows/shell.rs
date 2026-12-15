//! The Windows side of the pick machine (roadmap step 6).
//!
//! [`Shell`] owns everything the main thread drives: the config and the
//! hint engine, the hotkeys and the tray, the pick overlay, scroll mode
//! and each pick's telemetry trace. It implements [`Ports`], so the
//! [`Driver`] hands it every [`Effect`] the machine decides on.
//!
//! The search and the action run on [`UiaWorker`], a thread that owns
//! the UI Automation backend; its replies wake the main loop with
//! [`WM_USER_UIA`]. The main thread never calls UI Automation, so it
//! keeps pumping messages while a slow app is walked. The window
//! picker's list (`EnumWindows`) and focus are quick and stay on the
//! main thread: those effects finish at once and hand their event back
//! to the driver.
//!
//! The main loop calls [`Shell::pump`] after every message: it hands the
//! driver the overlay's keys, the worker's replies, hotkeys and tray
//! clicks, until none are left. Thread messages are lost while a modal
//! loop runs (Settings, a message box), so nothing depends on them
//! arriving: they only wake the loop, and every source is a queue.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};

use anyhow::Context as _;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};

use crate::app::keys::Hotkey;
use crate::app::Input;
use crate::app::{
    element_hints, hint_anchor, id_for_slot, serve, slot_of, ActionPath, Command, Driver, Effect,
    Event, Hint, Job, Labeler, Outcome, PickContext, PickEnd, PickSummary, Ports, PreCheck, Reply,
    ReqId, Request, SearchRequest, Snapshot,
};
use crate::config::{Config, HintConfig, KeyboardConfig, ScopeMode};
use crate::keymap::{ScrollKeymap, ScrollKeysError};
use crate::model::{Element, Role};
use crate::scroll::{Chords, ExitReason, PickKind};
use crate::telemetry::PickTrace;
use crate::windows::hotkey::{HotkeyAction, HotkeyConflict, Hotkeys};
use crate::windows::input::pick::{PickConfig, PickEvent, PickHook};
use crate::windows::input::InputThread;
use crate::windows::overlay::{HintStyle, PickOverlay};
use crate::windows::scroll::indicator::Indicator;
use crate::windows::scroll::session::{FollowUp, ScrollSession, StartError};
use crate::windows::tray::{Tray, TrayCommand};
use crate::windows::window_picker::{self, TopLevelWindow};
use crate::windows::{notification, settings_window, startup, SharedCache, UiaHandle};
use crate::{tel_event, tel_record, tel_span};
use crate::{HintEngine, HintOrder};

/// Thread message from the UI Automation worker: a reply is queued.
/// (`WM_USER + 1` is the config reload, `+ 2` scroll mode, `+ 3` a
/// pick's input.)
pub const WM_USER_UIA: u32 = WM_USER + 4;

/// Thread message from the input thread: a pick's keys, hotkeys or
/// cancels are queued ([`PickHook::drain`]).
pub const WM_USER_INPUT: u32 = WM_USER + 3;

/// Thread message from scroll mode (on the input thread) and its
/// discovery worker:
/// effects or areas are queued.
pub const WM_USER_SCROLL: u32 = WM_USER + 2;

/// The handle table of a snapshot on the main thread: UI Automation
/// elements from the worker, or the window picker's window list.
pub enum Handles {
    /// An element search's elements.
    Uia(UiaHandle),
    /// The window picker's windows, by slot.
    Windows(Vec<TopLevelWindow>),
}

// ---------------------------------------------------------------------------
// The UI Automation worker
// ---------------------------------------------------------------------------

enum ToUia {
    Job(Job<UiaHandle>),
    MaxElements(usize),
}

/// The `jumpkey-uia` thread: owns a [`crate::windows::WindowsBackend`]
/// (and with it a UI Automation client in the MTA), runs searches and
/// actions in the order they're sent, and posts [`WM_USER_UIA`] to the
/// main thread after each reply.
pub struct UiaWorker {
    jobs: Sender<ToUia>,
    replies: Receiver<Reply<UiaHandle>>,
}

impl UiaWorker {
    /// Start the worker on the shared element cache. Fails if its UI
    /// Automation client can't be created.
    pub fn start(cache: SharedCache, max_elements: usize) -> anyhow::Result<Self> {
        // SAFETY: no preconditions.
        let main_thread = unsafe { GetCurrentThreadId() };
        let (jobs, job_rx) = mpsc::channel::<ToUia>();
        let (reply_tx, replies) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<anyhow::Result<()>>(1);
        std::thread::Builder::new()
            .name("jumpkey-uia".into())
            .spawn(move || {
                let mut backend =
                    match crate::windows::WindowsBackend::with_shared_cache(cache, max_elements) {
                        Ok(b) => {
                            let _ = ready_tx.send(Ok(()));
                            b
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                let mut reply = |r: Reply<UiaHandle>| {
                    if reply_tx.send(r).is_ok() {
                        // SAFETY: posting to a thread id; failure (the
                        // main thread has exited) is harmless.
                        unsafe {
                            let _ =
                                PostThreadMessageW(main_thread, WM_USER_UIA, WPARAM(0), LPARAM(0));
                        }
                    }
                };
                for msg in job_rx {
                    match msg {
                        ToUia::Job(job) => {
                            serve(&mut backend, [job], &mut reply);
                            // A cancelled pick's trace closes here, with
                            // the worker's last span under it.
                            crate::telemetry::log_finished();
                        }
                        ToUia::MaxElements(n) => backend.set_max_elements_global(n),
                    }
                }
            })
            .context("spawning the UI Automation worker")?;
        ready_rx
            .recv()
            .context("UI Automation worker exited during startup")??;
        Ok(Self { jobs, replies })
    }

    /// Queue a search or an action. `false` if the worker has stopped.
    fn send(&self, job: Job<UiaHandle>) -> bool {
        self.jobs.send(ToUia::Job(job)).is_ok()
    }

    fn set_max_elements(&self, n: usize) {
        let _ = self.jobs.send(ToUia::MaxElements(n));
    }

    fn try_recv(&self) -> Option<Reply<UiaHandle>> {
        self.replies.try_recv().ok()
    }
}

// ---------------------------------------------------------------------------
// Config-derived state
// ---------------------------------------------------------------------------

/// Per-process configuration the pickers need. Built from [`Config`]
/// at startup and on every reload, so a press doesn't re-parse strings.
pub struct Runtime {
    hint_engine: HintEngine,
    /// Windows layout the engine's alphabet was resolved against (see
    /// [`Shell::refresh_engine_for_layout`]).
    engine_layout_id: isize,
    element_style: HintStyle,
    window_style: HintStyle,
    /// Which set of windows the element picker enumerates (`[scope]`).
    scope_mode: ScopeMode,
    /// Which point the shortest element labels radiate out from.
    hint_order: HintOrder,
    /// Label only an open menu (`[experimental] label_only_menu`).
    label_only_menu: bool,
    /// Label the submenu a pick opens (`[menus] auto_reshow`).
    auto_reshow: bool,
}

impl Runtime {
    /// Build from `config`.
    pub fn new(config: &Config) -> Self {
        let (hint_engine, engine_layout_id) = build_hint_engine(&config.hints, &config.keyboard);
        Self {
            hint_engine,
            engine_layout_id,
            element_style: HintStyle::elements_from_config(&config.colors.element),
            window_style: HintStyle::windows_from_config(&config.colors.window),
            scope_mode: config.scope.mode,
            hint_order: config.hints.order,
            label_only_menu: config.experimental.label_only_menu,
            auto_reshow: config.menus.auto_reshow,
        }
    }

    /// The resolved alphabet's length (telemetry session record).
    pub fn alphabet_len(&self) -> usize {
        self.hint_engine.alphabet().len()
    }
}

/// Resolve the keyboard layout, build the alphabet through it, and
/// construct the [`HintEngine`]. Returns the engine plus the id of the
/// Windows layout it was built against.
///
/// Uses the most recently captured layout rather than re-reading the
/// foreground window: this also runs after Settings → Save, when
/// jumpkey's own window is in front and Windows may report a stale
/// layout. The hotkey path captures fresh first (see
/// [`Shell::refresh_engine_for_layout`]).
fn build_hint_engine(hints: &HintConfig, keyboard: &KeyboardConfig) -> (HintEngine, isize) {
    let layout_id = crate::windows::keyboard_layout::last_layout_id();
    let layout = resolve_layout(keyboard);
    let alphabet = crate::alphabet_presets::build_alphabet_for(hints, &layout, keyboard.geometry);
    tracing::debug!(%alphabet, "hint alphabet resolved");
    // Finger per alphabet character, via the key the user actually presses.
    let fingers = alphabet
        .chars()
        .map(|c| {
            layout
                .typing_key(c)
                .map_or(&[][..], |k| keyboard.geometry.fingers(k))
        })
        .collect();
    let engine = HintEngine::with_strategy(&alphabet, hints.strategy)
        .with_min_singles(hints.min_singles)
        .with_key_rule(hints.consecutive_keys, fingers);
    (engine, layout_id)
}

/// Common path for "we just registered hotkeys and one or more
/// failed". Surfacing through a notification rather than the log
/// matters because the failure is otherwise silent — the user just
/// sees their chord doing nothing.
pub fn notify_hotkey_conflicts(conflicts: &[HotkeyConflict]) {
    let body = conflicts
        .iter()
        .map(|c| format!("• {} ({}): {}", c.action, c.chord, c.reason))
        .collect::<Vec<_>>()
        .join("\n");
    notification::warn(
        "jumpkey: hotkey conflict",
        &format!(
            "Some hotkeys couldn't be registered:\n\n{body}\n\n\
            Open Settings to choose a different chord."
        ),
    );
}

/// The layout hint labels and key names use: the `layout` setting, where
/// `auto` reads the last captured Windows layout.
pub fn resolve_layout(keyboard: &KeyboardConfig) -> crate::Layout {
    let detected = match keyboard.layout {
        crate::LayoutChoice::Auto => crate::windows::keyboard_layout::detect(),
        _ => None,
    };
    crate::Layout::resolve(keyboard.layout, detected)
}

/// Tell the user `[scroll.keys]` can't be used. `outcome` says which keys
/// scroll mode uses instead.
fn notify_scroll_keys_error(error: &ScrollKeysError, outcome: &str) {
    notification::warn(
        "jumpkey: scroll keys not changed",
        &format!("{error}\n\n{outcome}. Fix config.toml and save it again to apply it."),
    );
}

/// Tell the user `config.toml` couldn't be read. `outcome` says what
/// jumpkey does instead ("Keeping your previous settings", …). The
/// error text comes from the TOML parser and names the line and column.
pub fn notify_config_error(error: &anyhow::Error, outcome: &str) {
    notification::warn(
        "jumpkey: config.toml has an error",
        &format!("{error:#}\n\n{outcome}. Fix the file and save it again to apply it."),
    );
}

// ---------------------------------------------------------------------------
// The shell
// ---------------------------------------------------------------------------

/// Everything the main thread drives (see the module docs).
pub struct Shell {
    config: Config,
    runtime: Runtime,
    hotkeys: Hotkeys,
    tray: Option<Tray>,
    cache: SharedCache,
    uia: UiaWorker,
    /// Keyboard and mouse hooks, installed per mode (scroll mode, a
    /// pick).
    input: InputThread,
    /// The live pick's input, from its search until its labels close.
    pick_input: Option<PickHook>,
    /// The pick `pick_input` belongs to. An older pick ending (its
    /// action replied after a new pick started) must not drop it.
    pick_input_req: Option<ReqId>,
    /// The live pick's target is elevated (the hooks can't see its
    /// keys), so its overlay takes focus. Set when its search starts.
    activate_overlay: bool,
    /// The window the last pick was for (see `begin_search`).
    pick_target: HWND,
    /// The last pick searched only an elevated window (scope: active
    /// window), so an empty result means jumpkey couldn't see inside it.
    searched_only_elevated: bool,
    /// The last pick searched only its target window (scope: active
    /// window).
    searched_only_target: bool,
    /// When the hook saw the pick input being handled (QPC), so
    /// `key_complete` is the key's time, not when the main loop got it.
    input_qpc: Option<i64>,
    overlay: PickOverlay,
    /// Trace of each pick from its hotkey to its end.
    traces: HashMap<ReqId, PickTrace>,
    /// The trace begun for a pick hotkey, until the machine names its
    /// request ([`Effect::BeginSearch`]).
    pending_trace: Option<PickTrace>,
    scroll: Option<ScrollSession>,
    /// Created on first use and kept.
    scroll_indicator: Option<Indicator>,
    /// Scroll mode's keys: `[scroll.keys]` as last resolved without an
    /// error (the defaults until then).
    scroll_keys: ScrollKeymap,
    /// The Windows layout `scroll_keys` was resolved for (see
    /// `start_scroll`).
    scroll_keys_layout: isize,
}

impl Shell {
    /// Take over the main thread's state.
    pub fn new(
        config: Config,
        runtime: Runtime,
        hotkeys: Hotkeys,
        tray: Option<Tray>,
        cache: SharedCache,
        uia: UiaWorker,
        input: InputThread,
    ) -> Self {
        let mut shell = Self {
            config,
            runtime,
            hotkeys,
            tray,
            cache,
            uia,
            input,
            pick_input: None,
            pick_input_req: None,
            activate_overlay: false,
            pick_target: HWND::default(),
            searched_only_elevated: false,
            searched_only_target: false,
            input_qpc: None,
            overlay: PickOverlay::new(),
            traces: HashMap::new(),
            pending_trace: None,
            scroll: None,
            scroll_indicator: None,
            scroll_keys: ScrollKeymap::default(),
            scroll_keys_layout: crate::windows::keyboard_layout::last_layout_id(),
        };
        if let Err(e) = shell.resolve_scroll_keys() {
            notify_scroll_keys_error(&e, "Scroll mode uses its default keys");
        }
        shell.start_menu_watch();
        shell
    }

    /// With `label_only_menu` on, start watching the keyboard focus for
    /// in-window menus (roadmap step 7b), so the first pick doesn't pay
    /// for it. Starting it again does nothing; it isn't stopped when the
    /// setting is turned off (it then costs a check per focus change).
    fn start_menu_watch(&self) {
        if self.runtime.label_only_menu {
            crate::windows::start_focus_watcher();
        }
    }

    /// Resolve `[scroll.keys]` through the current layout into
    /// `scroll_keys`. On an error `scroll_keys` stays as it was.
    fn resolve_scroll_keys(&mut self) -> Result<(), ScrollKeysError> {
        let names = &self.config.scroll.keys;
        self.scroll_keys = if names.is_empty() {
            ScrollKeymap::default()
        } else {
            ScrollKeymap::from_config(names, &resolve_layout(&self.config.keyboard))?
        };
        Ok(())
    }

    /// Hand the driver everything queued since the last call: the
    /// overlay's keys, the worker's replies, hotkeys and tray clicks.
    /// Repeats until all are empty (handling one can queue another).
    /// Tray commands the main loop handles itself (view log, quit) are
    /// returned.
    pub fn pump(&mut self, driver: &mut Driver<Handles>) -> Vec<TrayCommand> {
        let mut for_main = Vec::new();
        loop {
            let mut events: Vec<Event<Handles>> = Vec::new();
            let picked = self
                .pick_input
                .as_ref()
                .map(PickHook::drain)
                .unwrap_or_default();
            // Each handled at once, so `key_complete` (on HideLabels) gets
            // the time of the key that closed the labels.
            for (qpc, e) in picked {
                self.input_qpc = Some(qpc);
                match e {
                    PickEvent::Key { key, modifier } => {
                        driver.handle(Event::Input(Input::Key { key, modifier }), self)
                    }
                    PickEvent::Cancel(by) => driver.handle(Event::Input(Input::Cancel(by)), self),
                    PickEvent::Hotkey(h) => {
                        // A hotkey the hook took (RegisterHotKey never saw
                        // it): handled like one.
                        let action = match h {
                            Hotkey::PickElement => HotkeyAction::PickElement,
                            Hotkey::Scroll => HotkeyAction::ScrollMode,
                            Hotkey::Settings => HotkeyAction::OpenSettings,
                        };
                        let cmd = self.command_for(action, driver);
                        driver.handle(Event::Command(cmd), self);
                    }
                }
                self.input_qpc = None;
            }
            while let Some(reply) = self.uia.try_recv() {
                self.note_reply(&reply);
                events.push(reply_event(reply));
            }
            for action in self.hotkeys.poll_actions() {
                // Picks queue nothing: each command sees the machine as
                // the previous one left it.
                for e in events.drain(..) {
                    driver.handle(e, self);
                }
                let cmd = self.command_for(action, driver);
                driver.handle(Event::Command(cmd), self);
            }
            let tray_cmds = self
                .tray
                .as_ref()
                .map(Tray::poll_commands)
                .unwrap_or_default();
            for cmd in tray_cmds {
                match cmd {
                    TrayCommand::OpenSettings => events.push(Event::Command(Command::Settings)),
                    other => for_main.push(other),
                }
            }
            if events.is_empty() {
                return for_main;
            }
            for e in events {
                driver.handle(e, self);
            }
        }
    }

    /// Scroll mode's hook or discovery queued something: run it, and if
    /// the session ended, tell the driver (with what to do next).
    pub fn scroll_wake(&mut self, driver: &mut Driver<Handles>) {
        let Some(session) = self.scroll.as_mut() else {
            return;
        };
        let Some((reason, follow)) = session.on_wake(self.scroll_indicator.as_ref()) else {
            return;
        };
        if let Some(s) = self.scroll.take() {
            s.end(reason, self.scroll_indicator.as_ref());
        }
        let follow = follow.map(|f| match f {
            FollowUp::Pick(PickKind::Element) => HotkeyAction::PickElement,
            FollowUp::Pick(PickKind::Window) => HotkeyAction::PickWindow,
            FollowUp::Settings => HotkeyAction::OpenSettings,
        });
        let follow = follow.map(|a| self.command_for(a, driver));
        driver.handle(Event::ScrollEnded { follow }, self);
    }

    /// `config.toml` changed on disk: re-read it and apply it.
    pub fn reload_config(&mut self) {
        tracing::info!("config-file change detected, reloading");
        // A missing file means defaults (the user deleted it on purpose).
        // A file that doesn't parse keeps the current settings: applying
        // defaults would silently reset every live setting on a typo or
        // a half-written file (review #8).
        match Config::try_load() {
            Ok(loaded) => {
                let new_config = loaded.unwrap_or_default();
                if new_config != self.config {
                    self.apply_config(&new_config, /* announce = */ true);
                }
            }
            Err(e) => {
                tracing::warn!(error = ?e, "config file is invalid; keeping current settings");
                notify_config_error(&e, "Keeping your previous settings");
            }
        }
    }

    /// The command a hotkey stands for. A pick hotkey that will start a
    /// pick (not close the one showing) begins its trace here, and the
    /// context is captured now, while the user's window is in front.
    fn command_for(&mut self, action: HotkeyAction, driver: &Driver<Handles>) -> Command {
        tracing::debug!(
            ?action,
            state = driver.machine().state_name(),
            hook = self.pick_input.is_some(),
            "hotkey"
        );
        let kind = match action {
            HotkeyAction::PickElement => PickKind::Element,
            HotkeyAction::PickWindow => PickKind::Window,
            HotkeyAction::OpenSettings => return Command::Settings,
            HotkeyAction::ScrollMode => return Command::Scroll,
        };
        let mut search = SearchRequest {
            scope: self.runtime.scope_mode,
            ctx: PickContext::default(),
            fresh: false,
            menus: self.runtime.label_only_menu,
            follow_submenus: self.runtime.auto_reshow,
            menu_wait: None,
        };
        if driver.machine().live_kind() == Some(kind) {
            // Closes the pick that's showing: no trace, no context.
            return Command::Pick { kind, search };
        }
        // The other picker's labels may be up, on an elevated target's
        // overlay that took focus: the machine ends that pick when this
        // command reaches it, but the context and layout below would
        // read jumpkey's own window. Hide it first (the machine's
        // HideLabels is then a no-op). A no-activate overlay leaves the
        // focus where it was.
        // Focus goes back to the window behind it some time after the
        // hide, so the new pick is for the window the old one was for
        // rather than whatever `GetForegroundWindow` says right now.
        let mut front = None;
        if self.activate_overlay && self.overlay.is_shown() {
            self.overlay.hide();
            front = Some(self.pick_target);
        }
        let name = match kind {
            PickKind::Element => "element",
            PickKind::Window => "window",
        };
        let trace = PickTrace::begin(name, &self.runtime.scope_mode);
        {
            let _e = trace.enter();
            self.refresh_engine_for_layout();
            if kind == PickKind::Element {
                // Captured once so the search and the label order agree
                // even if focus moves during the walk.
                let _s = tel_span!("capture_ctx").entered();
                // SAFETY: no preconditions.
                let fg = front.unwrap_or_else(|| unsafe {
                    ::windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()
                });
                search.ctx = crate::windows::capture_context(fg);
            } else if let Some(w) = front.filter(|w| !w.0.is_null()) {
                // A window search reads nothing else from the context.
                search.ctx.target = Some(crate::app::WindowRef(crate::windows::hwnd_to_key(w)));
            }
        }
        if self.pending_trace.replace(trace).is_some() {
            tracing::debug!("a pick trace was begun but never started");
        }
        Command::Pick { kind, search }
    }

    /// Capture the current Windows layout (the overlay translates
    /// keystrokes through it) and, in `auto` layout mode, rebuild the
    /// engine if the user switched layouts since it was built, so the
    /// labels stay typeable.
    fn refresh_engine_for_layout(&mut self) {
        let span = tel_span!("refresh_layout", rebuilt = false).entered();
        let current = crate::windows::keyboard_layout::capture_active_layout();
        if self.config.keyboard.layout != crate::LayoutChoice::Auto
            || current == self.runtime.engine_layout_id
        {
            return;
        }
        tel_record!(span, "rebuilt", true);
        let (engine, id) = build_hint_engine(&self.config.hints, &self.config.keyboard);
        tracing::info!("keyboard layout changed; rebuilt hint alphabet");
        self.runtime.hint_engine = engine;
        self.runtime.engine_layout_id = id;
    }

    /// Record a search's queue and reply waits on its trace.
    fn note_reply(&self, reply: &Reply<UiaHandle>) {
        if let Reply::Searched { req, timing, .. } = reply {
            if let Some(trace) = self.traces.get(req) {
                let micros = |d: std::time::Duration| d.as_micros().min(u64::MAX as u128) as u64;
                trace.search_timing(micros(timing.queued), micros(timing.finished.elapsed()));
            }
        }
    }

    /// End `req`'s pick input, if the current one is its.
    fn drop_pick_input(&mut self, req: ReqId) {
        if self.pick_input_req == Some(req) {
            self.pick_input = None;
            self.pick_input_req = None;
        }
    }

    fn begin_search(&mut self, req: Request) -> Option<Event<Handles>> {
        // A re-search (the picked element was stale) or a menu step
        // continues its pick's trace; a new pick takes the one
        // `command_for` began.
        let new_pick = !self.traces.contains_key(&req.id);
        let trace = self.traces.entry(req.id).or_insert_with(|| {
            self.pending_trace.take().unwrap_or_else(|| {
                let name = match req.kind {
                    PickKind::Element => "element",
                    PickKind::Window => "window",
                };
                PickTrace::begin(name, &req.search.scope)
            })
        });
        let _e = trace.enter();
        // An element search starts first, so the worker walks while the
        // hooks go in; labels can't show before the hook does, since the
        // reply is handled on this thread after this returns.
        if req.kind == PickKind::Element {
            tel_event!("enum_start");
            if !self.uia.send(Job::search(&req, trace.span())) {
                return Some(Event::SearchDone {
                    req: req.id,
                    result: Err("the UI Automation worker has stopped".into()),
                });
            }
        }
        // Keys come from the hook from now on (Esc and the hotkeys while
        // searching; every key once labels show).
        self.pick_input = None;
        self.pick_input_req = None;
        // The window the pick is for: the one captured in the context
        // (element picks, so a re-search watches the same window as the
        // first search; and a window pick replacing a pick on an
        // activated overlay); else the foreground window now.
        let target = match req.search.ctx.target {
            Some(w) => crate::windows::hwnd_of(w),
            // SAFETY: no preconditions.
            None => unsafe { ::windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() },
        };
        self.pick_target = target;
        // An elevated target: the hook can't see its keys, so the overlay
        // takes focus once labels show. Until then (the search) its keys,
        // Esc included, go to the target unseen; a second Esc closes the
        // labels once they appear. Showing an empty overlay to take focus
        // earlier would make "visible" mean something else for these
        // picks.
        self.activate_overlay = crate::windows::elevation::target_is_elevated(target);
        trace.overlay_activated(self.activate_overlay);
        self.searched_only_target = req.search.scope == ScopeMode::ActiveWindow;
        self.searched_only_elevated = self.activate_overlay && self.searched_only_target;
        if self.activate_overlay {
            tracing::info!("elevated target: the overlay takes focus for this pick");
        }
        match self.input.enter_pick(PickConfig {
            chords: chords_of(&self.config),
            // SAFETY: no preconditions.
            main_thread_id: unsafe { GetCurrentThreadId() },
            wake_message: WM_USER_INPUT,
            foreground: target,
            hotkey_pressed: new_pick,
        }) {
            Ok(hook) => {
                trace.hook_installed(hook.install_us());
                // A step through the menus: the user is typing labels,
                // and a letter that reached the app now would pick one
                // of its menu items by its accelerator. Swallow keys as
                // if the labels showed (they are dropped meanwhile). Not
                // while only looking whether a menu opened: then the
                // pick may be over, and the keys are the app's.
                if req.search.menu_wait.is_some_and(|w| w.tentative.is_none()) {
                    hook.set_picking(self.activate_overlay);
                }
                self.pick_input = Some(hook);
                self.pick_input_req = Some(req.id);
            }
            Err(e) => {
                // An element search's reply then finds no live request
                // and is dropped.
                tracing::error!(error = ?e, "pick input unavailable");
                return Some(Event::SearchDone {
                    req: req.id,
                    result: Err(format!("keyboard hook: {e:#}")),
                });
            }
        }
        match req.kind {
            PickKind::Element => None,
            PickKind::Window => {
                let result = {
                    let _s = tel_span!("enum_windows").entered();
                    window_picker::enumerate_visible()
                };
                let result = result.map(window_snapshot).map_err(|e| format!("{e:#}"));
                Some(Event::SearchDone {
                    req: req.id,
                    result,
                })
            }
        }
    }

    fn perform(
        &mut self,
        req: ReqId,
        chosen: crate::app::Chosen<Handles>,
        action: crate::action::Action,
        check: PreCheck,
    ) -> Option<Event<Handles>> {
        let trace = self.traces.get(&req);
        let _e = trace.map(PickTrace::enter);
        if let Handles::Windows(list) = chosen.handle() {
            let outcome = match list.get(chosen.slot()) {
                // The window closed while its label showed. (A window
                // that moved is still the one picked.)
                Some(w) if check != PreCheck::Skip && !window_picker::exists(w.hwnd) => {
                    tracing::info!("picked window is gone; not focusing");
                    Outcome::Stale(crate::app::StaleReason::Gone)
                }
                Some(w) => {
                    tracing::info!("window selected — focusing");
                    match window_picker::focus(w.hwnd) {
                        Ok(()) => Outcome::Done(ActionPath::Focus),
                        Err(e) => Outcome::Failed(format!("{e:#}")),
                    }
                }
                None => Outcome::Failed("picked label has no window".into()),
            };
            tel_event!("action_done");
            return Some(Event::ActionDone { req, outcome });
        }
        tracing::info!(
            id = ?chosen.element().id,
            role = ?chosen.element().role,
            ?action,
            "element selected — performing"
        );
        let chosen = chosen.map_handle(|h| match h {
            Handles::Uia(u) => u,
            // Checked just above.
            Handles::Windows(_) => unreachable!("window handles are focused on the main thread"),
        });
        let span = trace
            .map(PickTrace::span)
            .unwrap_or_else(tracing::Span::none);
        if self
            .uia
            .send(Job::perform(req, chosen, action, check, span))
        {
            None
        } else {
            Some(Event::ActionDone {
                req,
                outcome: Outcome::Failed("the UI Automation worker has stopped".into()),
            })
        }
    }

    fn end_pick(&mut self, summary: PickSummary) {
        // Before any notification (a modal box): the hook stays only
        // until the keys the pick took are released. Only this pick's
        // own: another may have started while its action ran.
        self.drop_pick_input(summary.req);
        let trace = self.traces.remove(&summary.req);
        {
            let _e = trace.as_ref().map(PickTrace::enter);
            match &summary.end {
                PickEnd::Done(Outcome::Done(path)) => tracing::info!(?path, "pick done"),
                PickEnd::Done(Outcome::Stale(reason)) if summary.gave_up => {
                    tracing::warn!(
                        ?reason,
                        researches = summary.researches,
                        "picked element kept changing; gave up"
                    );
                    let what = match summary.kind {
                        PickKind::Element => "The element",
                        PickKind::Window => "The window",
                    };
                    notification::info(
                        "jumpkey",
                        &format!(
                            "{what} you picked kept moving or disappearing, so nothing was \
                             done. Try again once the page has settled."
                        ),
                    );
                }
                PickEnd::Done(Outcome::Stale(reason)) => {
                    tracing::info!(
                        ?reason,
                        "picked element was stale; not searching again, something else started"
                    )
                }
                PickEnd::Done(Outcome::Failed(error)) => tracing::warn!(%error, "perform failed"),
                PickEnd::Cancelled(by) => tracing::info!(by = by.as_str(), "pick cancelled"),
                PickEnd::Interrupted => tracing::info!("pick interrupted by exit"),
                PickEnd::Empty => match summary.kind {
                    // Only an admin (elevated) window was searched: Windows
                    // doesn't let a non-elevated process read its UI, so
                    // the search always comes back empty. Say why instead
                    // of nothing. Not for the wider scopes, where an admin
                    // window in front (full screen, say) would show this on
                    // every press.
                    PickKind::Element if self.searched_only_elevated => {
                        tracing::info!("no elements: the target window is elevated");
                        notification::info(
                            "jumpkey",
                            "This window is running as administrator, so jumpkey can't \
                             see inside it.\n\nThe window picker still works here. To \
                             pick elements in admin windows, run jumpkey as administrator.",
                        );
                    }
                    // Only a window that stopped responding was searched: the
                    // search skips it (or gave up on it) rather than wait.
                    PickKind::Element
                        if self.searched_only_target
                            && crate::windows::is_not_responding(self.pick_target) =>
                    {
                        tracing::info!("no elements: the target window is not responding");
                        notification::info(
                            "jumpkey",
                            "This window isn't responding, so jumpkey can't see inside \
                             it.\n\nThe window picker still works. Try again once the \
                             app responds.",
                        );
                    }
                    PickKind::Element => {
                        tracing::info!("no interactable elements in foreground window")
                    }
                    PickKind::Window => {
                        tracing::info!("no visible top-level windows");
                        notification::info("jumpkey", "No visible windows to pick from.");
                    }
                },
                PickEnd::Failed(error) => {
                    tracing::error!(kind = ?summary.kind, %error, "pick failed");
                    notification::error(
                        "jumpkey: action failed",
                        &format!(
                            "{:?} pick failed:\n{error}\n\nSee log for details.",
                            summary.kind
                        ),
                    );
                }
            }
        }
        if let Some(trace) = trace {
            trace.finish(&summary);
        }
    }

    fn start_scroll(&mut self) -> Option<Event<Handles>> {
        if self.scroll_indicator.is_none() {
            match Indicator::new() {
                Ok(i) => self.scroll_indicator = Some(i),
                Err(e) => tracing::warn!(error = ?e, "scroll indicator unavailable"),
            }
        }
        let chords = chords_of(&self.config);
        // Keys are named by characters, so they follow the target's
        // layout: re-resolve when it changed. (The defaults are
        // positions and need no layout.)
        if !self.config.scroll.keys.is_empty() {
            let layout = crate::windows::keyboard_layout::capture_active_layout();
            if layout != self.scroll_keys_layout {
                self.scroll_keys_layout = layout;
                if let Err(e) = self.resolve_scroll_keys() {
                    tracing::warn!(error = %e, "scroll keys don't fit this layout; keeping the previous ones");
                }
            }
        }
        // SAFETY: no preconditions.
        let main_thread = unsafe { GetCurrentThreadId() };
        match ScrollSession::start(
            &self.input,
            chords,
            self.scroll_keys.clone(),
            self.config.scroll.motion(),
            main_thread,
            WM_USER_SCROLL,
        ) {
            Ok(s) => {
                self.scroll = Some(s);
                return None;
            }
            Err(StartError::NoTarget) => {}
            Err(StartError::Elevated) => notification::info(
                "Scroll mode",
                "Scroll mode doesn't work in windows running as administrator.",
            ),
            Err(StartError::Failed(e)) => {
                tracing::error!(error = ?e, "scroll mode failed to start");
                notification::error("jumpkey: scroll mode failed", &format!("{e}"));
            }
        }
        Some(Event::ScrollEnded { follow: None })
    }

    fn stop_scroll(&mut self, reason: ExitReason) {
        if let Some(s) = self.scroll.take() {
            s.end(reason, self.scroll_indicator.as_ref());
        }
    }

    /// Open the Settings dialog (a modal loop of its own), capturing
    /// the user's keyboard layout first while their app is still in
    /// front, and apply what it saves. Hotkeys pressed while it was
    /// open are discarded.
    fn open_settings(&mut self) {
        crate::windows::keyboard_layout::capture_active_layout();
        match settings_window::show(&self.config) {
            Ok(Some(new_config)) => self.apply_config(&new_config, /* announce = */ true),
            Ok(None) => {}
            Err(e) => {
                tracing::error!(error = ?e, "settings window failed");
                notification::error("Couldn't open Settings", &format!("{e}"));
            }
        }
        let discarded = self.hotkeys.poll_actions().len();
        if discarded > 0 {
            tracing::info!(
                discarded,
                "hotkeys pressed while Settings was open were discarded"
            );
        }
    }

    /// Hot-apply a freshly loaded [`Config`] to every live subsystem
    /// without restarting. Called for the Settings dialog's Save and
    /// for the config watcher's file change.
    ///
    /// Steps, in dependency order:
    ///   1. Rebuild the [`HintEngine`], the styles, scope and order.
    ///   2. Push cache and max-elements settings to the search path
    ///      without recreating the UI Automation client.
    ///   3. Tear down the old [`Hotkeys`] *before* registering the new
    ///      ones (the OS hotkey table is per process, so re-registering
    ///      the same chord on top of itself would fail).
    ///   4. Sync the "launch at startup" registry entry.
    ///   5. Update the tray, a running scroll session, and the cached
    ///      `Config`.
    fn apply_config(&mut self, new_config: &Config, announce: bool) {
        self.runtime = Runtime::new(new_config);
        self.start_menu_watch();

        crate::cache::with_cache(&self.cache, |c| {
            c.reconfigure(
                new_config.performance.cache_ttl_ms,
                new_config.performance.enable_caching,
            )
        });
        self.uia.set_max_elements(new_config.scope.max_elements);

        // Dropping the old Hotkeys releases every chord it holds.
        if let Ok(empty) = Hotkeys::new() {
            drop(std::mem::replace(&mut self.hotkeys, empty));
        }
        match Hotkeys::register_from_config(&new_config.hotkeys) {
            Ok(outcome) => {
                self.hotkeys = outcome.hotkeys;
                if !outcome.conflicts.is_empty() {
                    notify_hotkey_conflicts(&outcome.conflicts);
                }
            }
            Err(e) => {
                tracing::error!(error = ?e, "re-registering hotkeys after reload failed");
                notification::error(
                    "jumpkey: hotkey reload failed",
                    &format!(
                        "{e}\n\nThe previous chords are no longer active. Open Settings to retry."
                    ),
                );
            }
        }

        // Best-effort: a registry write failure here is non-fatal;
        // everything else has already taken effect in-process.
        if let Err(e) = startup::set_enabled(new_config.startup.launch_at_startup) {
            tracing::warn!(error = ?e, "couldn't sync launch-at-startup registry entry");
        }
        if let Some(tray) = self.tray.as_mut() {
            tray.update_labels(&new_config.hotkeys);
        }
        // `[scroll]` reaches a running session too.
        if new_config.scroll != self.config.scroll {
            if let Some(s) = &self.scroll {
                s.set_motion(new_config.scroll.motion());
            }
        }
        let keys_changed = new_config.scroll.keys != self.config.scroll.keys
            || new_config.keyboard != self.config.keyboard;
        self.config = new_config.clone();
        // A running session keeps the keys it started with.
        if keys_changed {
            self.scroll_keys_layout = crate::windows::keyboard_layout::last_layout_id();
            if let Err(e) = self.resolve_scroll_keys() {
                notify_scroll_keys_error(&e, "Scroll mode keeps its previous keys");
            }
        }

        if announce {
            notification::info(
                "Settings applied",
                "Your changes are live now — no restart needed.",
            );
        }
    }
}

/// A window list as a snapshot: one element per window, in z-order.
/// Only the frames go in the elements (titles stay in the handle
/// table, for the labels' title pills).
fn window_snapshot(windows: Vec<TopLevelWindow>) -> Snapshot<Handles> {
    let elements = windows
        .iter()
        .enumerate()
        .map(|(slot, w)| Element {
            id: id_for_slot(slot),
            role: Role::Other,
            name: None,
            bounds: w.bounds,
        })
        .collect();
    Snapshot::new(elements, windows, false).map_handle(Handles::Windows)
}

impl Labeler<Handles> for Shell {
    fn label(&mut self, req: &Request, snapshot: &mut Snapshot<Handles>) -> Vec<Hint> {
        let trace = self.traces.get(&req.id);
        let _e = trace.map(PickTrace::enter);
        let hints = match req.kind {
            PickKind::Element => {
                // Reorder so the shortest labels land nearest the
                // configured anchor (window center / cursor), using the
                // scope the pick started with. Each element keeps its
                // slot, so label `i` still reaches element `i`.
                {
                    let _s = tel_span!("sort", n = snapshot.len()).entered();
                    if let Some(anchor) = hint_anchor(
                        self.runtime.hint_order,
                        req.search.scope,
                        &req.search.ctx,
                        snapshot.elements(),
                    ) {
                        snapshot.sort_by_proximity(anchor);
                    }
                }
                let _s = tel_span!("labels", n = snapshot.len()).entered();
                let labels = self.runtime.hint_engine.generate(snapshot.len());
                element_hints(snapshot.elements(), &labels)
            }
            PickKind::Window => {
                let labels = self.runtime.hint_engine.generate(snapshot.len());
                match snapshot.handle() {
                    Handles::Windows(list) => window_picker::window_hints(
                        snapshot
                            .elements()
                            .iter()
                            .filter_map(|e| list.get(slot_of(e.id))),
                        &labels,
                    ),
                    Handles::Uia(_) => Vec::new(),
                }
            }
        };
        tel_event!("labels_ready");
        tracing::info!(count = hints.len(), kind = ?req.kind, "showing labels");
        hints
    }
}

impl Ports<Handles> for Shell {
    fn apply(&mut self, effect: Effect<Handles>) -> Option<Event<Handles>> {
        match effect {
            Effect::BeginSearch(req) => {
                tracing::debug!(
                    req = req.id.0,
                    menu_wait = req.search.menu_wait.is_some(),
                    "search begins"
                );
                self.begin_search(req)
            }
            Effect::ShowLabels { req, kind, hints } => {
                let style = match kind {
                    PickKind::Element => self.runtime.element_style,
                    PickKind::Window => self.runtime.window_style,
                };
                let _e = self.traces.get(&req).map(PickTrace::enter);
                // Before the labels appear, so no key typed once they
                // show reaches the app.
                if let Some(p) = &self.pick_input {
                    p.set_picking(self.activate_overlay);
                }
                match self.overlay.show(hints, style, self.activate_overlay) {
                    Ok(()) => None,
                    Err(e) => Some(Event::LabelsFailed {
                        req,
                        error: format!("{e:#}"),
                    }),
                }
            }
            Effect::SetTyped { req, typed } => {
                let _e = self.traces.get(&req).map(PickTrace::enter);
                self.overlay.set_typed(&typed);
                None
            }
            Effect::HideLabels { req } => {
                let _e = self.traces.get(&req).map(PickTrace::enter);
                // The hook's time for the key (or click, wheel, window
                // change) that closed the labels; otherwise now (a
                // hotkey message, an action that failed to show).
                if let Some(at) = self.input_qpc {
                    tel_event!(at: at, "key_complete");
                } else {
                    tel_event!("key_complete");
                }
                self.overlay.hide();
                // The pick's keys are done (acting, or over). Inline, not
                // `drop_pick_input`: the trace above borrows `self.traces`.
                if self.pick_input_req == Some(req) {
                    self.pick_input = None;
                    self.pick_input_req = None;
                }
                None
            }
            Effect::Perform {
                req,
                chosen,
                action,
                check,
                ..
            } => self.perform(req, chosen, action, check),
            Effect::StartScroll => self.start_scroll(),
            Effect::StopScroll(reason) => {
                self.stop_scroll(reason);
                None
            }
            Effect::OpenSettings => {
                self.open_settings();
                None
            }
            Effect::EndPick(summary) => {
                self.end_pick(summary);
                None
            }
        }
    }
}

/// jumpkey's hotkeys as the hooks match them.
fn chords_of(config: &Config) -> Chords {
    let hk = &config.hotkeys;
    let chord = |s: &str| crate::windows::hotkey::chord_from_str(s).ok();
    Chords {
        scroll: chord(&hk.scroll_mode),
        pick_element: chord(&hk.pick_element),
        pick_window: chord(&hk.pick_window),
        open_settings: chord(&hk.open_settings),
    }
}

/// A worker reply as the driver's event, with its handle table wrapped
/// for the main thread.
fn reply_event(reply: Reply<UiaHandle>) -> Event<Handles> {
    match reply {
        Reply::Searched { req, result, .. } => Event::SearchDone {
            req,
            result: result.map(|s| s.map_handle(Handles::Uia)),
        },
        Reply::Performed { req, outcome, .. } => Event::ActionDone { req, outcome },
    }
}
