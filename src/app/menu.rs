//! Labels on an open menu (roadmap step 7b, PR 1).
//!
//! When the element hotkey arrives while the target app has a menu open,
//! only that menu's items get labels: the page under a context menu, or
//! the rest of the app under its File menu, is not what the user wants
//! to pick then. The experimental `label_only_menu` setting turns this
//! off ([`SearchRequest::menus`]).
//!
//! The decision lives here; finding the menu is the backend's job
//! ([`ElementSource::find_open_menu`]). The menu spike (branch
//! `spike/menus`) found two shapes:
//!
//! - **Popup menus** (Win32, Chromium, XAML, WinUI) are top-level windows
//!   of the app's process, above its window in z-order.
//!   [`menu_candidates`] picks those out of the window list.
//! - **In-window menus** (VS Code) are drawn inside the app's window;
//!   the backend finds them from the focused element. Asking an app for
//!   its focus takes UI Automation a few milliseconds, so the Windows
//!   backend tracks the focus in the background instead.
//!
//! A Win32 menu opened for the first time can show before UI Automation
//! sees its items, so an open menu with no items is asked for again
//! once, after [`MENU_RETRY`]. If there is still nothing to label, the
//! pick searches as usual.
//!
//! The window picker never looks for menus (owner decision): its search
//! doesn't come through here.
//!
//! ## Through the menus (PR 2)
//!
//! A menu item with a submenu is opened rather than invoked
//! ([`ActionPath::Submenu`](super::ActionPath::Submenu)); the machine
//! then searches again with a [`MenuWait`] from the menu whose labels
//! showed, and the search waits until the open menu is another one (the
//! submenu) and labels it. Backspace with nothing typed closes the
//! innermost menu ([`ElementSource::close_menu_level`]) and waits the
//! same way: the menu that is open then (the one the submenu came from)
//! gets labels, and with none left the pick labels the app as usual.
//! The menus spike saw every submenu appear 7–24 ms after it was opened
//! and never move afterwards, but VS Code fills a submenu in over a few
//! frames, and right after Esc closes one of its submenus there can be
//! a moment with no menu found. So a new reading is taken once it has
//! held for [`MenuTiming::settle`]; after [`MenuTiming::cap`] whatever
//! is open is labelled.
//!
//! VS Code's menu-bar items report no submenu, so after a plain pick of
//! any menu item that wasn't on a menu the search waits too, but only a
//! short while ([`MenuWait::tentative`]): a menu that opens gets
//! labels, and if none does the pick is over.

use std::time::{Duration, Instant};

use super::snapshot::Snapshot;
use super::source::{
    ElementSource, MenuProbe, MenuSig, MenuWait, PickContext, SearchRequest, WindowRef,
};

/// How long to wait before asking again about an open menu whose items
/// couldn't be read.
pub const MENU_RETRY: Duration = Duration::from_millis(60);

/// At most this many windows above the target are searched for menu
/// items. A menu and its submenus are a handful; more than this is some
/// other always-on-top window of the app.
pub const MAX_MENU_CANDIDATES: usize = 6;

/// The waits in a menu search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuTiming {
    /// Before asking again about an open menu with no items yet.
    pub retry: Duration,
    /// Between looks for the next menu, while waiting for one.
    pub poll: Duration,
    /// How long a new reading (another menu, or none) must hold before
    /// it is taken. VS Code fills a submenu in over a few frames, and
    /// right after Esc closes a submenu there can be a moment with no
    /// menu found at all; labelling either would be wrong.
    pub settle: Duration,
    /// The longest a search waits for the next menu (owner: 500 ms).
    pub cap: Duration,
    /// The longest it waits when no menu may open at all
    /// ([`MenuWait::tentative`]): the keys typed meanwhile are dropped.
    pub tentative_cap: Duration,
}

impl MenuTiming {
    /// The waits jumpkey uses.
    pub const LIVE: Self = Self {
        retry: MENU_RETRY,
        poll: Duration::from_millis(10),
        settle: Duration::from_millis(30),
        cap: Duration::from_millis(500),
        tentative_cap: Duration::from_millis(250),
    };
}

