//! The worker that owns the [`ElementSource`].
//!
//! Searching and acting can take hundreds of milliseconds (a UI
//! Automation walk, an invoke into a busy app), so they run on their
//! own thread and the main thread never waits for them. [`serve`] is
//! that thread's loop: it takes [`Job`]s in order and hands each
//! [`Reply`] to a callback, which on Windows queues it for the main
//! thread and wakes it. Every reply echoes its job's [`ReqId`], so the
//! machine can drop replies for picks that were cancelled meanwhile.
//!
//! A job that panics still gets a reply (an error), and the worker
//! keeps serving: otherwise the pick would wait for a reply forever and
//! every later pick would queue behind a thread that is gone.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use crate::action::Action;

use super::machine::{Event, ReqId, Request};
use super::snapshot::{Chosen, Snapshot};
use super::source::{ElementSource, Outcome, PreCheck, SearchRequest};

/// Work for the worker.
#[derive(Debug)]
pub enum Job<H> {
    /// Search for a pick's elements.
    Search {
        /// The pick.
        req: ReqId,
        /// What to search.
        search: SearchRequest,
        /// When the job was sent (telemetry `search_queue_us`).
        queued_at: Instant,
    },
    /// Act on a chosen element.
    Perform {
        /// The pick.
        req: ReqId,
        /// The element and the handles of its snapshot.
        chosen: Chosen<H>,
        /// What to do.
        action: Action,
        /// Whether to check the element first.
        check: PreCheck,
        /// When the job was sent.
        queued_at: Instant,
    },
}

impl<H> Job<H> {
    /// A search for `req`, sent now.
    pub fn search(req: &Request) -> Self {
        Self::Search {
            req: req.id,
            search: req.search,
            queued_at: Instant::now(),
        }
    }

    /// An action for `req`, sent now.
    pub fn perform(req: ReqId, chosen: Chosen<H>, action: Action, check: PreCheck) -> Self {
        Self::Perform {
            req,
            chosen,
            action,
            check,
            queued_at: Instant::now(),
        }
    }
}

/// How long a job waited and ran (telemetry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobTiming {
    /// From sending the job to the worker starting it.
    pub queued: Duration,
    /// Running it.
    pub ran: Duration,
}

/// The worker's answer to one job.
#[derive(Debug)]
pub enum Reply<H> {
    /// A search finished.
    Searched {
        /// The pick.
        req: ReqId,
        /// The elements, or the error formatted for the log.
        result: Result<Snapshot<H>, String>,
        /// Queue and run time.
        timing: JobTiming,
    },
    /// An action finished.
    Performed {
        /// The pick.
        req: ReqId,
        /// What happened.
        outcome: Outcome,
        /// Queue and run time.
        timing: JobTiming,
    },
}

impl<H> Reply<H> {
    /// The pick this reply belongs to.
    pub fn req(&self) -> ReqId {
        match self {
            Self::Searched { req, .. } | Self::Performed { req, .. } => *req,
        }
    }

    /// Queue and run time.
    pub fn timing(&self) -> JobTiming {
        match self {
            Self::Searched { timing, .. } | Self::Performed { timing, .. } => *timing,
        }
    }

    /// The machine event this reply becomes.
    pub fn into_event(self) -> Event<H> {
        match self {
            Self::Searched { req, result, .. } => Event::SearchDone { req, result },
            Self::Performed { req, outcome, .. } => Event::ActionDone { req, outcome },
        }
    }
}

/// Run jobs until `jobs` ends (the sender hung up), in order, handing
/// each reply to `reply`. A job that panics is answered with an error
/// and the loop goes on.
pub fn serve<S: ElementSource>(
    source: &mut S,
    jobs: impl IntoIterator<Item = Job<S::Handle>>,
    mut reply: impl FnMut(Reply<S::Handle>),
) {
    for job in jobs {
        let started = Instant::now();
        match job {
            Job::Search {
                req,
                search,
                queued_at,
            } => {
                let result = catch_unwind(AssertUnwindSafe(|| source.search(&search)))
                    .unwrap_or_else(|panic| Err(anyhow::anyhow!(panicked("search", &panic))))
                    .map_err(|e| format!("{e:#}"));
                reply(Reply::Searched {
                    req,
                    result,
                    timing: timing(queued_at, started),
                });
            }
            Job::Perform {
                req,
                chosen,
                action,
                check,
                queued_at,
            } => {
                let outcome =
                    catch_unwind(AssertUnwindSafe(|| source.perform(&chosen, &action, check)))
                        .unwrap_or_else(|panic| Outcome::Failed(panicked("action", &panic)));
                // The chosen element's handles go with the job; drop
                // them here, on the thread that owns the source.
                drop(chosen);
                reply(Reply::Performed {
                    req,
                    outcome,
                    timing: timing(queued_at, started),
                });
            }
        }
    }
}

/// Log a job's panic and describe it for the reply.
fn panicked(job: &str, panic: &Box<dyn std::any::Any + Send>) -> String {
    let message = panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into());
    tracing::error!(job, %message, "worker job panicked");
    format!("{job} panicked: {message}")
}

