//! Which keys a pick takes from the keyboard hook (roadmap step 6, PR 4).
//!
//! [`PickFilter`] decides, for each key event the low-level hook sees
//! while a pick runs, whether the app gets it ([`Verdict::Pass`]) or
//! jumpkey does ([`Verdict::Swallow`]), and what to tell the main thread.
//! It runs on the input thread, so its verdict can't depend on the label
//! state (which lives in the machine on the main thread): only on the
//! [`Phase`] the main thread sets.
//!
//! - **Always taken:** jumpkey's hotkeys ([`Emit::Hotkey`]) and Esc.
//! - **While searching:** everything else reaches the app, as before.
//! - **While labels show:** every other key is taken and forwarded
//!   ([`Emit::Key`]), except Alt and Win shortcuts (Alt+Tab, Win+D),
//!   which reach the app and cancel the pick through the foreground
//!   change. A lone Alt tap is masked ([`Emit::MaskAlt`]) so it doesn't
//!   open a menu bar.
//! - **Releases and repeats** of a key whose press was taken are taken
//!   too, also after [`PickFilter::exit`], so the app never sees half a
//!   key.
//! - **Modifiers held from the hotkey** are stale until released: they
//!   neither block a label nor count as Ctrl / Shift on it.
//!
//! Built like [`crate::scroll::ScrollMode`], which it shares
//! [`Verdict`] and [`Chords`] with.

use std::collections::HashSet;

use crate::input::{Key, KeyEvent, Mods, NamedKey};
use crate::scroll::{Chords, Verdict};

use super::PickModifier;

/// What the pick is doing, as the input thread needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The search runs; no labels yet. Keys reach the app.
    Searching,
    /// Labels show; keys type them.
    Picking,
}

/// One of jumpkey's hotkeys, pressed while a pick runs. The window
/// picker's isn't one: it passes through to `RegisterHotKey` (see
/// `PickFilter::on_press`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    /// The element picker.
    PickElement,
    /// Scroll mode.
    Scroll,
    /// Settings.
    Settings,
}

/// What the main thread should hear about a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emit {
    /// Forward this key to the pick (the shell turns the event into a
    /// [`super::PickKey`]: Esc, Backspace or the characters it types),
    /// with the Ctrl / Shift pressed since the hotkey.
    Key(PickModifier),
    /// A hotkey was pressed.
    Hotkey(Hotkey),
    /// A lone Alt tap ended: replace its release with a masked one.
    MaskAlt,
}

/// The key filter for one pick.
#[derive(Debug)]
pub struct PickFilter {
    chords: Chords,
    /// Keys whose press was taken: their repeats and release are too.
    swallowed: HashSet<Key>,
    /// Modifiers held when the pick started (from the hotkey), until
    /// released.
    stale: Mods,
    /// An Alt press seen while labels show, with nothing after it yet.
    alt_alone: bool,
    exited: bool,
}

impl PickFilter {
    /// A filter for a pick that starts now. `held` is the real modifier
    /// state at that moment (the hotkey's own modifiers are usually still
    /// down).
    pub fn new(chords: Chords, held: Mods) -> Self {
        Self {
            chords,
            swallowed: HashSet::new(),
            stale: held,
            alt_alone: false,
            exited: false,
        }
    }

    /// `key` was already down when the pick started (the hotkey's own
    /// key): its repeats and release are taken, so holding the hotkey a
    /// little long doesn't close the pick again or leak a release. The
    /// caller also feeds it to its key tracker as a press.
    pub fn seed_held_key(&mut self, key: Key) {
        self.swallowed.insert(key);
    }

    /// The pick is over: from now on only releases and repeats of keys
    /// already taken are taken.
    pub fn exit(&mut self) {
        self.exited = true;
        self.alt_alone = false;
    }

    /// Forget what the hook can't have seen: a modifier from the hotkey,
    /// or a taken key, that `is_down` (the real key state) says is up.
    ///
    /// A release that was already on its way through other programs'
    /// hooks when the hook was installed never reaches it, while the
    /// real key state still showed the key down when the pick was seeded.
    /// Before each event the real state is correct for every key but the
    /// event's own, so calling this then catches such releases: the
    /// hotkey's Shift no longer blocks a Shift pressed later, and its key
    /// no longer makes the next real press look like a repeat.
    pub fn reconcile(&mut self, is_down: impl Fn(Key) -> bool) {
        for (stale, key) in [
            (&mut self.stale.shift, NamedKey::Shift),
            (&mut self.stale.ctrl, NamedKey::Ctrl),
            (&mut self.stale.alt, NamedKey::Alt),
            (&mut self.stale.meta, NamedKey::Meta),
        ] {
            if *stale && !is_down(Key::Named(key)) {
                *stale = false;
            }
        }
        self.swallowed.retain(|&k| is_down(k));
    }