/// The search a pick runs: the open menu's items when
/// [`SearchRequest::menus`] is set and the target's app has a menu open,
/// otherwise the usual search of the request's scope.
///
/// Popup menus are looked for first ([`ElementSource::find_open_menu`]),
/// then a menu drawn inside the window
/// ([`ElementSource::find_in_window_menu`]); both before the search, so
/// a menu's labels don't wait for a walk that would be thrown away.
/// With a [`SearchRequest::menu_wait`], see the module docs.
///
/// A failure to look for a menu is logged and ignored: a pick should
/// never fail because of the menu check.
pub fn search_for_pick<S: ElementSource>(
    source: &mut S,
    req: &SearchRequest,
    timing: &MenuTiming,
) -> anyhow::Result<Snapshot<S::Handle>> {
    if !req.menus || req.ctx.target.is_none() {
        return source.search(req);
    }
    if let Some(wait) = req.menu_wait {
        if let Some(menu) = wait_for_menu(source, &req.ctx, wait, timing) {
            return Ok(menu);
        }
        if wait.tentative.is_some() {
            // Nothing opened: the action was all there was.
            return Ok(Snapshot::new(Vec::new(), S::Handle::default(), false));
        }
        return source.search(req);
    }
    if let Some(menu) = open_menu(source, &req.ctx, timing.retry) {
        return Ok(menu);
    }
    if let Some(menu) = in_window_menu(source, &req.ctx) {
        return Ok(menu);
    }
    source.search(req)
}

/// The menu drawn inside the target's window, if one is open and has
/// items.
fn in_window_menu<S: ElementSource>(
    source: &mut S,
    ctx: &PickContext,
) -> Option<Snapshot<S::Handle>> {
    let span = crate::tel_span!("menu_in_window").entered();
    let menu = source.find_in_window_menu(ctx);
    drop(span);
    match menu {
        Ok(Some(menu)) if !menu.is_empty() => Some(menu),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "looking for an in-window menu failed");
            None
        }
    }
}

/// Take the step `wait` describes and wait for the open menu to change
/// and hold ([`MenuTiming::settle`]): the menu that is open then
/// (`None`: none), or after [`MenuTiming::cap`] whatever menu is open.
/// A tentative wait whose menu never changed finds nothing.
fn wait_for_menu<S: ElementSource>(
    source: &mut S,
    ctx: &PickContext,
    wait: MenuWait,
    timing: &MenuTiming,
) -> Option<Snapshot<S::Handle>> {
    let span = crate::tel_span!(
        "menu_wait",
        close_level = wait.close_level,
        polls = 0u64,
        changed = false
    )
    .entered();
    if wait.close_level {
        if let Err(e) = source.close_menu_level(ctx) {
            tracing::warn!(error = %format!("{e:#}"), "closing a menu level failed");
        }
    }
    let cap = if wait.tentative.is_some() {
        timing.tentative_cap
    } else {
        timing.cap
    };
    let started = Instant::now();
    let mut polls = 0u64;
    // The latest reading (its menu, `None` for none) and since when it
    // has held.
    let mut seen: Option<(Option<MenuSig>, Instant)> = None;
    loop {
        polls += 1;
        let menu = any_menu(source, ctx);
        let sig = menu.as_ref().and_then(Snapshot::menu_sig);
        let now = Instant::now();
        let steady = match seen {
            Some((before, since)) if before == sig => now - since >= timing.settle,
            _ => {
                seen = Some((sig, now));
                false
            }
        };
        let changed = sig != wait.from;
        if (changed && steady) || now - started >= cap {
            crate::tel_record!(span, "polls", polls);
            crate::tel_record!(span, "changed", changed);
            if !changed {
                tracing::debug!(
                    polls,
                    "the menu didn't change in time; labelling what is open"
                );
                if wait.tentative.is_some() {
                    // The action opened nothing.
                    return None;
                }
            }
            return menu;
        }
        std::thread::sleep(timing.poll);
    }
}