fn timing(queued_at: Instant, started: Instant) -> JobTiming {
    JobTiming {
        queued: started.saturating_duration_since(queued_at),
        ran: started.elapsed(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::app::machine::tests::{snapshot, Names};
    use crate::app::source::{ActionPath, PickContext};
    use crate::config::ScopeMode;
    use crate::scroll::PickKind;

    /// Answers searches by scope (active window finds two buttons, all
    /// windows fails); acting works only on "ok".
    #[derive(Default)]
    struct Fake {
        searches: usize,
    }

    impl ElementSource for Fake {
        type Handle = Names;

        fn search(&mut self, req: &SearchRequest) -> anyhow::Result<Snapshot<Names>> {
            self.searches += 1;
            match req.scope {
                ScopeMode::AllWindows => {
                    Err(anyhow::anyhow!("walk failed").context("searching all windows"))
                }
                _ => Ok(snapshot(&["ok", "help"])),
            }
        }

        fn perform(&self, chosen: &Chosen<Names>, _: &Action, _: PreCheck) -> Outcome {
            match chosen.handle()[chosen.slot()] {
                "ok" => Outcome::Done(ActionPath::Invoke),
                name => Outcome::Failed(format!("can't act on {name}")),
            }
        }
    }

    fn request(id: u64, scope: ScopeMode) -> Request {
        Request {
            id: ReqId(id),
            kind: PickKind::Element,
            search: SearchRequest {
                scope,
                ctx: PickContext::default(),
            },
        }
    }

    #[test]
    fn jobs_run_in_order_and_replies_echo_their_request() {
        let mut fake = Fake::default();
        let (tx, rx) = mpsc::channel();
        tx.send(Job::search(&request(1, ScopeMode::ActiveWindow)))
            .unwrap();
        let chosen = snapshot(&["ok", "help"]).choose(1).unwrap();
        tx.send(Job::perform(
            ReqId(2),
            chosen,
            Action::Invoke,
            PreCheck::Skip,
        ))
        .unwrap();
        tx.send(Job::search(&request(3, ScopeMode::AllWindows)))
            .unwrap();
        drop(tx);

        let mut replies = Vec::new();
        serve(&mut fake, rx, |r| replies.push(r));

        assert_eq!(
            replies.iter().map(Reply::req).collect::<Vec<_>>(),
            [ReqId(1), ReqId(2), ReqId(3)]
        );
        assert!(matches!(&replies[0], Reply::Searched { result: Ok(s), .. } if s.len() == 2));
        assert!(matches!(
            &replies[1],
            Reply::Performed { outcome: Outcome::Failed(e), .. } if e == "can't act on help"
        ));
        assert!(matches!(
            &replies[2],
            Reply::Searched { result: Err(e), .. } if e == "searching all windows: walk failed"
        ));
        assert_eq!(fake.searches, 2);
    }

    #[test]
    fn replies_become_machine_events() {
        let reply: Reply<Names> = Reply::Performed {
            req: ReqId(4),
            outcome: Outcome::Done(ActionPath::Invoke),
            timing: JobTiming {
                queued: Duration::ZERO,
                ran: Duration::ZERO,
            },
        };
        assert!(matches!(
            reply.into_event(),
            Event::ActionDone {
                req: ReqId(4),
                outcome: Outcome::Done(ActionPath::Invoke)
            }
        ));
    }

    #[test]
    fn the_worker_drops_a_performed_elements_handles() {
        let mut fake = Fake::default();
        let snap = snapshot(&["ok"]);
        let handles = std::sync::Arc::clone(snap.handle());
        let job = Job::perform(
            ReqId(1),
            snap.choose(0).unwrap(),
            Action::Invoke,
            PreCheck::Skip,
        );
        serve(&mut fake, [job], |_| {
            assert_eq!(
                std::sync::Arc::strong_count(&handles),
                1,
                "released before the reply is sent"
            )
        });
    }

    /// Panics on every job, then works.
    struct Explodes {
        armed: bool,
    }

    impl ElementSource for Explodes {
        type Handle = Names;

        fn search(&mut self, _: &SearchRequest) -> anyhow::Result<Snapshot<Names>> {
            if std::mem::take(&mut self.armed) {
                panic!("walk blew up");
            }
            Ok(snapshot(&["ok"]))
        }

        fn perform(&self, _: &Chosen<Names>, _: &Action, _: PreCheck) -> Outcome {
            panic!("invoke blew up {}", 7);
        }
    }

    #[test]
    fn a_panicking_job_is_answered_and_the_worker_goes_on() {
        let mut source = Explodes { armed: true };
        let jobs = [
            Job::search(&request(1, ScopeMode::ActiveWindow)),
            Job::perform(
                ReqId(2),
                snapshot(&["ok"]).choose(0).unwrap(),
                Action::Invoke,
                PreCheck::Skip,
            ),
            Job::search(&request(3, ScopeMode::ActiveWindow)),
        ];
        let mut replies = Vec::new();
        serve(&mut source, jobs, |r| replies.push(r));
        assert!(matches!(
            &replies[0],
            Reply::Searched { result: Err(e), .. } if e == "search panicked: walk blew up"
        ));
        assert!(matches!(
            &replies[1],
            Reply::Performed { outcome: Outcome::Failed(e), .. }
                if e == "action panicked: invoke blew up 7"
        ));
        assert!(matches!(&replies[2], Reply::Searched { result: Ok(_), .. }));
    }

    #[test]
    fn the_loop_ends_when_the_sender_hangs_up() {
        let (tx, rx) = mpsc::channel::<Job<Names>>();
        let worker = std::thread::spawn(move || {
            let mut fake = Fake::default();
            serve(&mut fake, rx, |_| {});
        });
        drop(tx);
        worker.join().unwrap();
    }
}
