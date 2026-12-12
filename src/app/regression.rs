//! Issue #22, end to end through the real cache path.
//!
//! Before step 6 an element id was a key into a table the backend
//! replaced on every walk, and a cache hit handed back ids from an
//! older table: pick in window B, pick in window A (a hit), and the
//! action landed on B's control with the same number. These tests run a
//! fake source through [`get_or_walk`] with a mock clock, in the same
//! shape as the Windows backend's active-window search, so the cache,
//! the snapshot and the chosen element are the real ones. The last test
//! runs the same reproduction through the state machine, the driver
//! and the worker loop.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use super::snapshot::{number_slots, Chosen, Snapshot};
use super::source::{
    ActionPath, ElementSource, Outcome, PickContext, PreCheck, SearchRequest, WindowRef,
};
use crate::action::Action;
use crate::cache::test_clock::MockClock;
use crate::cache::{get_or_walk, CacheManager, CacheUse, Cacheable, Origin};
use crate::config::ScopeMode;
use crate::model::{Bounds, Element, ElementId, Role};

/// What a fake "native element" is: a name, so a test can see which
/// control an action reached.
type Names = Arc<Vec<&'static str>>;

/// One window's walk, as the fake caches it (like `WindowWalk`).
#[derive(Clone)]
struct FakeWalk {
    elements: Arc<[Element]>,
    names: Names,
}

impl Cacheable for FakeWalk {
    fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }
}

