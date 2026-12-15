//! Scroll mode's platform-free core (#54): what each key does, and how a
//! held key turns into smooth motion.
//!
//! Two pure pieces, both driven by the Windows shell
//! (`crate::windows::scroll`):
//!
//! - [`ScrollMode`] decides, for every key event the keyboard hook sees,
//!   whether the key is swallowed or passed to the app ([`Verdict`]) and
//!   what should happen ([`Effect`]). It runs inside the hook callback, so
//!   it never blocks and never calls the OS.
//! - [`Motion`] turns key presses and releases into "lines to scroll this
//!   tick": a tap scrolls exactly one step; a held key glides after a
//!   short delay, ramping up to full speed, and eases out on release.
//!   Time comes from the caller, so the OS auto-repeat rate never matters.
//!
//! Owner decisions (2026-11-22) encoded here:
//! - Unused plain keys (Shift counts as plain) are swallowed; three in a
//!   row end the mode.
//! - Chords with Ctrl, Alt or Meta pass through to the app, except
//!   jumpkey's own hotkeys and Ctrl+N / Ctrl+P.
//! - A lone Alt tap passes through but is masked so the app doesn't
//!   switch into menu-bar mode.

use std::collections::HashSet;

use crate::input::{Chord, Key, KeyEvent, KeyTracker, Mods, NamedKey};
use crate::keyboard::{PhysKey, Row};
use crate::keymap::{ScrollAction, ScrollKeymap, SCROLL_KEY_G};
use crate::model::Bounds;

/// One scrollable region of the target window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// Screen rectangle, physical pixels.
    pub bounds: Bounds,
    /// Can scroll horizontally.
    pub can_h: bool,
    /// Can scroll vertically.
    pub can_v: bool,
}

/// A scroll direction (`h j k l` by default, see [`ScrollKeymap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Dir {
    Left,
    Down,
    Up,
    Right,
}

impl Dir {
    const ALL: [Dir; 4] = [Dir::Left, Dir::Down, Dir::Up, Dir::Right];

    fn index(self) -> usize {
        self as usize
    }

    /// Unit vector: `+x` = scroll right, `+y` = scroll down (content moves
    /// up, like Page Down).
    fn unit(self) -> (f64, f64) {
        match self {
            Dir::Left => (-1.0, 0.0),
            Dir::Down => (0.0, 1.0),
            Dir::Up => (0.0, -1.0),
            Dir::Right => (1.0, 0.0),
        }
    }
}

/// A jump within the active area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Jump {
    Top,
    Bottom,
    HalfUp,
    HalfDown,
}

/// Which picker a pick hotkey pressed during scroll mode asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum PickKind {
    Element,
    Window,
}

/// Why scroll mode ended (telemetry `exit_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Esc.
    Esc,
    /// The scroll hotkey again.
    Hotkey,
    /// A mouse button press.
    Click,
    /// Three unused keys in a row.
    UnusedKeys,
    /// Another window came to the foreground.
    Foreground,
    /// A pick hotkey: the pick runs next.
    Pick,
    /// The Settings hotkey: Settings opens next.
    Settings,
    /// Session locked or the desktop switched.
    Lock,
    /// jumpkey is exiting.
    Quit,
}

impl ExitReason {
    /// Whitelist-friendly telemetry string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Esc => "esc",
            Self::Hotkey => "hotkey",
            Self::Click => "click",
            Self::UnusedKeys => "unused_keys",
            Self::Foreground => "foreground",
            Self::Pick => "pick",
            Self::Settings => "settings",
            Self::Lock => "lock",
            Self::Quit => "quit",
        }
    }
}

/// What the hook does with the event it is holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Let it reach the app.
    Pass,
    /// Eat it.
    Swallow,
}

/// Something the shell should do in response to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// A direction key went down or up. `fast` = Shift held at the press.
    KeyMotion {
        /// Which direction.
        dir: Dir,
        /// Press or release.
        down: bool,
        /// Shift held.
        fast: bool,
    },
    /// Shift went down or up while scroll mode is on.
    Fast(bool),
    /// Jump within the active area.
    Jump(Jump),
    /// Make area `i` the active one.
    SelectArea(usize),
    /// End scroll mode.
    Exit(ExitReason),
    /// Run a picker (after an `Exit(Pick)`).
    RunPick(PickKind),
    /// Open Settings (after an `Exit(Settings)`).
    OpenSettings,
    /// A lone Alt tap is being released: inject a no-op key first so the
    /// app sees Alt+key, not an Alt tap (which opens the menu bar).
    MaskAlt,
}

/// jumpkey's own hotkeys, matched inside the hook while scroll mode runs
/// (passing them to `RegisterHotKey` would close menus, spike #34).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Chords {
    /// The scroll mode hotkey (toggles the mode off).
    pub scroll: Option<Chord>,
    /// Element picker.
    pub pick_element: Option<Chord>,
    /// Window picker.
    pub pick_window: Option<Chord>,
    /// Settings. Matched so Settings doesn't open while the session is
    /// still swallowing keys.
    pub open_settings: Option<Chord>,
}

/// Unused keys in a row that end the mode.
pub const UNUSED_KEYS_TO_EXIT: u8 = 3;

const fn phys(row: Row, col: i8) -> Key {
    Key::Phys(PhysKey::new(row, col))
}

// The fixed keys. The rebindable ones (directions, half page) are in
// `ScrollMode::keys`.
const KEY_G: Key = Key::Phys(SCROLL_KEY_G);
const KEY_N: Key = phys(Row::Bottom, 5);
const KEY_P: Key = phys(Row::Top, 9);

/// `1`–`9` on the number row → area index `0`–`8`.
fn digit_index(key: Key) -> Option<usize> {
    match key {
        Key::Phys(PhysKey {
            row: Row::Number,
            col,
        }) if (0..=8).contains(&col) => Some(col as usize),
        _ => None,
    }
}

