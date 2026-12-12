//! Runs the [`Machine`] against the platform shell.
//!
//! The shell implements [`Ports`]: it labels finished searches and
//! carries out each [`Effect`]. Some effects finish at once and produce
//! an event (listing windows for a window pick, focusing the chosen
//! window, a scroll session that can't start). [`Driver`] queues those
//! events and feeds them back in order, so carrying out an effect never
//! calls back into the machine while it is still handling the event
//! that caused it.

use std::collections::VecDeque;

use super::machine::{Effect, Event, Labeler, Machine};

/// What the shell provides to the driver.
pub trait Ports<H>: Labeler<H> {
    /// Carry out `effect`. Return an event if it finished at once (it
    /// is handled after the current event's other effects).
    fn apply(&mut self, effect: Effect<H>) -> Option<Event<H>>;
}

/// The machine plus its queue of events still to handle.
pub struct Driver<H> {
    machine: Machine<H>,
    queue: VecDeque<Event<H>>,
}

impl<H> Default for Driver<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H> Driver<H> {
    /// A driver with an idle machine.
    pub fn new() -> Self {
        Self {
            machine: Machine::new(),
            queue: VecDeque::new(),
        }
    }

    /// The machine (read-only: state for logs and tests).
    pub fn machine(&self) -> &Machine<H> {
        &self.machine
    }

    /// Handle `event` and every event its effects produce, in order.
    pub fn handle(&mut self, event: Event<H>, ports: &mut impl Ports<H>) {
        self.queue.push_back(event);
        while let Some(event) = self.queue.pop_front() {
            for effect in self.machine.handle(event, ports) {
                if let Some(next) = ports.apply(effect) {
                    self.queue.push_back(next);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::machine::tests::{key, pick_cmd, show, snapshot, Names, ReverseLabeler};
    use crate::app::machine::{Command, ReqId, Request};
    use crate::app::snapshot::Snapshot;
    use crate::app::source::{ActionPath, Outcome};
    use crate::app::Hint;
    use crate::scroll::PickKind;

    /// Records every effect. Window picks finish at once, like the
    /// Windows shell's window list and focus; scroll mode can be made
    /// to fail to start.
    #[derive(Default)]
    struct FakePorts {
        labeler: ReverseLabeler,
        log: Vec<String>,
        scroll_fails: bool,
        windows: Vec<&'static str>,
    }

    impl Labeler<Names> for FakePorts {
        fn label(&mut self, req: &Request, snapshot: &mut Snapshot<Names>) -> Vec<Hint> {
            self.labeler.label(req, snapshot)
        }
    }

    impl Ports<Names> for FakePorts {
        fn apply(&mut self, effect: Effect<Names>) -> Option<Event<Names>> {
            self.log.push(show(&effect));
            match effect {
                Effect::BeginSearch(req) if req.kind == PickKind::Window => {
                    Some(Event::SearchDone {
                        req: req.id,
                        result: Ok(snapshot(&self.windows)),
                    })
                }
                Effect::Perform {
                    req,
                    kind: PickKind::Window,
                    ..
                } => Some(Event::ActionDone {
                    req,
                    outcome: Outcome::Done(ActionPath::Focus),
                }),
                Effect::StartScroll if self.scroll_fails => {
                    Some(Event::ScrollEnded { follow: None })
                }
                _ => None,
            }
        }
    }

    #[test]
    fn effects_that_finish_at_once_feed_back_in_order() {
        let mut d = Driver::new();
        let mut p = FakePorts {
            windows: vec!["w1", "w2"],
            ..FakePorts::default()
        };
        d.handle(Event::Command(pick_cmd(PickKind::Window)), &mut p);
        assert_eq!(p.log, ["search#1 Window", "show#1 a,b"]);
        d.handle(Event::Input(key('a')), &mut p);
        assert_eq!(p.log[2..], ["hide#1", "perform#1 w2 Focus", "end#1 picked"]);
        assert_eq!(d.machine().state_name(), "idle");
    }

    #[test]
    fn a_scroll_session_that_cannot_start_returns_to_idle() {
        let mut d = Driver::new();
        let mut p = FakePorts {
            scroll_fails: true,
            ..FakePorts::default()
        };
        d.handle(Event::Command(Command::Scroll), &mut p);
        assert_eq!(p.log, ["start_scroll"]);
        assert_eq!(d.machine().state_name(), "idle");
    }

    #[test]
    fn hotkey_to_action_with_the_worker_replying_later() {
        let mut d = Driver::new();
        let mut p = FakePorts::default();
        d.handle(Event::Command(pick_cmd(PickKind::Element)), &mut p);
        d.handle(
            Event::SearchDone {
                req: ReqId(1),
                result: Ok(snapshot(&["x", "y"])),
            },
            &mut p,
        );
        d.handle(Event::Input(key('b')), &mut p);
        d.handle(
            Event::ActionDone {
                req: ReqId(1),
                outcome: Outcome::Done(ActionPath::Invoke),
            },
            &mut p,
        );
        assert_eq!(
            p.log,
            [
                "search#1 Element",
                "show#1 a,b",
                "hide#1",
                "perform#1 x Invoke",
                "end#1 picked"
            ]
        );
    }
}