/// A desktop of windows, each with named buttons in walk order.
struct FakeDesktop {
    windows: HashMap<WindowRef, Vec<(&'static str, i32)>>,
    cache: Mutex<CacheManager<FakeWalk, MockClock>>,
    clock: MockClock,
    walks: RefCell<usize>,
    performed: RefCell<Vec<&'static str>>,
}

impl FakeDesktop {
    fn new(windows: &[(u64, &[(&'static str, i32)])]) -> Self {
        let clock = MockClock::new();
        Self {
            windows: windows
                .iter()
                .map(|(w, buttons)| (WindowRef(*w), buttons.to_vec()))
                .collect(),
            cache: Mutex::new(CacheManager::with_clock(500, true, clock.clone())),
            clock,
            walks: RefCell::new(0),
            performed: RefCell::new(Vec::new()),
        }
    }

    /// Walk `window` as it is now: fresh slots, fresh handle table.
    fn walk(&self, window: WindowRef) -> FakeWalk {
        *self.walks.borrow_mut() += 1;
        let buttons = self.windows.get(&window).cloned().unwrap_or_default();
        let (elements, names) = number_slots(buttons.into_iter().map(|(name, x)| {
            let element = Element {
                id: ElementId(999),
                role: Role::Button,
                name: None,
                bounds: Bounds {
                    x,
                    y: 0,
                    width: 10,
                    height: 10,
                },
            };
            (element, name)
        }));
        FakeWalk {
            elements: elements.into(),
            names: Arc::new(names),
        }
    }

    fn walks(&self) -> usize {
        *self.walks.borrow()
    }
}

impl ElementSource for FakeDesktop {
    type Handle = Names;

    fn search(&mut self, req: &SearchRequest) -> anyhow::Result<Snapshot<Names>> {
        let window = req.ctx.target.expect("tests always have a target");
        let (walk, used) = get_or_walk(&self.cache, window.0, Origin::Hotkey, || {
            Ok::<_, anyhow::Error>(self.walk(window))
        })?;
        Ok(Snapshot::new(
            walk.elements.to_vec(),
            walk.names,
            used == CacheUse::Hit,
        ))
    }

    fn perform(&self, chosen: &Chosen<Names>, _: &Action, _: PreCheck) -> Outcome {
        match chosen.handle().get(chosen.slot()) {
            Some(name) => {
                self.performed.borrow_mut().push(name);
                Outcome::Done(ActionPath::Invoke)
            }
            None => Outcome::Failed("no such slot".into()),
        }
    }
}

fn req(window: u64) -> SearchRequest {
    SearchRequest {
        scope: ScopeMode::ActiveWindow,
        ctx: PickContext {
            target: Some(WindowRef(window)),
            ..PickContext::default()
        },
    }
}

const A: u64 = 1;
const B: u64 = 2;

fn desktop() -> FakeDesktop {
    FakeDesktop::new(&[
        (A, &[("a-ok", 0), ("a-cancel", 20), ("a-help", 40)]),
        (B, &[("b-delete", 0), ("b-keep", 20)]),
    ])
}

/// Pick label `index` in `window` and return what the action reached.
fn pick(d: &mut FakeDesktop, window: u64, index: usize) -> (&'static str, bool) {
    let snapshot = d.search(&req(window)).unwrap();
    let from_cache = snapshot.from_cache();
    let chosen = snapshot.choose(index).unwrap();
    assert!(d
        .perform(&chosen, &Action::Invoke, PreCheck::Skip)
        .is_done());
    let reached = *d.performed.borrow().last().unwrap();
    (reached, from_cache)
}

#[test]
fn a_cache_hit_after_another_window_acts_on_its_own_element() {
    // The #22 reproduction: A, then B, then A again from the cache.
    let mut d = desktop();
    assert_eq!(pick(&mut d, A, 1), ("a-cancel", false));
    assert_eq!(pick(&mut d, B, 1), ("b-keep", false));
    assert_eq!(pick(&mut d, A, 1), ("a-cancel", true));
    assert_eq!(d.walks(), 2, "the second pick in A is a cache hit");
}

#[test]
fn a_hit_after_a_rewalk_of_the_same_window_still_matches() {
    // Expiry forces a fresh walk with fresh slots; the next press hits
    // the new entry and must use the new table.
    let mut d = desktop();
    pick(&mut d, A, 0);
    d.clock.advance(Duration::from_millis(501));
    assert_eq!(pick(&mut d, A, 2), ("a-help", false));
    assert_eq!(pick(&mut d, A, 2), ("a-help", true));
    assert_eq!(d.walks(), 2);
}

#[test]
fn an_older_snapshot_keeps_its_elements_after_the_window_changes() {
    // Labels drawn from one walk; meanwhile the window changes and is
    // walked again. The older snapshot still acts on what it showed.
    let mut d = desktop();
    let old = d.search(&req(A)).unwrap();
    d.clock.advance(Duration::from_millis(501));
    d.windows
        .insert(WindowRef(A), vec![("a-new", 0), ("a-ok", 20)]);
    let fresh = d.search(&req(A)).unwrap();
    assert!(!fresh.from_cache());
    let chosen = old.choose(0).unwrap();
    d.perform(&chosen, &Action::Invoke, PreCheck::Skip);
    assert_eq!(d.performed.borrow().last(), Some(&"a-ok"));
}

#[test]
fn a_sorted_cache_hit_acts_on_the_labelled_element() {
    // Sorting reorders the labels; each label must still reach the
    // element it was drawn on, on a hit as on a walk.
    let mut d = desktop();
    for expect_cached in [false, true] {
        let mut snapshot = d.search(&req(A)).unwrap();
        assert_eq!(snapshot.from_cache(), expect_cached);
        snapshot.sort_by_proximity((45, 5)); // nearest: a-help, a-cancel, a-ok
        let chosen = snapshot.choose(0).unwrap();
        d.perform(&chosen, &Action::Invoke, PreCheck::Skip);
        assert_eq!(d.performed.borrow().last(), Some(&"a-help"));
    }
}

#[test]
fn a_prewarm_entry_is_never_served_to_a_pick() {
    // The pre-warm worker's entry for A holds different handles; the
    // pick walks A itself and acts on its own walk.
    let mut d = desktop();
    let prewarmed = FakeWalk {
        elements: d.walk(WindowRef(A)).elements,
        names: Arc::new(vec!["warm-0", "warm-1", "warm-2"]),
    };
    let now = d.cache.lock().now();
    d.cache.lock().insert(A, prewarmed, Origin::Prewarm, now);
    let walks_before = d.walks();
    assert_eq!(pick(&mut d, A, 0), ("a-ok", false));
    assert_eq!(d.walks(), walks_before + 1);
}

mod through_the_machine {
    //! The #22 reproduction with every core piece in the path: hotkey
    //! command, worker search over the real cache, labels sorted by the
    //! labeler, a typed label, worker perform.

    use super::*;
    use crate::app::driver::{Driver, Ports};
    use crate::app::machine::tests::{key, ReverseLabeler};
    use crate::app::machine::{Command, Effect, Event, Labeler, PickEnd, Request};
    use crate::app::worker::{serve, Job};
    use crate::app::Hint;
    use crate::scroll::PickKind;

    /// Runs each worker job at once on the fake desktop.
    struct SyncPorts {
        desktop: FakeDesktop,
        labeler: ReverseLabeler,
        ends: Vec<PickEnd>,
        from_cache: Vec<bool>,
    }

    impl SyncPorts {
        fn run(&mut self, job: Job<Names>) -> Option<Event<Names>> {
            let mut event = None;
            serve(&mut self.desktop, [job], |r| event = Some(r.into_event()));
            event
        }
    }

    impl Labeler<Names> for SyncPorts {
        fn label(&mut self, req: &Request, snapshot: &mut Snapshot<Names>) -> Vec<Hint> {
            self.from_cache.push(snapshot.from_cache());
            self.labeler.label(req, snapshot)
        }
    }

    impl Ports<Names> for SyncPorts {
        fn apply(&mut self, effect: Effect<Names>) -> Option<Event<Names>> {
            match effect {
                Effect::BeginSearch(req) => self.run(Job::search(&req, tracing::Span::none())),
                Effect::Perform {
                    req,
                    chosen,
                    action,
                    ..
                } => self.run(Job::perform(
                    req,
                    chosen,
                    action,
                    PreCheck::Skip,
                    tracing::Span::none(),
                )),
                Effect::EndPick(s) => {
                    self.ends.push(s.end);
                    None
                }
                _ => None,
            }
        }
    }

    #[test]
    fn a_cache_hit_after_another_window_acts_on_its_own_element() {
        let mut d = Driver::new();
        let mut p = SyncPorts {
            desktop: desktop(),
            labeler: ReverseLabeler::default(),
            ends: Vec::new(),
            from_cache: Vec::new(),
        };
        // Labels go right to left: in A, `b` is on a-cancel; in B, `b`
        // is on b-delete.
        for window in [A, B, A] {
            d.handle(
                Event::Command(Command::Pick {
                    kind: PickKind::Element,
                    search: req(window),
                }),
                &mut p,
            );
            d.handle(Event::Input(key('b')), &mut p);
        }
        assert_eq!(
            *p.desktop.performed.borrow(),
            ["a-cancel", "b-delete", "a-cancel"]
        );
        assert_eq!(p.from_cache, [false, false, true]);
        assert_eq!(p.desktop.walks(), 2);
        assert!(p
            .ends
            .iter()
            .all(|e| matches!(e, PickEnd::Done(o) if o.is_done())));
        assert_eq!(d.machine().state_name(), "idle");
    }
}