/// The open menu with items, looked for once: a popup, else an in-window
/// menu.
fn any_menu<S: ElementSource>(source: &mut S, ctx: &PickContext) -> Option<Snapshot<S::Handle>> {
    match source.find_open_menu(ctx) {
        Ok(MenuProbe::Found(menu)) if !menu.is_empty() => return Some(menu),
        Ok(_) => {}
        Err(e) => {
            tracing::debug!(error = %format!("{e:#}"), "looking for an open menu failed");
        }
    }
    in_window_menu(source, ctx)
}

/// The open menu's items, asking a second time if a menu is open but
/// had no items yet.
fn open_menu<S: ElementSource>(
    source: &mut S,
    ctx: &PickContext,
    retry: Duration,
) -> Option<Snapshot<S::Handle>> {
    let span = crate::tel_span!("menu_probe", tries = 1u64).entered();
    for attempt in 0..2 {
        let waiting = match source.find_open_menu(ctx) {
            Ok(MenuProbe::Found(menu)) if !menu.is_empty() => return Some(menu),
            Ok(MenuProbe::Found(_)) | Ok(MenuProbe::Empty) => true,
            Ok(MenuProbe::None) => false,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "looking for an open menu failed");
                false
            }
        };
        if !waiting || attempt == 1 {
            break;
        }
        tracing::debug!("a menu is open but has no items yet; asking again");
        std::thread::sleep(retry);
        crate::tel_record!(span, "tries", 2u64);
    }
    drop(span);
    None
}

/// A top-level window, as [`menu_candidates`] needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopWindow {
    /// The window.
    pub window: WindowRef,
    /// Its process.
    pub process: u32,
    /// Visible, with a non-empty frame.
    pub shown: bool,
    /// A popup window (`WS_POPUP`): every menu window is one.
    pub popup: bool,
    /// A window that doesn't take focus when clicked
    /// (`WS_EX_NOACTIVATE`), or one always on top (`WS_EX_TOPMOST`):
    /// every menu window is one or the other, unlike the bubbles and
    /// panels a browser keeps above its window.
    pub floating: bool,
    /// A drop shadow drawn for another window (Windows' `SysShadow`):
    /// never a menu itself.
    pub shadow: bool,
}

/// The windows that may be `target`'s open menus, topmost first:
/// shown, floating popup windows of the target's process that are
/// above it in z-order.
/// `windows` is the whole list, topmost first. Empty when `target` isn't
/// in it.
///
/// A candidate is only a menu if it has menu items; the backend checks
/// that, in this order, and takes the first that does.
pub fn menu_candidates(windows: &[TopWindow], target: WindowRef) -> Vec<WindowRef> {
    let Some(at) = windows.iter().position(|w| w.window == target) else {
        return Vec::new();
    };
    let process = windows[at].process;
    windows[..at]
        .iter()
        .filter(|w| w.process == process && w.shown && w.popup && w.floating && !w.shadow)
        .map(|w| w.window)
        .take(MAX_MENU_CANDIDATES)
        .collect()
}

/// What a background focus watcher last saw, for deciding whether a pick
/// can skip asking the app where the keyboard focus is (finding
/// in-window menus; the Windows `FocusWatcher`).
///
/// The watcher counts focus changes; a check records the count it
/// started from and what it found. A check's answer holds until the
/// count moves on, and only while the watcher is running: with no
/// watcher nothing counts the changes, so an answer recorded by a pick
/// would otherwise be trusted forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusRecord {
    watching: bool,
    checked: u64,
    menu_root: Option<WindowRef>,
}

impl FocusRecord {
    /// Nothing recorded and no watcher yet.
    pub const fn new() -> Self {
        Self {
            watching: false,
            checked: 0,
            menu_root: None,
        }
    }

    /// The watcher is counting focus changes from now on (or, with
    /// `false`, has stopped).
    pub fn set_watching(&mut self, watching: bool) {
        self.watching = watching;
    }