fn taken_if(taken: bool) -> Verdict {
    if taken {
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

/// Key decisions for one scroll mode session. Lives on the input thread.
#[derive(Debug, Clone)]
pub struct ScrollMode {
    areas: Vec<Area>,
    active: usize,
    chords: Chords,
    /// The rebindable keys.
    keys: ScrollKeymap,
    /// Direction keys currently held (pressed in this session).
    held: [bool; 4],
    pending_g: bool,
    unused_streak: u8,
    /// Keys whose press was swallowed: their repeats and release are
    /// swallowed too.
    swallowed: HashSet<Key>,
    /// Keys already down when the session started whose press reached
    /// Windows (the hotkey's own key): their repeats are swallowed, their
    /// release passes, so Windows doesn't keep reading the key as down.
    held_before: HashSet<Key>,
    /// An Alt press seen in this session with nothing after it yet.
    alt_alone: bool,
    /// Ctrl / Alt / Meta held since before the session (the hotkey's own
    /// modifiers) and not released yet. They don't make a key a command
    /// chord: `Ctrl+Alt+J`, then `k` with Ctrl+Alt still down, scrolls.
    stale: Mods,
    fast: bool,
    exited: bool,
}

impl ScrollMode {
    /// A new session. `held` is the real modifier state when the mode
    /// started (the hotkey's own Ctrl+Alt are usually still down).
    pub fn new(chords: Chords, keys: ScrollKeymap, held: Mods) -> Self {
        Self {
            areas: Vec::new(),
            active: 0,
            chords,
            keys,
            held: [false; 4],
            pending_g: false,
            unused_streak: 0,
            swallowed: HashSet::new(),
            held_before: HashSet::new(),
            alt_alone: false,
            stale: Mods {
                shift: false,
                ..held
            },
            fast: held.shift,
            exited: false,
        }
    }

    /// `key` was already held when the session started (the hotkey's own
    /// key, whose press Windows saw): its auto-repeats are swallowed, so
    /// holding the hotkey a little long doesn't toggle the mode straight
    /// off. Its release passes: Windows saw the press, and taking the
    /// release would leave the key reading as down until its next press.
    /// The caller also feeds it to its `KeyTracker` as a press, so repeats
    /// are flagged.
    pub fn seed_held_key(&mut self, key: Key) {
        self.held_before.insert(key);
    }

    /// `key`'s press was swallowed by the mode before this one (a pick
    /// whose label key is still down), and its release hasn't come yet:
    /// its repeats and release stay swallowed. Seeded whatever the real
    /// key state says, which reads a key whose press was swallowed as up.
    /// The caller also feeds it to its `KeyTracker` as a press.
    pub fn seed_taken_key(&mut self, key: Key) {
        self.held_before.remove(&key);
        self.swallowed.insert(key);
    }

    /// The keys whose press was swallowed and whose release hasn't come
    /// yet. A mode that starts while this one drains seeds them, so their
    /// repeats and releases stay swallowed.
    pub fn taken_keys(&self) -> Vec<Key> {
        self.swallowed.iter().copied().collect()
    }

    /// True while a key whose repeats the mode swallows is still down:
    /// after the mode ends, the input thread keeps its hook until they're
    /// all up, so their releases don't reach the app.
    pub fn holding(&self) -> bool {
        !self.swallowed.is_empty() || !self.held_before.is_empty()
    }

    /// The session is over from the main thread's side (its handle was
    /// dropped): like [`Self::exit`], but with nobody left to tell. Only
    /// repeats and releases of keys already taken are taken from now on.
    pub fn end(&mut self) {
        self.exited = true;
        self.alt_alone = false;
    }

    /// Forget a release of a [`Self::seed_held_key`] key that the hook
    /// can't have seen (it was on its way when the hook went in), once
    /// `is_down` (the real key state) says the key is up, so its next
    /// press toggles the mode instead of looking like a repeat. Call
    /// before each event: the real state is then right for every key but
    /// the event's own. Keys whose press was swallowed are left alone
    /// (Windows never saw them go down, so they always read as up).
    pub fn reconcile(&mut self, tracker: &mut KeyTracker, is_down: impl Fn(Key) -> bool) {
        let missed: Vec<Key> = self
            .held_before
            .iter()
            .copied()
            .filter(|&k| !is_down(k))
            .collect();
        for k in missed {
            self.held_before.remove(&k);
            tracker.track(k, false);
        }
    }

    /// The known areas.
    pub fn areas(&self) -> &[Area] {
        &self.areas
    }

    /// Index of the active area.
    pub fn active(&self) -> usize {
        self.active
    }

    /// True once an [`Effect::Exit`] was produced. Every later event
    /// passes, except the repeats and release of a key whose press was
    /// swallowed (no orphan key-ups reach the app).
    pub fn has_exited(&self) -> bool {
        self.exited
    }

    /// Replace the area list (discovery finished) and set the active one.
    pub fn on_areas(&mut self, areas: Vec<Area>, active: usize) {
        self.active = active.min(areas.len().saturating_sub(1));
        self.areas = areas;
    }

    /// End the session from outside the keyboard (click, foreground
    /// change, lock). Returns the effects to run (empty if already ended).
    pub fn exit(&mut self, reason: ExitReason) -> Vec<Effect> {
        if self.exited {
            return Vec::new();
        }
        self.exited = true;
        vec![Effect::Exit(reason)]
    }

    /// Decide what to do with one key event.
    pub fn on_key(&mut self, ev: KeyEvent) -> (Verdict, Vec<Effect>) {
        if self.exited {
            let verdict = match (ev.down, ev.repeat) {
                (false, _) => {
                    self.held_before.remove(&ev.key);
                    taken_if(self.swallowed.remove(&ev.key))
                }
                (true, true) => taken_if(self.repeat_taken(ev.key)),
                _ => Verdict::Pass,
            };
            return (verdict, Vec::new());
        }
        if ev.key.is_modifier() {
            return (Verdict::Pass, self.on_modifier(ev));
        }
        self.alt_alone = false;

        if !ev.down {
            let mut fx = Vec::new();
            if let Some(dir) = self.dir_of(ev.key) {
                if std::mem::take(&mut self.held[dir.index()]) {
                    fx.push(Effect::KeyMotion {
                        dir,
                        down: false,
                        fast: self.fast,
                    });
                }
            }
            // The hotkey's key: Windows saw its press, so it sees the
            // release too.
            self.held_before.remove(&ev.key);
            return (taken_if(self.swallowed.remove(&ev.key)), fx);
        }
        if ev.repeat {
            // Auto-repeat: Motion has its own clock, so repeats only need
            // the same verdict as the first press. The hotkey's key
            // repeats silently.
            return (taken_if(self.repeat_taken(ev.key)), Vec::new());
        }

        let (verdict, fx) = self.on_press(ev);
        if verdict == Verdict::Swallow {
            self.swallowed.insert(ev.key);
        }
        (verdict, fx)
    }

    /// A repeat of `key` is swallowed: its press was, or it's the
    /// hotkey's key held since before the session.
    fn repeat_taken(&self, key: Key) -> bool {
        self.swallowed.contains(&key) || self.held_before.contains(&key)
    }

    fn dir_of(&self, key: Key) -> Option<Dir> {
        self.keys.action_for(key).and_then(ScrollAction::dir)
    }

    fn on_modifier(&mut self, ev: KeyEvent) -> Vec<Effect> {
        let mut fx = Vec::new();
        let is_alt = ev.key == Key::Named(NamedKey::Alt);
        if ev.down {
            if !ev.repeat {
                // Only an Alt pressed in this session can be a lone tap;
                // the entry chord's Alt was pressed before the hook.
                self.alt_alone = is_alt;
            }
        } else {
            match ev.key {
                Key::Named(NamedKey::Ctrl) => self.stale.ctrl = false,
                Key::Named(NamedKey::Alt) => self.stale.alt = false,
                Key::Named(NamedKey::Meta) => self.stale.meta = false,
                _ => {}
            }
            if is_alt && std::mem::take(&mut self.alt_alone) {
                fx.push(Effect::MaskAlt);
            } else {
                self.alt_alone = false;
            }
        }
        if ev.key == Key::Named(NamedKey::Shift) && ev.mods.shift != self.fast {
            self.fast = ev.mods.shift;
            fx.push(Effect::Fast(self.fast));
        }
        fx
    }

    fn on_press(&mut self, ev: KeyEvent) -> (Verdict, Vec<Effect>) {
        let pending_g = std::mem::take(&mut self.pending_g);

        if let Some(c) = self.chords.scroll {
            if c.matches(&ev) {
                return (Verdict::Swallow, self.exit(ExitReason::Hotkey));
            }
        }
        if self.chords.pick_element.is_some_and(|c| c.matches(&ev)) {
            let mut fx = self.exit(ExitReason::Pick);
            fx.push(Effect::RunPick(PickKind::Element));
            return (Verdict::Swallow, fx);
        }
        if self.chords.pick_window.is_some_and(|c| c.matches(&ev)) {
            // Passed on to RegisterHotKey, which ends scroll mode and
            // starts the window picker through the main loop: the hotkey
            // message is what lets jumpkey bring the picked window to the
            // front (see `app::keys::PickFilter`).
            return (Verdict::Pass, vec![]);
        }
        if self.chords.open_settings.is_some_and(|c| c.matches(&ev)) {
            let mut fx = self.exit(ExitReason::Settings);
            fx.push(Effect::OpenSettings);
            return (Verdict::Swallow, fx);
        }

        // Modifiers held over from the hotkey don't count.
        let m = Mods {
            shift: ev.mods.shift,
            ctrl: ev.mods.ctrl && !self.stale.ctrl,
            alt: ev.mods.alt && !self.stale.alt,
            meta: ev.mods.meta && !self.stale.meta,
        };
        if m.ctrl || m.alt || m.meta {
            let ctrl_only = m.ctrl && !m.alt && !m.meta && !m.shift;
            if ctrl_only && (ev.key == KEY_N || ev.key == KEY_P) {
                self.unused_streak = 0;
                let fx = self.step_area(ev.key == KEY_N);
                return (Verdict::Swallow, fx);
            }
            return (Verdict::Pass, Vec::new());
        }

        let shift = ev.mods.shift;
        let fx = match (ev.key, self.keys.action_for(ev.key)) {
            (_, Some(ScrollAction::HalfDown)) => Some(vec![Effect::Jump(Jump::HalfDown)]),
            (_, Some(ScrollAction::HalfUp)) => Some(vec![Effect::Jump(Jump::HalfUp)]),
            (_, Some(action)) => {
                let dir = action.dir().unwrap_or(Dir::Down);
                self.held[dir.index()] = true;
                Some(vec![Effect::KeyMotion {
                    dir,
                    down: true,
                    fast: self.fast,
                }])
            }
            (key, None) => self.on_fixed_key(key, shift, pending_g),
        };
        match fx {
            Some(fx) => {
                self.unused_streak = 0;
                (Verdict::Swallow, fx)
            }
            None => {
                self.unused_streak += 1;
                if self.unused_streak >= UNUSED_KEYS_TO_EXIT {
                    return (Verdict::Swallow, self.exit(ExitReason::UnusedKeys));
                }
                (Verdict::Swallow, Vec::new())
            }
        }
    }

    /// A press of a key the keymap doesn't bind. `None` = an unused key.
    fn on_fixed_key(&mut self, key: Key, shift: bool, pending_g: bool) -> Option<Vec<Effect>> {
        Some(match key {
            Key::Named(NamedKey::Esc) => self.exit(ExitReason::Esc),
            KEY_G if shift => vec![Effect::Jump(Jump::Bottom)],
            KEY_G if pending_g => vec![Effect::Jump(Jump::Top)],
            KEY_G => {
                self.pending_g = true;
                Vec::new()
            }
            Key::Named(NamedKey::Tab) => self.step_area(!shift),
            Key::Named(NamedKey::Down) => self.step_area(true),
            Key::Named(NamedKey::Up) => self.step_area(false),
            k if digit_index(k).is_some() => {
                let i = digit_index(k).unwrap_or(0);
                if i < self.areas.len() {
                    self.active = i;
                    vec![Effect::SelectArea(i)]
                } else {
                    Vec::new()
                }
            }
            _ => return None,
        })
    }

    fn step_area(&mut self, forward: bool) -> Vec<Effect> {
        let n = self.areas.len();
        if n == 0 {
            return Vec::new();
        }
        self.active = if forward {
            (self.active + 1) % n
        } else {
            (self.active + n - 1) % n
        };
        vec![Effect::SelectArea(self.active)]
    }
}

// ---------------------------------------------------------------------------
// Areas
// ---------------------------------------------------------------------------

/// Smallest area (each side, physical pixels) worth a Tab stop or badge.
pub const MIN_AREA_SIDE: i32 = 48;

/// Most areas a session offers (digits `1`–`9`).
pub const MAX_AREAS: usize = 9;

/// Where the session's first (instant) area came from (telemetry
/// `first_from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstFrom {
    /// The nearest scrollable ancestor of the element under the cursor.
    Point,
    /// The nearest scrollable ancestor of the focused element.
    Focus,
    /// No scrollable element found: the window's client area.
    Window,
}

impl FirstFrom {
    /// Whitelist-friendly telemetry string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Point => "point",
            Self::Focus => "focus",
            Self::Window => "window",
        }
    }
}