    /// True while a key whose press was taken is still down (the input
    /// thread keeps its hook until they're all up).
    pub fn holding(&self) -> bool {
        !self.swallowed.is_empty()
    }

    /// The keys whose press was taken and whose release hasn't come yet.
    /// A pick that starts while this one drains seeds them, so their
    /// repeats and releases stay taken.
    pub fn taken_keys(&self) -> Vec<Key> {
        self.swallowed.iter().copied().collect()
    }

    /// Decide what to do with one key event.
    pub fn on_key(&mut self, ev: KeyEvent, phase: Phase) -> (Verdict, Option<Emit>) {
        if ev.key.is_modifier() {
            return (Verdict::Pass, self.on_modifier(ev, phase));
        }
        self.alt_alone = false;
        if !ev.down {
            return (taken_if(self.swallowed.remove(&ev.key)), None);
        }
        if ev.repeat || self.exited {
            // A repeat types again only if its press was taken (labels
            // accept repeats); one whose press reached the app keeps
            // reaching it, and nothing new is taken after exit.
            let taken = self.swallowed.contains(&ev.key);
            let emit = (taken && !self.exited && phase == Phase::Picking)
                .then(|| Emit::Key(self.modifier(ev.mods)));
            return (taken_if(taken), emit);
        }

        let (verdict, emit) = self.on_press(ev, phase);
        if verdict == Verdict::Swallow {
            self.swallowed.insert(ev.key);
        }
        (verdict, emit)
    }

    fn on_modifier(&mut self, ev: KeyEvent, phase: Phase) -> Option<Emit> {
        let is_alt = ev.key == Key::Named(NamedKey::Alt);
        if ev.down {
            if !ev.repeat {
                // Only an Alt pressed while labels show can be a lone
                // tap; the hotkey's Alt was pressed before the hook.
                self.alt_alone = is_alt && phase == Phase::Picking && !self.exited;
            }
            return None;
        }
        match ev.key {
            Key::Named(NamedKey::Shift) => self.stale.shift = false,
            Key::Named(NamedKey::Ctrl) => self.stale.ctrl = false,
            Key::Named(NamedKey::Alt) => self.stale.alt = false,
            Key::Named(NamedKey::Meta) => self.stale.meta = false,
            _ => {}
        }
        if is_alt && std::mem::take(&mut self.alt_alone) && phase == Phase::Picking {
            return Some(Emit::MaskAlt);
        }
        self.alt_alone = false;
        None
    }

    /// Modifiers pressed since the pick started.
    fn fresh(&self, mods: Mods) -> Mods {
        Mods {
            shift: mods.shift && !self.stale.shift,
            ctrl: mods.ctrl && !self.stale.ctrl,
            alt: mods.alt && !self.stale.alt,
            meta: mods.meta && !self.stale.meta,
        }
    }

    fn modifier(&self, mods: Mods) -> PickModifier {
        let m = self.fresh(mods);
        PickModifier::from_held(m.ctrl, m.shift)
    }

    fn on_press(&mut self, ev: KeyEvent, phase: Phase) -> (Verdict, Option<Emit>) {
        if self.chords.pick_window.is_some_and(|c| c.matches(&ev)) {
            // Passed on to RegisterHotKey: the window picker brings a
            // window to the front, which Windows allows only to the
            // process that got the last input, and a hotkey message
            // counts while a key the hook swallowed doesn't (found with
            // `switch-to-window-pick`). Passing it could close an open
            // menu, but the user is leaving it to pick a window anyway.
            return (Verdict::Pass, None);
        }
        for (chord, hotkey) in [
            (self.chords.pick_element, Hotkey::PickElement),
            (self.chords.scroll, Hotkey::Scroll),
            (self.chords.open_settings, Hotkey::Settings),
        ] {
            if chord.is_some_and(|c| c.matches(&ev)) {
                return (Verdict::Swallow, Some(Emit::Hotkey(hotkey)));
            }
        }
        if ev.key == Key::Named(NamedKey::Esc) {
            return (Verdict::Swallow, Some(Emit::Key(self.modifier(ev.mods))));
        }
        if phase == Phase::Searching {
            return (Verdict::Pass, None);
        }
        let m = self.fresh(ev.mods);
        if m.alt || m.meta {
            // Alt / Win shortcuts belong to the app and the shell.
            return (Verdict::Pass, None);
        }
        (Verdict::Swallow, Some(Emit::Key(self.modifier(ev.mods))))
    }
}