    /// Record a check that started at focus change `seq`: the top-level
    /// window whose in-window menu had the focus, if any. An older check
    /// than the one recorded is dropped (a pick's check and the
    /// watcher's can finish in either order).
    pub fn record(&mut self, seq: u64, menu_root: Option<WindowRef>) {
        if seq >= self.checked {
            self.checked = seq;
            self.menu_root = menu_root;
        }
    }

    /// The recorded answer if it still holds at focus change `seq`:
    /// `Some(Some(root))` for a menu in `root`, `Some(None)` for no
    /// menu. `None` when the focus has changed since, or no watcher is
    /// running: ask the app.
    pub fn known(&self, seq: u64) -> Option<Option<WindowRef>> {
        (self.watching && self.checked == seq).then_some(self.menu_root)
    }
}

impl Default for FocusRecord {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::action::Action;
    use crate::app::machine::tests::{snapshot, Names};
    use crate::app::snapshot::Chosen;
    use crate::app::source::{MenuKind, Outcome, PreCheck};
    use crate::config::ScopeMode;

    /// Answers menu probes from a script, and searches with two buttons.
    struct Fake {
        probes: VecDeque<anyhow::Result<MenuProbe<Names>>>,
        probed: usize,
        searched: usize,
        /// The in-window answer (asked after the search), and how often
        /// it was asked; whether the search had run by then.
        in_window: VecDeque<anyhow::Result<Option<Snapshot<Names>>>>,
        asked_in_window: usize,
        closed_levels: usize,
        searched_before_in_window: bool,
        search_fails: bool,
    }

    impl Fake {
        fn new(probes: Vec<anyhow::Result<MenuProbe<Names>>>) -> Self {
            Self {
                probes: probes.into(),
                probed: 0,
                searched: 0,
                in_window: VecDeque::new(),
                asked_in_window: 0,
                closed_levels: 0,
                searched_before_in_window: false,
                search_fails: false,
            }
        }

        fn with_in_window(mut self, answer: anyhow::Result<Option<Snapshot<Names>>>) -> Self {
            self.in_window.push_back(answer);
            self
        }
    }

    impl ElementSource for Fake {
        type Handle = Names;

        fn search(&mut self, _: &SearchRequest) -> anyhow::Result<Snapshot<Names>> {
            self.searched += 1;
            if self.search_fails {
                anyhow::bail!("walk failed");
            }
            Ok(snapshot(&["page", "button"]))
        }

        fn perform(&self, _: &Chosen<Names>, _: &Action, _: PreCheck) -> Outcome {
            unreachable!("not acted on in these tests")
        }

        fn find_open_menu(&mut self, _: &PickContext) -> anyhow::Result<MenuProbe<Names>> {
            self.probed += 1;
            self.probes.pop_front().unwrap_or(Ok(MenuProbe::None))
        }

        fn find_in_window_menu(
            &mut self,
            _: &PickContext,
        ) -> anyhow::Result<Option<Snapshot<Names>>> {
            self.asked_in_window += 1;
            self.searched_before_in_window = self.searched > 0;
            self.in_window.pop_front().unwrap_or(Ok(None))
        }

        fn close_menu_level(&mut self, _: &PickContext) -> anyhow::Result<()> {
            self.closed_levels += 1;
            Ok(())
        }
    }

    fn menu(items: &[&'static str], kind: MenuKind) -> MenuProbe<Names> {
        MenuProbe::Found(snapshot(items).in_menu(kind))
    }

    fn req(menus: bool) -> SearchRequest {
        SearchRequest {
            scope: ScopeMode::AllWindows,
            ctx: PickContext {
                target: Some(WindowRef(7)),
                ..PickContext::default()
            },
            fresh: false,
            menus,
            follow_submenus: true,
            menu_wait: None,
        }
    }

    const TIMING: MenuTiming = MenuTiming {
        retry: Duration::ZERO,
        poll: Duration::ZERO,
        settle: Duration::ZERO,
        cap: Duration::from_secs(5),
        tentative_cap: Duration::from_secs(5),
    };

    fn names(s: &Snapshot<Names>) -> Vec<&'static str> {
        s.elements()
            .iter()
            .map(|e| s.handle()[crate::app::slot_of(e.id)])
            .collect()
    }