/// The part of `b` inside `clip`, if any.
fn clip_to(b: Bounds, clip: Bounds) -> Option<Bounds> {
    let x0 = b.x.max(clip.x);
    let y0 = b.y.max(clip.y);
    let x1 = (b.x + b.width).min(clip.x + clip.width);
    let y1 = (b.y + b.height).min(clip.y + clip.height);
    (x1 > x0 && y1 > y0).then(|| Bounds {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Turn discovered areas into the session's list and pick the active one.
///
/// - Each area is clipped to `window`; ones that end up smaller than
///   [`MIN_AREA_SIDE`] or can't scroll are dropped, and duplicates (same
///   rectangle) are merged.
/// - Sorted in reading order (top to bottom, then left to right) and cut
///   to [`MAX_AREAS`].
/// - `first` (the instant area) is the active one. If discovery didn't
///   find it (a plain-div scroller Chromium doesn't expose, or the window
///   fallback), it is kept at the front so the user stays where they
///   started.
pub fn arrange_areas(found: Vec<Area>, window: Bounds, first: Option<Area>) -> (Vec<Area>, usize) {
    let mut areas: Vec<Area> = Vec::new();
    for a in found {
        if !(a.can_h || a.can_v) {
            continue;
        }
        let Some(bounds) = clip_to(a.bounds, window) else {
            continue;
        };
        if bounds.width < MIN_AREA_SIDE || bounds.height < MIN_AREA_SIDE {
            continue;
        }
        if let Some(dup) = areas.iter_mut().find(|x| x.bounds == bounds) {
            dup.can_h |= a.can_h;
            dup.can_v |= a.can_v;
            continue;
        }
        areas.push(Area { bounds, ..a });
    }
    areas.sort_by_key(|a| (a.bounds.y, a.bounds.x));
    areas.truncate(MAX_AREAS);

    let Some(first) = first else {
        return (areas, 0);
    };
    let first_bounds = clip_to(first.bounds, window).unwrap_or(first.bounds);
    if let Some(i) = areas.iter().position(|a| a.bounds == first_bounds) {
        return (areas, i);
    }
    areas.insert(
        0,
        Area {
            bounds: first_bounds,
            ..first
        },
    );
    areas.truncate(MAX_AREAS);
    (areas, 0)
}

// ---------------------------------------------------------------------------
// Motion
// ---------------------------------------------------------------------------

/// Tuning for [`Motion`]. Distances are in lines (the shell converts
/// through the OS "lines per wheel notch" setting).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionConfig {
    /// Lines one tap scrolls.
    pub step: f64,
    /// Glide speed while held, lines per second.
    pub speed: f64,
    /// Speed and step multiplier while Shift is held.
    pub fast_multiplier: f64,
    /// A key held this long (ms) starts gliding.
    pub hold_ms: f64,
    /// Time (ms) to ramp from 0 to full glide speed.
    pub ramp_ms: f64,
    /// Time (ms) the tap step is spread over.
    pub pulse_ms: f64,
    /// Time (ms) to ease from full speed to 0 after release.
    pub ease_out_ms: f64,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            step: 3.0,
            speed: 40.0,
            fast_multiplier: 3.0,
            hold_ms: 150.0,
            ramp_ms: 150.0,
            pulse_ms: 80.0,
            ease_out_ms: 80.0,
        }
    }
}