fn taken_if(taken: bool) -> Verdict {
    if taken {
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Chord, KeyTracker};
    use crate::keyboard::{PhysKey, Row};

    const CTRL_SHIFT: Mods = Mods {
        shift: true,
        ctrl: true,
        alt: false,
        meta: false,
    };

    /// A few QWERTY letters by position.
    fn letter(c: char) -> Key {
        let (row, col) = match c {
            'd' => (Row::Home, 2),
            'f' => (Row::Home, 3),
            'j' => (Row::Home, 6),
            'k' => (Row::Home, 7),
            'x' => (Row::Bottom, 1),
            _ => panic!("add {c} to the test table"),
        };
        Key::Phys(PhysKey::new(row, col))
    }

    fn chords() -> Chords {
        Chords {
            scroll: Some(Chord {
                mods: CTRL_SHIFT,
                key: Key::Named(NamedKey::F(9)),
            }),
            pick_element: Some(Chord {
                mods: CTRL_SHIFT,
                key: Key::Named(NamedKey::F(10)),
            }),
            pick_window: Some(Chord {
                mods: CTRL_SHIFT,
                key: Key::Named(NamedKey::F(11)),
            }),
            open_settings: Some(Chord {
                mods: CTRL_SHIFT,
                key: Key::Named(NamedKey::F(12)),
            }),
        }
    }

    /// A filter plus a key tracker, as the input thread holds them.
    struct Rig {
        f: PickFilter,
        t: KeyTracker,
        phase: Phase,
    }

    impl Rig {
        /// A pick started with the element hotkey still fully held.
        fn after_hotkey() -> Rig {
            let mut t = KeyTracker::new();
            t.track(Key::Named(NamedKey::Ctrl), true);
            t.track(Key::Named(NamedKey::Shift), true);
            t.track(Key::Named(NamedKey::F(10)), true);
            let mut f = PickFilter::new(chords(), CTRL_SHIFT);
            f.seed_held_key(Key::Named(NamedKey::F(10)));
            Rig {
                f,
                t,
                phase: Phase::Searching,
            }
        }

        /// A pick with nothing held.
        fn clean() -> Rig {
            Rig {
                f: PickFilter::new(chords(), Mods::NONE),
                t: KeyTracker::new(),
                phase: Phase::Searching,
            }
        }

        fn ev(&mut self, key: Key, down: bool) -> (Verdict, Option<Emit>) {
            let ev = self.t.track(key, down);
            self.f.on_key(ev, self.phase)
        }

        fn press(&mut self, key: Key) -> (Verdict, Option<Emit>) {
            self.ev(key, true)
        }

        fn release(&mut self, key: Key) -> (Verdict, Option<Emit>) {
            self.ev(key, false)
        }

        fn release_hotkey(&mut self) {
            for k in [NamedKey::F(10), NamedKey::Shift, NamedKey::Ctrl] {
                self.release(Key::Named(k));
            }
        }
    }

    const SWALLOW: Verdict = Verdict::Swallow;
    const PASS: Verdict = Verdict::Pass;

    #[test]
    fn the_hotkeys_own_repeats_and_release_are_taken() {
        let mut r = Rig::after_hotkey();
        assert_eq!(
            r.press(Key::Named(NamedKey::F(10))),
            (SWALLOW, None),
            "repeat"
        );
        assert_eq!(r.release(Key::Named(NamedKey::F(10))), (SWALLOW, None));
        assert!(!r.f.holding());
    }

    #[test]
    fn a_label_key_still_down_stays_taken_in_the_next_pick() {
        // The label is typed and the pick ends while `f` is down; a
        // re-search starts a new pick that seeds the old one's taken
        // keys, so its repeats and release don't reach the app.
        let mut old = Rig::clean();
        old.phase = Phase::Picking;
        old.press(letter('f'));
        old.f.exit();
        assert_eq!(old.f.taken_keys(), vec![letter('f')]);
        let mut new = Rig::clean();
        for key in old.f.taken_keys() {
            new.t.track(key, true);
            new.f.seed_held_key(key);
        }
        assert_eq!(
            new.press(letter('f')),
            (SWALLOW, None),
            "repeat while searching"
        );
        assert_eq!(new.release(letter('f')), (SWALLOW, None));
        assert!(new.f.taken_keys().is_empty());
    }

    #[test]
    fn keys_typed_during_the_search_reach_the_app() {
        let mut r = Rig::clean();
        assert_eq!(r.press(letter('f')), (PASS, None));
        assert_eq!(r.release(letter('f')), (PASS, None));
        assert_eq!(r.press(Key::Named(NamedKey::Backspace)), (PASS, None));
    }

    #[test]
    fn esc_is_taken_and_forwarded_in_both_phases() {
        for phase in [Phase::Searching, Phase::Picking] {
            let mut r = Rig::clean();
            r.phase = phase;
            let esc = Key::Named(NamedKey::Esc);
            assert_eq!(r.press(esc), (SWALLOW, Some(Emit::Key(PickModifier::None))));
            assert_eq!(r.release(esc), (SWALLOW, None), "{phase:?}");
        }
    }

    #[test]
    fn the_hotkey_again_toggles_even_with_its_modifiers_still_held() {
        let mut r = Rig::after_hotkey();
        r.release(Key::Named(NamedKey::F(10)));
        assert_eq!(
            r.press(Key::Named(NamedKey::F(10))),
            (SWALLOW, Some(Emit::Hotkey(Hotkey::PickElement)))
        );
        assert_eq!(r.release(Key::Named(NamedKey::F(10))), (SWALLOW, None));
    }

    #[test]
    fn every_hotkey_is_recognised() {
        for (key, hk) in [
            (NamedKey::F(9), Hotkey::Scroll),
            (NamedKey::F(12), Hotkey::Settings),
        ] {
            let mut r = Rig::after_hotkey();
            r.phase = Phase::Picking;
            r.release(Key::Named(NamedKey::F(10)));
            assert_eq!(r.press(Key::Named(key)), (SWALLOW, Some(Emit::Hotkey(hk))));
        }
    }

    #[test]
    fn the_window_hotkey_passes_through_to_windows() {
        for phase in [Phase::Searching, Phase::Picking] {
            let mut r = Rig::after_hotkey();
            r.phase = phase;
            r.release(Key::Named(NamedKey::F(10)));
            assert_eq!(r.press(Key::Named(NamedKey::F(11))), (PASS, None));
            assert_eq!(r.release(Key::Named(NamedKey::F(11))), (PASS, None));
            assert!(!r.f.holding());
        }
    }

    #[test]
    fn labels_take_every_key_and_forward_it() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        for k in [
            letter('f'),
            Key::Named(NamedKey::Backspace),
            Key::Phys(PhysKey::new(Row::Number, 1)),
        ] {
            assert_eq!(r.press(k), (SWALLOW, Some(Emit::Key(PickModifier::None))));
            assert_eq!(r.release(k), (SWALLOW, None));
        }
    }

    #[test]
    fn repeats_of_a_taken_key_type_again() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        r.press(letter('f'));
        assert_eq!(
            r.press(letter('f')),
            (SWALLOW, Some(Emit::Key(PickModifier::None)))
        );
    }

    #[test]
    fn a_key_held_from_the_search_keeps_reaching_the_app() {
        let mut r = Rig::clean();
        assert_eq!(r.press(letter('x')), (PASS, None));
        r.phase = Phase::Picking;
        assert_eq!(r.press(letter('x')), (PASS, None), "repeat");
        assert_eq!(r.release(letter('x')), (PASS, None));
    }

    #[test]
    fn modifiers_held_from_the_hotkey_dont_count() {
        let mut r = Rig::after_hotkey();
        r.release(Key::Named(NamedKey::F(10)));
        r.phase = Phase::Picking;
        // Ctrl+Shift still down from the hotkey: a plain label key.
        assert_eq!(
            r.press(letter('f')),
            (SWALLOW, Some(Emit::Key(PickModifier::None)))
        );
        r.release(letter('f'));
        // Released and pressed again: now it counts (Ctrl wins).
        r.release(Key::Named(NamedKey::Ctrl));
        r.press(Key::Named(NamedKey::Ctrl));
        assert_eq!(
            r.press(letter('j')),
            (SWALLOW, Some(Emit::Key(PickModifier::Ctrl)))
        );
        r.release(letter('j'));
        r.release(Key::Named(NamedKey::Ctrl));
        assert_eq!(
            r.press(letter('k')),
            (SWALLOW, Some(Emit::Key(PickModifier::None)))
        );
    }

    #[test]
    fn ctrl_and_shift_pressed_after_the_hotkey_pick_the_action() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        r.press(Key::Named(NamedKey::Shift));
        assert_eq!(
            r.press(letter('f')),
            (SWALLOW, Some(Emit::Key(PickModifier::Shift)))
        );
        r.press(Key::Named(NamedKey::Ctrl));
        assert_eq!(
            r.press(letter('j')),
            (SWALLOW, Some(Emit::Key(PickModifier::Ctrl)))
        );
    }

    #[test]
    fn alt_and_win_shortcuts_pass_while_labels_show() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        r.press(Key::Named(NamedKey::Alt));
        assert_eq!(r.press(Key::Named(NamedKey::Tab)), (PASS, None));
        assert_eq!(r.release(Key::Named(NamedKey::Tab)), (PASS, None));
        assert_eq!(
            r.release(Key::Named(NamedKey::Alt)),
            (PASS, None),
            "not lone"
        );
        r.press(Key::Named(NamedKey::Meta));
        assert_eq!(r.press(letter('d')), (PASS, None));
    }

    #[test]
    fn a_stale_alt_from_the_hotkey_doesnt_let_labels_through() {
        let held = Mods {
            ctrl: true,
            alt: true,
            ..Mods::NONE
        };
        let mut r = Rig {
            f: PickFilter::new(chords(), held),
            t: KeyTracker::new(),
            phase: Phase::Picking,
        };
        r.t.track(Key::Named(NamedKey::Ctrl), true);
        r.t.track(Key::Named(NamedKey::Alt), true);
        assert_eq!(
            r.press(letter('f')),
            (SWALLOW, Some(Emit::Key(PickModifier::None)))
        );
    }

    #[test]
    fn a_lone_alt_tap_while_labels_show_is_masked() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        assert_eq!(r.press(Key::Named(NamedKey::Alt)), (PASS, None));
        assert_eq!(
            r.release(Key::Named(NamedKey::Alt)),
            (PASS, Some(Emit::MaskAlt))
        );
        // During the search it's the app's Alt.
        r.phase = Phase::Searching;
        r.press(Key::Named(NamedKey::Alt));
        assert_eq!(r.release(Key::Named(NamedKey::Alt)), (PASS, None));
    }

    #[test]
    fn after_exit_only_releases_of_taken_keys_are_taken() {
        let mut r = Rig::clean();
        r.phase = Phase::Picking;
        r.press(letter('f'));
        r.f.exit();
        assert!(r.f.holding());
        assert_eq!(r.press(letter('f')), (SWALLOW, None), "repeat, no emit");
        assert_eq!(r.press(letter('j')), (PASS, None), "new key");
        assert_eq!(r.press(Key::Named(NamedKey::Esc)), (PASS, None), "new Esc");
        assert_eq!(r.release(letter('j')), (PASS, None));
        assert_eq!(r.release(letter('f')), (SWALLOW, None));
        assert!(!r.f.holding());
    }

    #[test]
    fn a_missed_hotkey_release_is_forgotten_once_the_key_is_really_up() {
        // Seeded while the hotkey looked held, but its releases went by
        // before the hook saw them.
        let mut r = Rig::after_hotkey();
        r.phase = Phase::Picking;
        r.f.reconcile(|_| false);
        // Shift pressed now counts, and F10 is a fresh press (a toggle),
        // not a repeat of a held key.
        r.t.reset();
        r.press(Key::Named(NamedKey::Shift));
        assert_eq!(
            r.press(letter('f')),
            (SWALLOW, Some(Emit::Key(PickModifier::Shift)))
        );
        r.release(letter('f'));
        r.press(Key::Named(NamedKey::Ctrl));
        assert_eq!(
            r.press(Key::Named(NamedKey::F(10))),
            (SWALLOW, Some(Emit::Hotkey(Hotkey::PickElement)))
        );
    }

    #[test]
    fn reconcile_keeps_keys_that_are_really_down() {
        let mut r = Rig::after_hotkey();
        r.f.reconcile(|_| true);
        assert!(r.f.holding());
        assert_eq!(r.release(Key::Named(NamedKey::F(10))), (SWALLOW, None));
    }

    #[test]
    fn the_hotkey_release_after_a_toggle_is_still_taken() {
        let mut r = Rig::after_hotkey();
        r.phase = Phase::Picking;
        r.release(Key::Named(NamedKey::F(10)));
        r.press(Key::Named(NamedKey::F(10))); // toggle
        r.f.exit();
        assert_eq!(r.release(Key::Named(NamedKey::F(10))), (SWALLOW, None));
        r.release_hotkey();
        assert!(!r.f.holding());
    }
}