    fn run(fake: &mut Fake, req: &SearchRequest) -> Snapshot<Names> {
        search_for_pick(fake, req, &TIMING).unwrap()
    }

    #[test]
    fn an_open_menu_is_all_that_gets_labels() {
        let mut fake = Fake::new(vec![Ok(menu(&["cut", "copy"], MenuKind::Popup))]);
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["cut", "copy"]);
        assert_eq!(s.menu(), Some(MenuKind::Popup));
        assert_eq!(fake.searched, 0, "the scope isn't searched");
    }

    #[test]
    fn a_popup_menu_skips_the_in_window_check() {
        let mut fake = Fake::new(vec![Ok(menu(&["cut"], MenuKind::Popup))])
            .with_in_window(Ok(Some(snapshot(&["file"]).in_menu(MenuKind::InWindow))));
        assert_eq!(names(&run(&mut fake, &req(true))), ["cut"]);
        assert_eq!(fake.asked_in_window, 0);
    }

    #[test]
    fn an_in_window_menu_comes_before_the_search() {
        let mut fake = Fake::new(vec![Ok(MenuProbe::None)]).with_in_window(Ok(Some(
            snapshot(&["new", "open"]).in_menu(MenuKind::InWindow),
        )));
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["new", "open"]);
        assert_eq!(s.menu(), Some(MenuKind::InWindow));
        assert!(!fake.searched_before_in_window);
        assert_eq!((fake.searched, fake.asked_in_window), (0, 1), "no search");
    }

    #[test]
    fn no_in_window_menu_keeps_the_search() {
        for answer in [
            Ok(None),
            Ok(Some(snapshot(&[]).in_menu(MenuKind::InWindow))),
            Err(anyhow::anyhow!("focus timed out")),
        ] {
            let mut fake = Fake::new(vec![]).with_in_window(answer);
            assert_eq!(names(&run(&mut fake, &req(true))), ["page", "button"]);
            assert_eq!(fake.asked_in_window, 1);
        }
        let mut fake = Fake::new(vec![]);
        fake.search_fails = true;
        assert!(search_for_pick(&mut fake, &req(true), &TIMING).is_err());
    }

    #[test]
    fn with_no_menu_open_the_scope_is_searched() {
        let mut fake = Fake::new(vec![Ok(MenuProbe::None)]);
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!(s.menu(), None);
        assert_eq!((fake.probed, fake.searched), (1, 1));
    }

    #[test]
    fn the_setting_off_never_looks_for_a_menu() {
        let mut fake = Fake::new(vec![Ok(menu(&["cut"], MenuKind::Popup))]);
        let s = run(&mut fake, &req(false));
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!((fake.probed, fake.asked_in_window), (0, 0));
    }

    #[test]
    fn no_target_window_means_no_menu() {
        let mut fake = Fake::new(vec![Ok(menu(&["cut"], MenuKind::Popup))]);
        let r = SearchRequest {
            ctx: PickContext::default(),
            ..req(true)
        };
        run(&mut fake, &r);
        assert_eq!((fake.probed, fake.searched), (0, 1));
    }

    #[test]
    fn a_menu_without_items_yet_is_asked_for_again_once() {
        let mut fake = Fake::new(vec![
            Ok(MenuProbe::Empty),
            Ok(menu(&["new", "open"], MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["new", "open"]);
        assert_eq!((fake.probed, fake.searched), (2, 0));

        // An empty snapshot counts as "no items yet" too.
        let mut fake = Fake::new(vec![
            Ok(menu(&[], MenuKind::InWindow)),
            Ok(menu(&["save"], MenuKind::InWindow)),
        ]);
        assert_eq!(names(&run(&mut fake, &req(true))), ["save"]);
    }

    #[test]
    fn a_menu_still_empty_falls_back_to_the_scope() {
        let mut fake = Fake::new(vec![Ok(MenuProbe::Empty), Ok(MenuProbe::Empty)]);
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!((fake.probed, fake.searched), (2, 1), "asked twice, no more");
    }

    #[test]
    fn a_failed_menu_check_still_searches() {
        let mut fake = Fake::new(vec![Err(anyhow::anyhow!("uia timed out"))]);
        let s = run(&mut fake, &req(true));
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!(
            (fake.probed, fake.searched),
            (1, 1),
            "an error isn't retried"
        );
    }

    fn sig(items: &[&'static str]) -> Option<crate::app::MenuSig> {
        snapshot(items).in_menu(MenuKind::Popup).menu_sig()
    }

    fn waiting(from: Option<crate::app::MenuSig>, close_level: bool) -> SearchRequest {
        SearchRequest {
            fresh: true,
            menu_wait: Some(MenuWait {
                from,
                close_level,
                tentative: None,
            }),
            ..req(true)
        }
    }

    const PARENT: &[&str] = &["new", "open", "recent"];
    const SUB: &[&str] = &["a.txt", "b.txt"];

    #[test]
    fn a_submenu_is_labelled_once_it_appears() {
        let mut fake = Fake::new(vec![
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &waiting(sig(PARENT), false));
        assert_eq!(names(&s), SUB);
        assert_eq!((fake.probed, fake.searched, fake.closed_levels), (4, 0, 0));
    }

    #[test]
    fn going_up_closes_a_level_and_labels_the_menu_below() {
        let mut fake = Fake::new(vec![
            Ok(menu(SUB, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &waiting(sig(SUB), true));
        assert_eq!(names(&s), PARENT);
        assert_eq!((fake.closed_levels, fake.searched), (1, 0));
    }

    #[test]
    fn closing_the_last_menu_labels_the_app() {
        let mut fake = Fake::new(vec![Ok(menu(PARENT, MenuKind::Popup)), Ok(MenuProbe::None)]);
        let s = run(&mut fake, &waiting(sig(PARENT), true));
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!(s.menu(), None);
        assert_eq!((fake.closed_levels, fake.probed, fake.searched), (1, 3, 1));
    }

    #[test]
    fn a_menu_that_doesnt_change_in_time_is_labelled_anyway() {
        let mut fake = Fake::new(vec![Ok(menu(PARENT, MenuKind::Popup))]);
        let timing = MenuTiming {
            cap: Duration::ZERO,
            ..TIMING
        };
        let s = search_for_pick(&mut fake, &waiting(sig(PARENT), false), &timing).unwrap();
        assert_eq!(names(&s), PARENT, "whatever is open (owner, 2026-12-13)");
        assert_eq!(fake.probed, 1);
    }

    #[test]
    fn a_menu_bar_item_labels_the_menu_it_opens() {
        let mut fake = Fake::new(vec![
            Ok(MenuProbe::None),
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &waiting(None, false));
        assert_eq!(names(&s), PARENT);
        assert_eq!((fake.probed, fake.searched), (3, 0));
    }

    #[test]
    fn no_menu_opening_in_time_labels_the_app() {
        let mut fake = Fake::new(vec![]);
        let timing = MenuTiming {
            cap: Duration::ZERO,
            ..TIMING
        };
        let s = search_for_pick(&mut fake, &waiting(None, false), &timing).unwrap();
        assert_eq!(names(&s), ["page", "button"]);
        assert_eq!(fake.searched, 1);
    }

    #[test]
    fn an_in_window_submenu_is_found_from_the_focus() {
        let in_window = |items| Ok(Some(snapshot(items).in_menu(MenuKind::InWindow)));
        let mut fake = Fake::new(vec![])
            .with_in_window(in_window(PARENT))
            .with_in_window(in_window(SUB))
            .with_in_window(in_window(SUB));
        let from = snapshot(PARENT).in_menu(MenuKind::InWindow).menu_sig();
        let s = run(&mut fake, &waiting(from, false));
        assert_eq!(names(&s), SUB);
        assert_eq!(s.menu(), Some(MenuKind::InWindow));
        assert_eq!((fake.asked_in_window, fake.searched), (3, 0));
    }

    #[test]
    fn a_submenu_still_filling_in_is_labelled_once_it_holds() {
        // VS Code draws a submenu's items over a few frames.
        let mut fake = Fake::new(vec![
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(&["a.txt"], MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &waiting(sig(PARENT), false));
        assert_eq!(names(&s), SUB, "all of its items");
    }

    #[test]
    fn a_moment_with_no_menu_after_going_up_isnt_taken_for_none() {
        // Right after Esc closes a VS Code submenu, the focus can be
        // between menus for a moment.
        let mut fake = Fake::new(vec![
            Ok(menu(SUB, MenuKind::Popup)),
            Ok(MenuProbe::None),
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &waiting(sig(SUB), true));
        assert_eq!(names(&s), PARENT);
        assert_eq!(fake.searched, 0, "the app isn't labelled");
    }

    #[test]
    fn a_new_reading_must_hold_for_the_settle_time() {
        let mut fake = Fake::new(vec![]);
        for _ in 0..1000 {
            fake.probes.push_back(Ok(menu(SUB, MenuKind::Popup)));
        }
        let timing = MenuTiming {
            poll: Duration::from_millis(1),
            settle: Duration::from_millis(20),
            ..TIMING
        };
        let started = Instant::now();
        let s = search_for_pick(&mut fake, &waiting(sig(PARENT), false), &timing).unwrap();
        assert_eq!(names(&s), SUB);
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    fn tentative(from: Option<crate::app::MenuSig>) -> SearchRequest {
        SearchRequest {
            fresh: true,
            menu_wait: Some(MenuWait {
                from,
                close_level: false,
                tentative: Some(crate::app::ActionPath::Invoke),
            }),
            ..req(true)
        }
    }

    #[test]
    fn a_menu_bar_item_without_a_known_submenu_labels_the_menu_that_opens() {
        let mut fake = Fake::new(vec![
            Ok(MenuProbe::None),
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(PARENT, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &tentative(None));
        assert_eq!(names(&s), PARENT);
        assert_eq!(fake.searched, 0);
    }

    #[test]
    fn when_no_menu_opens_a_tentative_wait_finds_nothing() {
        let mut fake = Fake::new(vec![]);
        let timing = MenuTiming {
            tentative_cap: Duration::ZERO,
            ..TIMING
        };
        let s = search_for_pick(&mut fake, &tentative(None), &timing).unwrap();
        assert!(s.is_empty(), "the action was all there was");
        assert_eq!(fake.searched, 0, "the app isn't labelled again");
    }

    #[test]
    fn a_tentative_wait_from_a_menu_that_stays_finds_nothing() {
        // A double-click on a menu item that opened nothing.
        let mut fake = Fake::new(vec![]);
        for _ in 0..3 {
            fake.probes.push_back(Ok(menu(PARENT, MenuKind::Popup)));
        }
        let timing = MenuTiming {
            tentative_cap: Duration::ZERO,
            ..TIMING
        };
        let s = search_for_pick(&mut fake, &tentative(sig(PARENT)), &timing).unwrap();
        assert!(s.is_empty(), "the same menu isn't labelled again");
        assert_eq!(fake.searched, 0);
    }

    #[test]
    fn a_tentative_wait_from_a_menu_that_closed_finds_nothing() {
        let mut fake = Fake::new(vec![Ok(MenuProbe::None), Ok(MenuProbe::None)]);
        let s = run(&mut fake, &tentative(sig(PARENT)));
        assert!(s.is_empty());
        assert_eq!(fake.searched, 0);
    }

    #[test]
    fn a_tentative_wait_from_a_menu_labels_the_menu_it_opened() {
        // A double-click on a submenu item.
        let mut fake = Fake::new(vec![
            Ok(menu(PARENT, MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
            Ok(menu(SUB, MenuKind::Popup)),
        ]);
        let s = run(&mut fake, &tentative(sig(PARENT)));
        assert_eq!(names(&s), SUB);
    }

    #[test]
    fn a_tentative_wait_is_the_shorter_one() {
        // With no menu, a tentative wait gives up at its own cap.
        let mut fake = Fake::new(vec![]);
        let timing = MenuTiming {
            cap: Duration::from_secs(60),
            tentative_cap: Duration::ZERO,
            ..TIMING
        };
        let started = Instant::now();
        let s = search_for_pick(&mut fake, &tentative(None), &timing).unwrap();
        assert!(s.is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_wait_without_the_menu_setting_is_just_a_search() {
        let mut fake = Fake::new(vec![Ok(menu(SUB, MenuKind::Popup))]);
        let r = SearchRequest {
            menus: false,
            ..waiting(sig(PARENT), true)
        };
        assert_eq!(names(&run(&mut fake, &r)), ["page", "button"]);
        assert_eq!((fake.probed, fake.closed_levels), (0, 0));
    }

    fn w(id: u64, process: u32) -> TopWindow {
        TopWindow {
            window: WindowRef(id),
            process,
            shown: true,
            popup: true,
            floating: true,
            shadow: false,
        }
    }

    #[test]
    fn candidates_are_the_apps_windows_above_it() {
        let target = WindowRef(10);
        let windows = [
            w(1, 5), // another app's always-on-top window
            w(2, 9), // a submenu
            TopWindow {
                shadow: true,
                ..w(3, 9)
            },
            w(4, 9), // the menu
            TopWindow {
                shown: false,
                ..w(5, 9)
            },
            // Not a popup, or a popup that takes focus (a browser's
            // bubble): never a menu.
            TopWindow {
                popup: false,
                ..w(6, 9)
            },
            TopWindow {
                floating: false,
                ..w(7, 9)
            },
            w(10, 9), // the target
            w(11, 9), // below the target: another window of the app
        ];
        assert_eq!(
            menu_candidates(&windows, target),
            [WindowRef(2), WindowRef(4)],
            "topmost first, same process, shown floating popups, no shadows"
        );
        assert!(menu_candidates(&windows, WindowRef(99)).is_empty());
        assert!(menu_candidates(&[w(10, 9)], target).is_empty());
    }

    #[test]
    fn candidates_are_capped() {
        let mut windows: Vec<TopWindow> = (1..=20).map(|i| w(i, 3)).collect();
        windows.push(w(100, 3));
        let c = menu_candidates(&windows, WindowRef(100));
        assert_eq!(c.len(), MAX_MENU_CANDIDATES);
        assert_eq!(c[0], WindowRef(1));
    }

    #[test]
    fn with_no_watcher_a_recorded_focus_is_never_trusted() {
        // The bug this guards against: a pick records what it saw, and
        // with nothing counting focus changes, the count never moves on.
        let mut r = FocusRecord::new();
        r.record(1, None);
        assert_eq!(r.known(1), None, "no watcher: always ask the app");
        r.record(1, Some(WindowRef(7)));
        assert_eq!(r.known(1), None);

        r.set_watching(true);
        assert_eq!(r.known(1), Some(Some(WindowRef(7))));
        r.set_watching(false);
        assert_eq!(r.known(1), None, "a stopped watcher counts nothing either");
    }

    #[test]
    fn a_recorded_focus_holds_until_the_focus_changes() {
        let mut r = FocusRecord::new();
        r.set_watching(true);
        assert_eq!(r.known(1), None, "nothing checked yet");
        r.record(1, None);
        assert_eq!(r.known(1), Some(None));
        assert_eq!(r.known(2), None, "the focus changed since");
        r.record(2, Some(WindowRef(7)));
        assert_eq!(r.known(2), Some(Some(WindowRef(7))));
    }

    #[test]
    fn an_older_check_never_replaces_a_newer_one() {
        let mut r = FocusRecord::new();
        r.set_watching(true);
        r.record(5, Some(WindowRef(7)));
        r.record(4, None); // started before the change to 5, finished after
        assert_eq!(r.known(5), Some(Some(WindowRef(7))));
        r.record(5, None); // the same change, checked again
        assert_eq!(r.known(5), Some(None));
    }
}