impl MotionConfig {
    /// Clamp every value to a sane range (config input is untrusted).
    pub fn clamped(self) -> Self {
        let c = |v: f64, lo: f64, hi: f64, def: f64| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                def
            }
        };
        let d = Self::default();
        Self {
            step: c(self.step, 0.25, 100.0, d.step),
            speed: c(self.speed, 1.0, 2000.0, d.speed),
            fast_multiplier: c(self.fast_multiplier, 1.0, 20.0, d.fast_multiplier),
            hold_ms: c(self.hold_ms, 0.0, 2000.0, d.hold_ms),
            ramp_ms: c(self.ramp_ms, 1.0, 2000.0, d.ramp_ms),
            pulse_ms: c(self.pulse_ms, 1.0, 1000.0, d.pulse_ms),
            ease_out_ms: c(self.ease_out_ms, 1.0, 2000.0, d.ease_out_ms),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DirState {
    held: bool,
    pressed_at: f64,
    /// Total lines of the current tap pulse, and how much was delivered.
    pulse_total: f64,
    pulse_done: f64,
    pulse_start: f64,
    /// Current glide velocity, lines/s.
    v: f64,
    /// Deceleration after release, lines/s².
    decel: f64,
}

/// Smooth scrolling state for all four directions.
///
/// Call [`Motion::press`] / [`Motion::release`] on key edges and
/// [`Motion::advance`] every tick; `advance` returns the lines to scroll
/// since the previous call as `(dx, dy)`.
#[derive(Debug, Clone)]
pub struct Motion {
    cfg: MotionConfig,
    dirs: [DirState; 4],
    fast: bool,
    last: Option<f64>,
}

/// Ease-in-out (smoothstep) on `0..=1`.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Motion {
    /// Idle motion with the given tuning.
    pub fn new(cfg: MotionConfig) -> Self {
        Self {
            cfg: cfg.clamped(),
            dirs: [DirState::default(); 4],
            fast: false,
            last: None,
        }
    }

    /// Replace the tuning (config hot-reload). Takes effect from the next
    /// tick.
    pub fn set_config(&mut self, cfg: MotionConfig) {
        self.cfg = cfg.clamped();
    }

    /// Shift went down or up.
    pub fn set_fast(&mut self, fast: bool) {
        self.fast = fast;
    }

    fn mult(&self) -> f64 {
        if self.fast {
            self.cfg.fast_multiplier
        } else {
            1.0
        }
    }

    /// A direction key went down at `now_ms`.
    pub fn press(&mut self, dir: Dir, now_ms: f64) {
        if self.last.is_none() {
            self.last = Some(now_ms);
        }
        let step = self.cfg.step * self.mult();
        let d = &mut self.dirs[dir.index()];
        if d.held {
            return;
        }
        d.held = true;
        d.decel = 0.0;
        if d.v > 0.0 {
            // Pressed again while still easing out: carry on gliding from
            // the current speed (ramping back up now) instead of coasting
            // for `hold_ms` or adding a step on top.
            d.pressed_at = now_ms - self.cfg.hold_ms;
            return;
        }
        // Whatever was left of an earlier pulse is still delivered.
        let leftover = d.pulse_total - d.pulse_done;
        d.pressed_at = now_ms;
        d.pulse_total = step + leftover.max(0.0);
        d.pulse_done = 0.0;
        d.pulse_start = now_ms;
    }

    /// Scroll `lines` in `dir`, animated like a tap (over `pulse_ms`),
    /// without holding a key: half-page and top/bottom jumps when the
    /// area has no ScrollPattern.
    pub fn impulse(&mut self, dir: Dir, lines: f64, now_ms: f64) {
        if !(lines.is_finite() && lines > 0.0) {
            return;
        }
        if self.last.is_none() {
            self.last = Some(now_ms);
        }
        let d = &mut self.dirs[dir.index()];
        let leftover = (d.pulse_total - d.pulse_done).max(0.0);
        d.pulse_total = lines + leftover;
        d.pulse_done = 0.0;
        d.pulse_start = now_ms;
    }

    /// A direction key went up.
    pub fn release(&mut self, dir: Dir) {
        let ease_out = self.cfg.ease_out_ms / 1000.0;
        let d = &mut self.dirs[dir.index()];
        if !d.held {
            return;
        }
        d.held = false;
        d.decel = d.v / ease_out;
    }

    /// Stop everything at once (mode exit).
    pub fn stop(&mut self) {
        self.dirs = [DirState::default(); 4];
        self.last = None;
    }

    /// True when nothing is moving or pending, so the engine can stop
    /// ticking.
    pub fn is_idle(&self) -> bool {
        self.dirs
            .iter()
            .all(|d| !d.held && d.v == 0.0 && d.pulse_done >= d.pulse_total)
    }

    /// Lines to scroll since the previous call, `(dx, dy)`.
    pub fn advance(&mut self, now_ms: f64) -> (f64, f64) {
        let last = self.last.unwrap_or(now_ms);
        let dt = ((now_ms - last) / 1000.0).max(0.0);
        self.last = Some(now_ms);
        let cfg = self.cfg;
        let target_v = cfg.speed * self.mult();
        let ramp_s = cfg.ramp_ms / 1000.0;
        let (mut dx, mut dy) = (0.0, 0.0);
        for dir in Dir::ALL {
            let d = &mut self.dirs[dir.index()];
            let mut lines = 0.0;

            // Tap pulse.
            if d.pulse_done < d.pulse_total {
                let t = (now_ms - d.pulse_start) / cfg.pulse_ms;
                let pos = d.pulse_total * ease(t);
                lines += pos - d.pulse_done;
                d.pulse_done = pos;
                if t >= 1.0 {
                    d.pulse_done = d.pulse_total;
                }
            }

            // Glide.
            let v0 = d.v;
            if d.held {
                if now_ms - d.pressed_at >= cfg.hold_ms {
                    // Move toward the target so that a full change takes
                    // `ramp_ms`: 0 → speed on a hold, speed ⇄ fast when
                    // Shift changes mid-hold.
                    let rate = target_v.max(d.v) / ramp_s;
                    d.v = if d.v < target_v {
                        (d.v + rate * dt).min(target_v)
                    } else {
                        (d.v - rate * dt).max(target_v)
                    };
                }
            } else if d.v > 0.0 {
                d.v = (d.v - d.decel * dt).max(0.0);
            }
            lines += (v0 + d.v) / 2.0 * dt;

            let (ux, uy) = dir.unit();
            dx += ux * lines;
            dy += uy * lines;
        }
        if self.is_idle() {
            self.last = None;
        }
        (dx, dy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{KeyTracker, Mods};

    const ESC: Key = Key::Named(NamedKey::Esc);
    const TAB: Key = Key::Named(NamedKey::Tab);
    const SHIFT: Key = Key::Named(NamedKey::Shift);
    const CTRL: Key = Key::Named(NamedKey::Ctrl);
    const ALT: Key = Key::Named(NamedKey::Alt);
    const KEY_H: Key = phys(Row::Home, 5);
    const KEY_J: Key = phys(Row::Home, 6);
    const KEY_K: Key = phys(Row::Home, 7);
    const KEY_L: Key = phys(Row::Home, 8);
    const KEY_D: Key = phys(Row::Home, 2);
    const KEY_U: Key = phys(Row::Top, 6);
    const KEY_X: Key = phys(Row::Bottom, 1);
    const KEY_C: Key = phys(Row::Bottom, 2);
    const KEY_1: Key = phys(Row::Number, 0);
    const KEY_3: Key = phys(Row::Number, 2);
    const SPACE: Key = Key::Named(NamedKey::Space);

    fn area(i: i32) -> Area {
        Area {
            bounds: Bounds {
                x: i * 100,
                y: 0,
                width: 100,
                height: 100,
            },
            can_h: false,
            can_v: true,
        }
    }

    fn chords() -> Chords {
        let ca = Mods {
            ctrl: true,
            alt: true,
            ..Mods::NONE
        };
        Chords {
            scroll: Some(Chord {
                mods: ca,
                key: KEY_J,
            }),
            pick_element: Some(Chord {
                mods: Mods {
                    ctrl: true,
                    shift: true,
                    ..Mods::NONE
                },
                key: SPACE,
            }),
            pick_window: Some(Chord {
                mods: ca,
                key: SPACE,
            }),
            open_settings: Some(Chord {
                mods: Mods {
                    ctrl: true,
                    shift: true,
                    ..Mods::NONE
                },
                key: phys(Row::Bottom, 7), // ","
            }),
        }
    }

    /// A session plus a key tracker, as the input thread holds them.
    struct Rig {
        mode: ScrollMode,
        t: KeyTracker,
    }

    impl Rig {
        fn new() -> Self {
            Self::with_keys(ScrollKeymap::default())
        }
        fn with_keys(keys: ScrollKeymap) -> Self {
            let mut mode = ScrollMode::new(chords(), keys, Mods::NONE);
            mode.on_areas(vec![area(0), area(1), area(2)], 0);
            Self {
                mode,
                t: KeyTracker::new(),
            }
        }
        fn ev(&mut self, key: Key, down: bool) -> (Verdict, Vec<Effect>) {
            let e = self.t.track(key, down);
            self.mode.on_key(e)
        }
        fn tap(&mut self, key: Key) -> (Verdict, Vec<Effect>, Verdict) {
            let (v, fx) = self.ev(key, true);
            let (up, _) = self.ev(key, false);
            (v, fx, up)
        }
    }

    #[test]
    fn hjkl_press_and_release_drive_motion_and_are_swallowed() {
        let mut r = Rig::new();
        for (key, dir) in [
            (KEY_H, Dir::Left),
            (KEY_J, Dir::Down),
            (KEY_K, Dir::Up),
            (KEY_L, Dir::Right),
        ] {
            let (v, fx) = r.ev(key, true);
            assert_eq!(v, Verdict::Swallow);
            assert_eq!(
                fx,
                vec![Effect::KeyMotion {
                    dir,
                    down: true,
                    fast: false
                }]
            );
            let (v, fx) = r.ev(key, true);
            assert_eq!((v, fx.len()), (Verdict::Swallow, 0), "repeat");
            let (v, fx) = r.ev(key, false);
            assert_eq!(v, Verdict::Swallow);
            assert_eq!(
                fx,
                vec![Effect::KeyMotion {
                    dir,
                    down: false,
                    fast: false
                }]
            );
        }
    }

    #[test]
    fn held_directions_combine() {
        let mut r = Rig::new();
        r.ev(KEY_J, true);
        let (_, fx) = r.ev(KEY_L, true);
        assert!(matches!(
            fx[0],
            Effect::KeyMotion {
                dir: Dir::Right,
                down: true,
                ..
            }
        ));
        let (_, fx) = r.ev(KEY_J, false);
        assert!(matches!(
            fx[0],
            Effect::KeyMotion {
                dir: Dir::Down,
                down: false,
                ..
            }
        ));
    }

    #[test]
    fn shift_reports_fast_and_passes() {
        let mut r = Rig::new();
        let (v, fx) = r.ev(SHIFT, true);
        assert_eq!((v, fx), (Verdict::Pass, vec![Effect::Fast(true)]));
        let (_, fx) = r.ev(KEY_J, true);
        assert_eq!(
            fx,
            vec![Effect::KeyMotion {
                dir: Dir::Down,
                down: true,
                fast: true
            }]
        );
        let (_, fx) = r.ev(SHIFT, false);
        assert_eq!(fx, vec![Effect::Fast(false)]);
    }

    #[test]
    fn jumps() {
        let mut r = Rig::new();
        assert_eq!(r.tap(KEY_D).1, vec![Effect::Jump(Jump::HalfDown)]);
        assert_eq!(r.tap(KEY_U).1, vec![Effect::Jump(Jump::HalfUp)]);
        assert_eq!(r.tap(KEY_G).1, vec![]);
        assert_eq!(r.tap(KEY_G).1, vec![Effect::Jump(Jump::Top)]);
        r.ev(SHIFT, true);
        assert_eq!(r.tap(KEY_G).1, vec![Effect::Jump(Jump::Bottom)]);
    }

    #[test]
    fn another_key_cancels_pending_g() {
        let mut r = Rig::new();
        r.tap(KEY_G);
        r.tap(KEY_D);
        assert_eq!(r.tap(KEY_G).1, vec![], "first g again");
    }

    #[test]
    fn area_switching() {
        let mut r = Rig::new();
        assert_eq!(r.tap(TAB).1, vec![Effect::SelectArea(1)]);
        assert_eq!(
            r.tap(Key::Named(NamedKey::Down)).1,
            vec![Effect::SelectArea(2)]
        );
        assert_eq!(r.tap(TAB).1, vec![Effect::SelectArea(0)], "wraps");
        assert_eq!(
            r.tap(Key::Named(NamedKey::Up)).1,
            vec![Effect::SelectArea(2)]
        );
        r.ev(SHIFT, true);
        assert_eq!(r.tap(TAB).1, vec![Effect::SelectArea(1)], "Shift+Tab");
        r.ev(SHIFT, false);
        assert_eq!(r.tap(KEY_1).1, vec![Effect::SelectArea(0)]);
        assert_eq!(r.tap(KEY_3).1, vec![Effect::SelectArea(2)]);
        assert_eq!(r.mode.active(), 2);
    }

    #[test]
    fn ctrl_n_and_p_switch_areas_and_are_swallowed() {
        let mut r = Rig::new();
        r.ev(CTRL, true);
        let (v, fx, up) = r.tap(KEY_N);
        assert_eq!(
            (v, fx, up),
            (
                Verdict::Swallow,
                vec![Effect::SelectArea(1)],
                Verdict::Swallow
            )
        );
        assert_eq!(r.tap(KEY_P).1, vec![Effect::SelectArea(0)]);
    }

    #[test]
    fn digit_beyond_areas_or_before_discovery_does_nothing() {
        let mut r = Rig::new();
        r.mode.on_areas(Vec::new(), 0);
        let (v, fx, _) = r.tap(KEY_3);
        assert_eq!((v, fx), (Verdict::Swallow, vec![]));
        assert_eq!(r.tap(TAB).1, vec![]);
    }

    #[test]
    fn esc_exits_and_then_everything_passes() {
        let mut r = Rig::new();
        let (v, fx) = r.ev(ESC, true);
        assert_eq!(
            (v, fx),
            (Verdict::Swallow, vec![Effect::Exit(ExitReason::Esc)])
        );
        assert!(r.mode.has_exited());
        assert_eq!(r.ev(KEY_J, true).0, Verdict::Pass);
        assert!(r.mode.exit(ExitReason::Click).is_empty(), "exits once");
    }

    #[test]
    fn three_unused_keys_in_a_row_exit() {
        let mut r = Rig::new();
        assert_eq!(r.tap(KEY_X), (Verdict::Swallow, vec![], Verdict::Swallow));
        assert_eq!(r.tap(KEY_C).1, vec![]);
        assert_eq!(r.tap(KEY_X).1, vec![Effect::Exit(ExitReason::UnusedKeys)]);
    }

    #[test]
    fn bound_key_resets_the_unused_streak() {
        let mut r = Rig::new();
        r.tap(KEY_X);
        r.tap(KEY_X);
        r.tap(KEY_D);
        r.tap(KEY_X);
        assert_eq!(r.tap(KEY_X).1, vec![], "streak restarted after d");
        assert_eq!(r.tap(KEY_X).1, vec![Effect::Exit(ExitReason::UnusedKeys)]);
    }

    #[test]
    fn shift_plus_unused_letter_counts_as_unused() {
        let mut r = Rig::new();
        r.ev(SHIFT, true);
        r.tap(KEY_X);
        r.tap(KEY_X);
        assert_eq!(r.tap(KEY_X).1, vec![Effect::Exit(ExitReason::UnusedKeys)]);
    }

    #[test]
    fn command_chords_pass_and_leave_the_streak_alone() {
        let mut r = Rig::new();
        r.tap(KEY_X);
        r.tap(KEY_X);
        r.ev(CTRL, true);
        assert_eq!(
            r.tap(KEY_C),
            (Verdict::Pass, vec![], Verdict::Pass),
            "Ctrl+C"
        );
        r.ev(CTRL, false);
        r.ev(ALT, true);
        assert_eq!(r.tap(TAB).0, Verdict::Pass, "Alt+Tab");
        r.ev(ALT, false);
        assert_eq!(r.tap(KEY_X).1, vec![Effect::Exit(ExitReason::UnusedKeys)]);
    }

    #[test]
    fn scroll_hotkey_exits() {
        let mut r = Rig::new();
        r.ev(CTRL, true);
        r.ev(ALT, true);
        let (v, fx) = r.ev(KEY_J, true);
        assert_eq!(
            (v, fx),
            (Verdict::Swallow, vec![Effect::Exit(ExitReason::Hotkey)])
        );
    }

    #[test]
    fn the_element_hotkey_exits_then_runs_the_pick() {
        let mut r = Rig::new();
        for m in [CTRL, SHIFT] {
            r.ev(m, true);
        }
        let (v, fx) = r.ev(SPACE, true);
        assert_eq!(v, Verdict::Swallow);
        assert_eq!(
            fx,
            vec![
                Effect::Exit(ExitReason::Pick),
                Effect::RunPick(PickKind::Element)
            ]
        );
    }

    #[test]
    fn the_window_hotkey_passes_through_to_windows() {
        let mut r = Rig::new();
        for m in [CTRL, ALT] {
            r.ev(m, true);
        }
        assert_eq!(r.ev(SPACE, true), (Verdict::Pass, vec![]));
    }

    #[test]
    fn lone_alt_tap_is_masked_but_passes() {
        let mut r = Rig::new();
        assert_eq!(r.ev(ALT, true), (Verdict::Pass, vec![]));
        assert_eq!(r.ev(ALT, false), (Verdict::Pass, vec![Effect::MaskAlt]));
    }

    #[test]
    fn alt_with_another_key_is_not_masked() {
        let mut r = Rig::new();
        r.ev(ALT, true);
        r.tap(TAB);
        assert_eq!(r.ev(ALT, false), (Verdict::Pass, vec![]));
        r.ev(CTRL, true);
        r.ev(ALT, true);
        r.ev(CTRL, false);
        assert_eq!(r.ev(ALT, false).1, vec![], "Ctrl came after Alt");
    }

    #[test]
    fn releasing_the_entry_chord_is_not_a_lone_alt() {
        // The hotkey's Ctrl+Alt were pressed before the hook existed.
        let (mut mode, mut t) = entry_rig(false);
        assert_eq!(mode.on_key(t.track(KEY_J, false)).0, Verdict::Pass);
        assert_eq!(mode.on_key(t.track(CTRL, false)), (Verdict::Pass, vec![]));
        assert_eq!(mode.on_key(t.track(ALT, false)), (Verdict::Pass, vec![]));
    }

    #[test]
    fn release_of_a_key_pressed_before_the_mode_passes() {
        let mut r = Rig::new();
        assert_eq!(r.ev(KEY_X, false), (Verdict::Pass, vec![]));
        assert_eq!(r.ev(KEY_J, false), (Verdict::Pass, vec![]));
    }

    #[test]
    fn external_exits() {
        let mut r = Rig::new();
        assert_eq!(
            r.mode.exit(ExitReason::Click),
            vec![Effect::Exit(ExitReason::Click)]
        );
        assert!(r.mode.exit(ExitReason::Foreground).is_empty());
    }

    #[test]
    fn exit_reasons_are_whitelist_friendly() {
        for r in [
            ExitReason::Esc,
            ExitReason::Hotkey,
            ExitReason::Click,
            ExitReason::UnusedKeys,
            ExitReason::Foreground,
            ExitReason::Pick,
            ExitReason::Settings,
            ExitReason::Lock,
        ] {
            let s = r.as_str();
            assert!(!s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }

    // ---- rebound keys (`[scroll.keys]`) ----

    /// The owner's map: directions on `y u i o`, half page up on `p`.
    fn yuio_rig() -> Rig {
        use crate::config::{KeyList, ScrollKeyNames};
        let one = |c: &str| Some(KeyList::One(c.into()));
        let names = ScrollKeyNames {
            left: one("y"),
            down: one("u"),
            up: one("i"),
            right: one("o"),
            half_up: one("p"),
            ..ScrollKeyNames::default()
        };
        let keys = ScrollKeymap::from_config(&names, &crate::keyboard::Layout::qwerty()).unwrap();
        Rig::with_keys(keys)
    }

    const KEY_Y: Key = phys(Row::Top, 5);
    const KEY_I: Key = phys(Row::Top, 7);
    const KEY_O: Key = phys(Row::Top, 8);
    const KEY_P_PLAIN: Key = phys(Row::Top, 9);

    #[test]
    fn rebound_directions_press_hold_and_release() {
        let mut r = yuio_rig();
        for (key, dir) in [
            (KEY_Y, Dir::Left),
            (KEY_U, Dir::Down),
            (KEY_I, Dir::Up),
            (KEY_O, Dir::Right),
        ] {
            let (v, fx) = r.ev(key, true);
            assert_eq!(v, Verdict::Swallow);
            assert_eq!(
                fx,
                vec![Effect::KeyMotion {
                    dir,
                    down: true,
                    fast: false
                }]
            );
            // Auto-repeat while held: swallowed, no new effects.
            assert_eq!(r.ev(key, true), (Verdict::Swallow, vec![]));
            let (v, fx) = r.ev(key, false);
            assert_eq!(v, Verdict::Swallow);
            assert_eq!(
                fx,
                vec![Effect::KeyMotion {
                    dir,
                    down: false,
                    fast: false
                }]
            );
        }
    }

    #[test]
    fn rebound_keys_with_shift_are_fast_and_jumps_move() {
        let mut r = yuio_rig();
        r.ev(SHIFT, true);
        assert_eq!(
            r.ev(KEY_U, true).1,
            vec![Effect::KeyMotion {
                dir: Dir::Down,
                down: true,
                fast: true
            }]
        );
        r.ev(KEY_U, false);
        r.ev(SHIFT, false);
        assert_eq!(r.tap(KEY_D).1, vec![Effect::Jump(Jump::HalfDown)]);
        assert_eq!(r.tap(KEY_P_PLAIN).1, vec![Effect::Jump(Jump::HalfUp)]);
        // g g still goes to the top.
        assert_eq!(r.tap(KEY_G).1, vec![]);
        assert_eq!(r.tap(KEY_G).1, vec![Effect::Jump(Jump::Top)]);
        // Ctrl+P still switches areas, though plain p is half page up.
        r.ev(CTRL, true);
        assert_eq!(r.tap(KEY_P_PLAIN).1, vec![Effect::SelectArea(2)]);
        r.ev(CTRL, false);
    }

    #[test]
    fn the_old_hjkl_keys_are_unused_after_rebinding() {
        let mut r = yuio_rig();
        assert_eq!(r.tap(KEY_H), (Verdict::Swallow, vec![], Verdict::Swallow));
        assert_eq!(r.tap(KEY_J).1, vec![]);
        assert_eq!(r.tap(KEY_K).1, vec![Effect::Exit(ExitReason::UnusedKeys)]);
        let _ = KEY_L;
    }

    // ---- session start: the hotkey's own keys are still held ----

    /// Seed a session the way the hook does after `Ctrl+Alt+J`: Ctrl, Alt
    /// and J still down.
    fn entry_rig(j_held: bool) -> (ScrollMode, KeyTracker) {
        let held = Mods {
            ctrl: true,
            alt: true,
            ..Mods::NONE
        };
        let mut mode = ScrollMode::new(chords(), ScrollKeymap::default(), held);
        let mut t = KeyTracker::new();
        t.track(CTRL, true);
        t.track(ALT, true);
        if j_held {
            t.track(KEY_J, true);
            mode.seed_held_key(KEY_J);
        }
        (mode, t)
    }

    #[test]
    fn holding_the_hotkey_long_does_not_toggle_the_mode_off() {
        let (mut m, mut t) = entry_rig(true);
        for _ in 0..5 {
            let (v, fx) = m.on_key(t.track(KEY_J, true)); // auto-repeat
            assert_eq!((v, fx), (Verdict::Swallow, vec![]));
        }
        assert_eq!(
            m.on_key(t.track(KEY_J, false)),
            (Verdict::Pass, vec![]),
            "Windows saw the press, so it gets the release"
        );
        assert!(!m.has_exited());
        // Pressing the hotkey again after letting go of J does toggle off.
        let (_, fx) = m.on_key(t.track(KEY_J, true));
        assert_eq!(fx, vec![Effect::Exit(ExitReason::Hotkey)]);
    }

    #[test]
    fn the_hotkeys_key_released_after_exit_still_passes_and_repeats_are_taken() {
        let (mut m, mut t) = entry_rig(true);
        m.exit(ExitReason::Click);
        assert_eq!(m.on_key(t.track(KEY_J, true)).0, Verdict::Swallow, "repeat");
        assert_eq!(m.on_key(t.track(KEY_J, false)).0, Verdict::Pass);
    }

    #[test]
    fn a_missed_hotkey_key_release_is_forgotten_once_the_key_is_really_up() {
        // J was seeded as held, but its release went by before the hook
        // saw it: the next J is the hotkey again, not a repeat.
        let (mut m, mut t) = entry_rig(true);
        m.reconcile(&mut t, |k| k != KEY_J);
        assert!(!t.is_held(KEY_J));
        assert!(t.is_held(CTRL), "keys not seeded as held are left alone");
        let (_, fx) = m.on_key(t.track(KEY_J, true));
        assert_eq!(fx, vec![Effect::Exit(ExitReason::Hotkey)]);
    }

    #[test]
    fn reconcile_keeps_keys_whose_press_was_swallowed() {
        // A swallowed press never reads as down: that's no missed release.
        let mut r = Rig::new();
        r.ev(KEY_X, true);
        r.mode.reconcile(&mut r.t, |_| false);
        assert!(r.t.is_held(KEY_X));
        assert_eq!(r.ev(KEY_X, true), (Verdict::Swallow, vec![]), "repeat");
        assert_eq!(r.ev(KEY_X, false).0, Verdict::Swallow);
    }

    #[test]
    fn reconcile_keeps_the_hotkeys_key_while_really_down() {
        let (mut m, mut t) = entry_rig(true);
        m.reconcile(&mut t, |_| true);
        assert_eq!(m.on_key(t.track(KEY_J, true)), (Verdict::Swallow, vec![]));
    }

    #[test]
    fn scroll_keys_work_while_the_hotkey_mods_are_still_held() {
        let (mut m, mut t) = entry_rig(true);
        m.on_key(t.track(KEY_J, false));
        let (v, fx) = m.on_key(t.track(KEY_K, true));
        assert_eq!(v, Verdict::Swallow);
        assert!(matches!(
            fx[..],
            [Effect::KeyMotion {
                dir: Dir::Up,
                down: true,
                ..
            }]
        ));
    }

    #[test]
    fn hotkey_mods_count_again_once_released_and_pressed() {
        let (mut m, mut t) = entry_rig(false);
        m.on_key(t.track(ALT, false));
        m.on_key(t.track(CTRL, false));
        m.on_key(t.track(CTRL, true));
        assert_eq!(
            m.on_key(t.track(KEY_C, true)).0,
            Verdict::Pass,
            "fresh Ctrl+C"
        );
    }

    #[test]
    fn released_hotkey_mod_stops_being_stale_even_if_the_other_stays() {
        let (mut m, mut t) = entry_rig(false);
        m.on_key(t.track(CTRL, false));
        m.on_key(t.track(CTRL, true));
        // Ctrl is fresh, Alt still stale: Ctrl+N switches areas.
        m.on_areas(vec![area(0), area(1)], 0);
        let (v, fx) = m.on_key(t.track(KEY_N, true));
        assert_eq!((v, fx), (Verdict::Swallow, vec![Effect::SelectArea(1)]));
    }

    #[test]
    fn settings_hotkey_exits_then_opens_settings() {
        let mut r = Rig::new();
        r.ev(CTRL, true);
        r.ev(SHIFT, true);
        let (v, fx) = r.ev(phys(Row::Bottom, 7), true);
        assert_eq!(v, Verdict::Swallow);
        assert_eq!(
            fx,
            vec![Effect::Exit(ExitReason::Settings), Effect::OpenSettings]
        );
    }

    #[test]
    fn holding_lasts_until_every_taken_key_is_up() {
        let mut r = Rig::new();
        r.ev(KEY_J, true);
        r.ev(ESC, true);
        assert!(r.mode.has_exited());
        assert!(r.mode.holding());
        r.ev(ESC, false);
        assert!(r.mode.holding(), "j still down");
        r.ev(KEY_J, false);
        assert!(!r.mode.holding());
    }

    #[test]
    fn the_hotkeys_key_holds_the_hook_after_the_mode_ends() {
        // Its repeats would fire the hotkey again once the hook is gone.
        let (mut m, mut t) = entry_rig(true);
        m.end();
        assert!(m.holding());
        assert!(
            m.taken_keys().is_empty(),
            "not carried: the next mode reads it"
        );
        assert_eq!(m.on_key(t.track(KEY_J, true)).0, Verdict::Swallow);
        assert_eq!(m.on_key(t.track(KEY_J, false)).0, Verdict::Pass);
        assert!(!m.holding());
    }

    #[test]
    fn end_takes_nothing_new() {
        let mut r = Rig::new();
        r.mode.end();
        assert!(!r.mode.holding());
        assert_eq!(r.tap(KEY_X), (Verdict::Pass, vec![], Verdict::Pass));
        assert_eq!(r.tap(ESC), (Verdict::Pass, vec![], Verdict::Pass));
    }

    #[test]
    fn keys_carried_from_a_pick_stay_taken() {
        // A pick took `f`'s press; scroll mode starts before its release.
        let mut r = Rig::new();
        let f = phys(Row::Home, 3);
        r.t.track(f, true);
        r.mode.seed_taken_key(f);
        r.mode.reconcile(&mut r.t, |_| false);
        assert!(r.mode.holding());
        assert_eq!(r.ev(f, true), (Verdict::Swallow, vec![]), "repeat");
        assert_eq!(r.ev(f, false), (Verdict::Swallow, vec![]));
        assert!(!r.mode.holding());
    }

    #[test]
    fn swallowed_key_up_after_exit_is_swallowed() {
        let mut r = Rig::new();
        r.ev(KEY_J, true);
        r.ev(ESC, true);
        assert_eq!(r.ev(KEY_J, true).0, Verdict::Swallow, "repeat of held j");
        assert_eq!(r.ev(ESC, false).0, Verdict::Swallow);
        assert_eq!(r.ev(KEY_J, false).0, Verdict::Swallow);
        assert_eq!(r.ev(KEY_X, true).0, Verdict::Pass, "new keys pass");
        assert_eq!(r.ev(KEY_X, false).0, Verdict::Pass);
    }

    // ---- Areas ----

    fn b(x: i32, y: i32, w: i32, h: i32) -> Bounds {
        Bounds {
            x,
            y,
            width: w,
            height: h,
        }
    }

    fn v(bounds: Bounds) -> Area {
        Area {
            bounds,
            can_h: false,
            can_v: true,
        }
    }

    const WIN: Bounds = Bounds {
        x: 0,
        y: 0,
        width: 1000,
        height: 800,
    };

    #[test]
    fn arrange_sorts_filters_and_marks_the_first_active() {
        let page = v(b(0, 0, 1000, 800));
        let side = v(b(0, 100, 200, 600));
        let tiny = v(b(300, 300, 40, 200));
        let stuck = Area {
            bounds: b(400, 400, 200, 200),
            can_h: false,
            can_v: false,
        };
        let (areas, active) = arrange_areas(vec![side, tiny, stuck, page], WIN, Some(side));
        assert_eq!(areas, vec![page, side]);
        assert_eq!(active, 1);
    }

    #[test]
    fn arrange_clips_to_the_window_and_merges_duplicates() {
        let overhang = v(b(-50, 700, 400, 300));
        let dup = Area {
            bounds: b(0, 700, 350, 100),
            can_h: true,
            can_v: false,
        };
        let (areas, _) = arrange_areas(vec![overhang, dup], WIN, None);
        assert_eq!(
            areas,
            vec![Area {
                bounds: b(0, 700, 350, 100),
                can_h: true,
                can_v: true
            }]
        );
    }

    #[test]
    fn arrange_keeps_an_undiscovered_first_area_in_front() {
        let page = v(b(0, 0, 1000, 800));
        let plain_div = v(b(100, 100, 300, 300));
        let (areas, active) = arrange_areas(vec![page], WIN, Some(plain_div));
        assert_eq!(areas, vec![plain_div, page]);
        assert_eq!(active, 0);
    }

    #[test]
    fn arrange_caps_at_nine() {
        let many: Vec<Area> = (0..15).map(|i| v(b(0, i * 50, 100, 50))).collect();
        let (areas, active) = arrange_areas(many.clone(), WIN, Some(many[14]));
        assert_eq!(areas.len(), MAX_AREAS);
        assert_eq!(areas[active], many[14], "the first area always survives");
    }

    #[test]
    fn first_from_strings() {
        for f in [FirstFrom::Point, FirstFrom::Focus, FirstFrom::Window] {
            assert!(f.as_str().chars().all(|c| c.is_ascii_lowercase()));
        }
    }

    // ---- Motion ----

    /// Run `m` at 120 Hz from `from` to `to` ms, summing the motion.
    fn run(m: &mut Motion, from: f64, to: f64) -> (f64, f64) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut t = from;
        while t < to {
            t = (t + 1000.0 / 120.0).min(to);
            let (dx, dy) = m.advance(t);
            x += dx;
            y += dy;
        }
        (x, y)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn tap_moves_exactly_one_step() {
        let mut m = Motion::new(MotionConfig::default());
        m.press(Dir::Down, 0.0);
        let mut y = run(&mut m, 0.0, 40.0).1;
        m.release(Dir::Down);
        y += run(&mut m, 40.0, 500.0).1;
        assert!(close(y, 3.0), "moved {y}");
        assert!(m.is_idle());
    }

    #[test]
    fn tap_directions_have_the_right_sign() {
        let mut m = Motion::new(MotionConfig::default());
        m.press(Dir::Up, 0.0);
        m.release(Dir::Up);
        m.press(Dir::Left, 0.0);
        m.release(Dir::Left);
        let (x, y) = run(&mut m, 0.0, 300.0);
        assert!(close(x, -3.0) && close(y, -3.0), "{x} {y}");
    }

    #[test]
    fn fast_tap_is_multiplied() {
        let mut m = Motion::new(MotionConfig::default());
        m.set_fast(true);
        m.press(Dir::Down, 0.0);
        m.release(Dir::Down);
        assert!(close(run(&mut m, 0.0, 300.0).1, 9.0));
    }

    #[test]
    fn hold_ramps_up_to_full_speed() {
        let cfg = MotionConfig::default();
        let mut m = Motion::new(cfg);
        m.press(Dir::Down, 0.0);
        let before_hold = run(&mut m, 0.0, cfg.hold_ms - 1.0).1;
        assert!(before_hold <= cfg.step + 1e-9, "no glide before hold_ms");
        // After hold + ramp, one second of gliding is about `speed` lines.
        run(&mut m, cfg.hold_ms - 1.0, cfg.hold_ms + cfg.ramp_ms + 20.0);
        let t0 = cfg.hold_ms + cfg.ramp_ms + 20.0;
        let y = run(&mut m, t0, t0 + 1000.0).1;
        assert!((y - cfg.speed).abs() < 0.5, "one second at speed moved {y}");
    }

    #[test]
    fn release_during_ramp_stops_cleanly() {
        let cfg = MotionConfig::default();
        let mut m = Motion::new(cfg);
        m.press(Dir::Down, 0.0);
        run(&mut m, 0.0, cfg.hold_ms + cfg.ramp_ms / 2.0);
        m.release(Dir::Down);
        let t = cfg.hold_ms + cfg.ramp_ms / 2.0;
        let tail = run(&mut m, t, t + cfg.ease_out_ms + 20.0).1;
        assert!(tail > 0.0 && tail < cfg.speed, "eased out over {tail}");
        assert!(m.is_idle());
        assert_eq!(m.advance(t + 1000.0), (0.0, 0.0));
    }

    #[test]
    fn shift_mid_hold_changes_speed_smoothly() {
        let cfg = MotionConfig::default();
        let mut m = Motion::new(cfg);
        m.press(Dir::Down, 0.0);
        let t0 = cfg.hold_ms + cfg.ramp_ms + 50.0;
        run(&mut m, 0.0, t0);
        m.set_fast(true);
        // The very next tick moves less than a full-fast tick would.
        let tick = 1000.0 / 120.0;
        let first = m.advance(t0 + tick).1;
        let full_fast_tick = cfg.speed * cfg.fast_multiplier * tick / 1000.0;
        assert!(first < full_fast_tick * 0.9, "jumped to {first}");
        let t1 = t0 + tick + 1000.0;
        run(&mut m, t0 + tick, t1);
        let y = run(&mut m, t1, t1 + 1000.0).1;
        let target = cfg.speed * cfg.fast_multiplier;
        assert!((y - target).abs() < 1.0, "fast speed {y} vs {target}");
    }

    #[test]
    fn opposite_directions_cancel() {
        let mut m = Motion::new(MotionConfig::default());
        m.press(Dir::Down, 0.0);
        m.press(Dir::Up, 0.0);
        let (_, y) = run(&mut m, 0.0, 1000.0);
        assert!(close(y, 0.0), "{y}");
    }

    #[test]
    fn repress_during_ease_out_glides_on_without_coasting() {
        let cfg = MotionConfig::default();
        let mut m = Motion::new(cfg);
        m.press(Dir::Down, 0.0);
        run(&mut m, 0.0, 600.0);
        m.release(Dir::Down);
        run(&mut m, 600.0, 620.0);
        m.press(Dir::Down, 620.0);
        let a = run(&mut m, 620.0, 640.0).1;
        let b = run(&mut m, 640.0, 660.0).1;
        assert!(b > a, "ramping back up, not coasting: {a} then {b}");
        let c = run(&mut m, 660.0, 1660.0).1;
        assert!((c - cfg.speed).abs() < 1.0, "back at full speed: {c}");
    }

    #[test]
    fn impulse_moves_exactly_its_lines() {
        let mut m = Motion::new(MotionConfig::default());
        m.impulse(Dir::Down, 12.5, 0.0);
        assert!(close(run(&mut m, 0.0, 300.0).1, 12.5));
        assert!(m.is_idle());
        m.impulse(Dir::Up, f64::NAN, 300.0);
        assert!(m.is_idle(), "bad input ignored");
    }

    #[test]
    fn stop_clears_everything() {
        let mut m = Motion::new(MotionConfig::default());
        m.press(Dir::Down, 0.0);
        run(&mut m, 0.0, 500.0);
        m.stop();
        assert!(m.is_idle());
        assert_eq!(m.advance(600.0), (0.0, 0.0));
    }

    #[test]
    fn config_is_clamped() {
        let c = MotionConfig {
            step: -5.0,
            speed: f64::NAN,
            fast_multiplier: 0.0,
            ramp_ms: 0.0,
            ..MotionConfig::default()
        }
        .clamped();
        assert!(c.step > 0.0);
        assert_eq!(c.speed, MotionConfig::default().speed);
        assert!(c.fast_multiplier >= 1.0 && c.ramp_ms >= 1.0);
    }
}
