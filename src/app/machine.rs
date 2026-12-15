//! The pick flow as a state machine (roadmap step 6).
//!
//! [`Machine`] decides what every event means and answers with
//! [`Effect`]s for the platform shell to carry out. It never blocks, so
//! the main thread's message loop stays the only loop: the search and
//! the action run on a worker (see [`super::worker`]), and their replies
//! come back as events.
//!
//! ```text
//!            pick hotkey              labels ready             label typed
//!   Idle ───────────────▶ Searching ─────────────▶ Picking ─────────────▶ Acting
//!    ▲  ▲                    │ same hotkey,          │ Esc, same hotkey,     │ action
//!    │  │                    │ Esc, cancel           │ click, wheel, …       │ done
//!    │  └────────────────────┴───────────────────────┘                       │
//!    └───────────────────────────────────────────────────────────────────────┘
//!   Idle ◀─────▶ Scrolling   (scroll hotkey; the session ends itself or is stopped)
//! ```
//!
//! The rules, as the owner decided them (2026-11-22):
//!
//! - **Nothing queues.** The pick hotkey while its labels show, or while
//!   the search runs, closes the pick (`cancel_by = hotkey`). The other
//!   picker's hotkey, the scroll hotkey and the Settings hotkey cancel
//!   the pick (`other_hotkey`) and then start.
//! - **Replies carry their request id.** A search reply for a pick that
//!   was cancelled is dropped, along with its handles.
//! - **A hotkey while an action runs starts a new pick at once.** The
//!   old action still ends its own pick when its reply arrives.
//! - **Labels appear only when they're ready**; nothing is drawn while
//!   the search runs.
//! - Matching, the modifier rules and the label order are unchanged
//!   (see [`PickSession`], [`PickModifier`]).
//! - **The action checks first** (issue #22, roadmap step 6 PR 5): if
//!   the element is gone, or has moved and its labels came from the
//!   cache, nothing is done and the pick searches again (no cache) and
//!   shows fresh labels, at most [`MAX_RESEARCHES`] times. A moved
//!   element whose labels came from a search for this pick is acted on:
//!   it's still the element the user picked.
//! - **Through the menus** (roadmap step 7b): picking a menu item that
//!   opened a submenu ([`ActionPath::Submenu`]) searches again, waiting
//!   for the submenu, and shows its labels, when the request follows
//!   submenus. Backspace with nothing typed on a menu's labels closes
//!   that menu level and labels what is open then: the menu it came
//!   from, or, with none left, the app (owner, 2026-12-13). On labels
//!   that aren't a menu's it cancels the pick (owner, 2026-12-14). A
//!   double- or right-click on a menu item looks briefly for a menu it
//!   opened, as a plain pick of a menu-bar item does. The steps are
//!   searches of the same pick, like a re-search, so they can be
//!   cancelled the same way and the pick keeps one record.

use std::collections::HashMap;

use crate::action::Action;
use crate::model::Role;
use crate::scroll::{ExitReason, PickKind};

use super::hints::{Hint, PickModifier};
use super::pick::{PickKey, PickSession, PickStep};
use super::snapshot::{Chosen, Snapshot};
use super::source::{ActionPath, MenuKind, MenuSig, MenuWait, Outcome, PreCheck, SearchRequest};

/// How many times a pick searches again after its element went stale
/// before it gives up (owner, 2026-11-22).
pub const MAX_RESEARCHES: u32 = 2;

/// One pick, from its hotkey to its end. Every reply names the request
/// it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReqId(pub u64);

/// A pick that was asked for: which picker, and what to search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// This pick's id.
    pub id: ReqId,
    /// Element or window picker.
    pub kind: PickKind,
    /// What to search, and where the user was when the hotkey arrived.
    /// For window picks only the context matters.
    pub search: SearchRequest,
    /// Searches run again because the picked element went stale (0 for
    /// the hotkey's own search).
    pub researches: u32,
    /// Submenus the pick went into.
    pub submenus: u32,
    /// Menu levels closed with Backspace.
    pub menu_backs: u32,
}

/// Something the user asked jumpkey to do (a hotkey, the tray, or the
/// follow-up of a scroll session).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Run a picker. The shell captures the context when the hotkey
    /// arrives, so the search and the label order can't disagree.
    Pick {
        /// Element or window picker.
        kind: PickKind,
        /// What to search.
        search: SearchRequest,
    },
    /// Toggle scroll mode.
    Scroll,
    /// Open Settings.
    Settings,
}

/// How a pick was closed without acting (telemetry `cancel_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelBy {
    /// Esc.
    Esc,
    /// A mouse button press away from the labels.
    Click,
    /// Focus or the foreground window moved away with no recent click.
    FocusLost,
    /// The mouse wheel.
    Wheel,
    /// Session locked or the desktop switched.
    Lock,
    /// The same picker's hotkey again (toggle).
    Hotkey,
    /// Another of jumpkey's hotkeys (the other picker, scroll mode,
    /// Settings), which then runs.
    OtherHotkey,
    /// jumpkey is exiting.
    Quit,
    /// The main thread didn't take input for 2 s, so the keyboard hook
    /// let keys through and the pick closed.
    Stalled,
    /// Backspace with nothing typed, on labels that aren't a menu's.
    Backspace,
}

impl CancelBy {
    /// Whitelist-friendly telemetry string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Esc => "esc",
            Self::Click => "click",
            Self::FocusLost => "focus_lost",
            Self::Wheel => "wheel",
            Self::Lock => "lock",
            Self::Hotkey => "hotkey",
            Self::OtherHotkey => "other_hotkey",
            Self::Quit => "quit",
            Self::Stalled => "stalled",
            Self::Backspace => "backspace",
        }
    }
}

/// Keyboard and mouse input that matters to a pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A key press, with the Ctrl / Shift state the user added after
    /// the hotkey.
    Key {
        /// The key.
        key: PickKey,
        /// Modifier held on it.
        modifier: PickModifier,
    },
    /// Something that closes the pick (a click, the wheel, focus moving
    /// away, a lock).
    Cancel(CancelBy),
}

/// Everything the machine reacts to.
#[derive(Debug)]
pub enum Event<H> {
    /// The user asked for something.
    Command(Command),
    /// Keyboard or mouse input.
    Input(Input),
    /// The search for `req` finished. An `Err` holds the error, already
    /// formatted for the log.
    SearchDone {
        /// The request it answers.
        req: ReqId,
        /// The elements found.
        result: Result<Snapshot<H>, String>,
    },
    /// The action for `req` finished.
    ActionDone {
        /// The request it answers.
        req: ReqId,
        /// What happened.
        outcome: Outcome,
    },
    /// The labels for `req` couldn't be shown.
    LabelsFailed {
        /// The request.
        req: ReqId,
        /// Why, formatted for the log.
        error: String,
    },
    /// Scroll mode ended by itself (Esc, a click, its own chord
    /// handling, …) or failed to start. `follow` is what the user asked
    /// for next, if anything.
    ScrollEnded {
        /// The command to run now.
        follow: Option<Command>,
    },
    /// jumpkey is exiting.
    Quit,
}

/// What the shell should do.
#[derive(Debug)]
pub enum Effect<H> {
    /// Start searching. Element picks go to the worker; window picks
    /// list windows.
    BeginSearch(Request),
    /// Show the labels for `req`. `hints` are in label order.
    ShowLabels {
        /// The request.
        req: ReqId,
        /// Element or window picker (for the style).
        kind: PickKind,
        /// What to draw.
        hints: Vec<Hint>,
    },
    /// What has been typed towards a label changed.
    SetTyped {
        /// The request.
        req: ReqId,
        /// The prefix typed so far.
        typed: String,
    },
    /// Take the labels down.
    HideLabels {
        /// The request.
        req: ReqId,
    },
    /// Act on the chosen element or window.
    Perform {
        /// The request.
        req: ReqId,
        /// Element or window picker.
        kind: PickKind,
        /// The element whose label was typed, with the handles of the
        /// snapshot its label came from.
        chosen: Chosen<H>,
        /// What to do with it.
        action: Action,
        /// What to check before acting.
        check: PreCheck,
    },
    /// Start a scroll mode session.
    StartScroll,
    /// End the scroll mode session.
    StopScroll(ExitReason),
    /// Open Settings (modal; the shell discards hotkeys while it's open).
    OpenSettings,
    /// A pick is over (telemetry and user-facing messages).
    EndPick(PickSummary),
}

/// How a pick ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickEnd {
    /// A label was typed and the action ran.
    Done(Outcome),
    /// Closed without acting.
    Cancelled(CancelBy),
    /// The search found nothing.
    Empty,
    /// The search or the labels failed.
    Failed(String),
    /// A label was typed, but jumpkey exited before the action reported
    /// back, so whether it worked isn't known.
    Interrupted,
}

impl PickEnd {
    /// Telemetry `outcome`: `picked`, `cancelled`, `empty`, `error` or
    /// `interrupted`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Done(_) => "picked",
            Self::Cancelled(_) => "cancelled",
            Self::Empty => "empty",
            Self::Failed(_) => "error",
            Self::Interrupted => "interrupted",
        }
    }
}

/// One finished pick, for telemetry and the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickSummary {
    /// The request.
    pub req: ReqId,
    /// Element or window picker.
    pub kind: PickKind,
    /// How it ended.
    pub end: PickEnd,
    /// Elements (or windows) found; 0 when the search didn't finish.
    pub count: usize,
    /// Whether the search was served from the cache.
    pub from_cache: bool,
    /// Where the open menu whose items were labelled was found, if the
    /// labels were on a menu (telemetry `menu_source`).
    pub menu: Option<MenuKind>,
    /// Characters typed into the labels.
    pub keys: u32,
    /// Backspaces pressed.
    pub backspaces: u32,
    /// The modifier on the completing key (element picks that acted).
    pub modifier: Option<PickModifier>,
    /// Searches run again after the picked element went stale.
    pub researches: u32,
    /// The element was still stale after the last search the pick may
    /// run, and the pick was still the user's current one: the user is
    /// told, since nothing happened.
    pub gave_up: bool,
    /// Submenus the pick went into.
    pub submenus: u32,
    /// Menu levels closed with Backspace.
    pub menu_backs: u32,
}

impl PickSummary {
    fn new(req: &Request, end: PickEnd) -> Self {
        Self {
            req: req.id,
            kind: req.kind,
            end,
            count: 0,
            from_cache: false,
            menu: None,
            keys: 0,
            backspaces: 0,
            modifier: None,
            researches: req.researches,
            gave_up: false,
            submenus: req.submenus,
            menu_backs: req.menu_backs,
        }
    }
}

/// Orders a search's results and labels them. The shell implements it
/// with the current hint engine and the request's scope, so a config
/// change during the search uses the new alphabet but the scope the
/// pick started with.
pub trait Labeler<H> {
    /// Sort `snapshot` (it keeps each element's slot) and return one
    /// hint per element, in the new order.
    fn label(&mut self, req: &Request, snapshot: &mut Snapshot<H>) -> Vec<Hint>;
}

/// Where the machine is.
enum State<H> {
    Idle,
    Searching(Request),
    Picking(Box<Picking<H>>),
    /// The last pick's action is running; nothing is on screen.
    Acting(ReqId),
    Scrolling,
}

struct Picking<H> {
    req: Request,
    snapshot: Snapshot<H>,
    session: PickSession,
    keys: u32,
    backspaces: u32,
}

impl<H> Picking<H> {
    fn summary(&self, end: PickEnd) -> PickSummary {
        PickSummary {
            count: self.snapshot.len(),
            from_cache: self.snapshot.from_cache(),
            menu: self.snapshot.menu(),
            keys: self.keys,
            backspaces: self.backspaces,
            ..PickSummary::new(&self.req, end)
        }
    }
}

/// A pick whose action is running: everything its summary needs
/// except how it ended, which only the action's reply can say.
struct Running {
    req: Request,
    count: usize,
    from_cache: bool,
    menu: Option<MenuKind>,
    /// The menu whose labels showed, if they were a menu's.
    menu_sig: Option<MenuSig>,
    /// An element pick of a menu item.
    menu_item: bool,
    keys: u32,
    backspaces: u32,
    modifier: Option<PickModifier>,
}

impl Running {
    fn end(self, end: PickEnd) -> PickSummary {
        PickSummary {
            count: self.count,
            from_cache: self.from_cache,
            menu: self.menu,
            keys: self.keys,
            backspaces: self.backspaces,
            modifier: self.modifier,
            ..PickSummary::new(&self.req, end)
        }
    }
}

/// The pick flow. See the module docs.
pub struct Machine<H> {
    state: State<H>,
    next_id: u64,
    /// Picks whose action is running, ended when its reply arrives.
    acting: HashMap<ReqId, Running>,
    /// Keys and backspaces typed before a re-search, added to the
    /// labels typed after it.
    carried: Option<(ReqId, u32, u32)>,
}

impl<H> Default for Machine<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H> Machine<H> {
    /// An idle machine.
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            next_id: 1,
            acting: HashMap::new(),
            carried: None,
        }
    }

    /// Short name of the current state (logs and tests).
    pub fn state_name(&self) -> &'static str {
        match self.state {
            State::Idle => "idle",
            State::Searching(_) => "searching",
            State::Picking(_) => "picking",
            State::Acting(_) => "acting",
            State::Scrolling => "scrolling",
        }
    }

    /// The pick whose search is running or whose labels show.
    pub fn live_request(&self) -> Option<ReqId> {
        match &self.state {
            State::Searching(req) => Some(req.id),
            State::Picking(p) => Some(p.req.id),
            _ => None,
        }
    }

    /// Picks whose action hasn't reported back.
    pub fn actions_running(&self) -> usize {
        self.acting.len()
    }

    /// React to one event. `labeler` orders and labels a finished
    /// search.
    pub fn handle(&mut self, event: Event<H>, labeler: &mut impl Labeler<H>) -> Vec<Effect<H>> {
        let mut out = Vec::new();
        match event {
            Event::Command(cmd) => self.command(cmd, &mut out),
            Event::Input(input) => self.input(input, &mut out),
            Event::SearchDone { req, result } => self.search_done(req, result, labeler, &mut out),
            Event::ActionDone { req, outcome } => self.action_done(req, outcome, &mut out),
            Event::LabelsFailed { req, error } => {
                if matches!(&self.state, State::Picking(p) if p.req.id == req) {
                    self.end_live(PickEnd::Failed(error), &mut out);
                }
            }
            Event::ScrollEnded { follow } => {
                if matches!(self.state, State::Scrolling) {
                    self.state = State::Idle;
                    if let Some(cmd) = follow {
                        self.command(cmd, &mut out);
                    }
                }
            }
            Event::Quit => self.quit(&mut out),
        }
        out
    }

    /// jumpkey is exiting: close whatever is open and end every pick,
    /// so each still writes its record.
    fn quit(&mut self, out: &mut Vec<Effect<H>>) {
        if self.live_request().is_some() {
            self.end_live(PickEnd::Cancelled(CancelBy::Quit), out);
        }
        if matches!(self.state, State::Scrolling) {
            out.push(Effect::StopScroll(ExitReason::Quit));
        }
        self.state = State::Idle;
        let mut running: Vec<Running> = self.acting.drain().map(|(_, r)| r).collect();
        running.sort_by_key(|r| r.req.id);
        for r in running {
            out.push(Effect::EndPick(r.end(PickEnd::Interrupted)));
        }
    }

    fn command(&mut self, cmd: Command, out: &mut Vec<Effect<H>>) {
        // A pick on its way (searching or showing labels) is closed by
        // any of jumpkey's hotkeys; only a different command runs next.
        if let Some(live_kind) = self.live_kind() {
            let same = matches!(cmd, Command::Pick { kind, .. } if kind == live_kind);
            let by = if same {
                CancelBy::Hotkey
            } else {
                CancelBy::OtherHotkey
            };
            self.end_live(PickEnd::Cancelled(by), out);
            if same {
                return;
            }
        }
        if matches!(self.state, State::Scrolling) {
            let reason = match cmd {
                Command::Scroll => ExitReason::Hotkey,
                Command::Pick { .. } => ExitReason::Pick,
                Command::Settings => ExitReason::Settings,
            };
            out.push(Effect::StopScroll(reason));
            self.state = State::Idle;
            if cmd == Command::Scroll {
                return;
            }
        }
        // Idle or Acting: start what was asked for.
        match cmd {
            Command::Pick { kind, search } => {
                let req = Request {
                    id: ReqId(self.next_id),
                    kind,
                    search,
                    researches: 0,
                    submenus: 0,
                    menu_backs: 0,
                };
                self.next_id += 1;
                self.state = State::Searching(req);
                out.push(Effect::BeginSearch(req));
            }
            Command::Scroll => {
                self.state = State::Scrolling;
                out.push(Effect::StartScroll);
            }
            Command::Settings => {
                self.state = State::Idle;
                out.push(Effect::OpenSettings);
            }
        }
    }

    /// The picker whose search is running or whose labels show. A
    /// hotkey for the same picker closes it rather than starting one.
    pub fn live_kind(&self) -> Option<PickKind> {
        match &self.state {
            State::Searching(req) => Some(req.kind),
            State::Picking(p) => Some(p.req.kind),
            _ => None,
        }
    }

    /// End the searching or picking pick, hiding its labels if shown.
    /// The summary of a pick that ends while searching, with the keys
    /// typed before a re-search.
    fn searching_summary(&mut self, req: &Request, end: PickEnd) -> PickSummary {
        let (keys, backspaces) = self.take_carried(req.id);
        PickSummary {
            keys,
            backspaces,
            ..PickSummary::new(req, end)
        }
    }

    /// Keys and backspaces typed before `req`'s re-search (0 if none).
    fn take_carried(&mut self, req: ReqId) -> (u32, u32) {
        match self.carried.take() {
            Some((id, keys, backspaces)) if id == req => (keys, backspaces),
            _ => (0, 0),
        }
    }

    fn end_live(&mut self, end: PickEnd, out: &mut Vec<Effect<H>>) {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Searching(req) => {
                let summary = self.searching_summary(&req, end);
                out.push(Effect::EndPick(summary));
            }
            State::Picking(p) => {
                out.push(Effect::HideLabels { req: p.req.id });
                out.push(Effect::EndPick(p.summary(end)));
            }
            other => self.state = other,
        }
    }

    fn input(&mut self, input: Input, out: &mut Vec<Effect<H>>) {
        match (&mut self.state, input) {
            (State::Searching(_), Input::Cancel(by)) => self.end_live(PickEnd::Cancelled(by), out),
            (
                State::Searching(_),
                Input::Key {
                    key: PickKey::Esc, ..
                },
            ) => self.end_live(PickEnd::Cancelled(CancelBy::Esc), out),
            (State::Picking(_), Input::Cancel(by)) => self.end_live(PickEnd::Cancelled(by), out),
            (State::Picking(p), Input::Key { key, modifier }) => {
                if key == PickKey::Backspace && p.session.typed().is_empty() {
                    if let Some(from) = p.snapshot.menu_sig() {
                        self.menu_back(from, out);
                    } else {
                        // Nothing left to go back to: the pick is over
                        // (owner, 2026-12-14).
                        p.backspaces += 1;
                        self.end_live(PickEnd::Cancelled(CancelBy::Backspace), out);
                    }
                    return;
                }
                let step = p.session.on_key(key, modifier);
                if step.typed_a_char() {
                    p.keys += 1;
                }
                match step {
                    PickStep::Unchanged => {}
                    PickStep::Typed | PickStep::Reset | PickStep::Erased => {
                        if step == PickStep::Erased {
                            p.backspaces += 1;
                        }
                        out.push(Effect::SetTyped {
                            req: p.req.id,
                            typed: p.session.typed().to_owned(),
                        });
                    }
                    PickStep::Cancel => self.end_live(PickEnd::Cancelled(CancelBy::Esc), out),
                    PickStep::Complete { index, modifier } => self.complete(index, modifier, out),
                }
            }
            // Searching ignores other keys (they reach the app); idle,
            // acting and scrolling have no labels to type into.
            _ => {}
        }
    }

    fn complete(&mut self, index: usize, modifier: PickModifier, out: &mut Vec<Effect<H>>) {
        let State::Picking(p) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        out.push(Effect::HideLabels { req: p.req.id });
        let (action, modifier, check) = match p.req.kind {
            PickKind::Element => (
                modifier.element_action(),
                Some(modifier),
                PreCheck::for_labels(p.snapshot.from_cache()),
            ),
            // Focusing a window has no double- or right-click variant,
            // and a window that moved is still the window picked.
            PickKind::Window => (Action::Focus, None, PreCheck::Exists),
        };
        let running = Running {
            req: p.req,
            count: p.snapshot.len(),
            from_cache: p.snapshot.from_cache(),
            menu: p.snapshot.menu(),
            menu_sig: p.snapshot.menu_sig(),
            menu_item: p.req.kind == PickKind::Element
                && p.snapshot
                    .elements()
                    .get(index)
                    .is_some_and(|e| e.role == Role::MenuItem),
            keys: p.keys,
            backspaces: p.backspaces,
            modifier,
        };
        let Picking { req, snapshot, .. } = *p;
        match snapshot.choose(index) {
            Some(chosen) => {
                self.acting.insert(req.id, running);
                self.state = State::Acting(req.id);
                out.push(Effect::Perform {
                    req: req.id,
                    kind: req.kind,
                    chosen,
                    action,
                    check,
                });
            }
            None => out.push(Effect::EndPick(
                running.end(PickEnd::Failed("picked label has no element".into())),
            )),
        }
    }

    /// Backspace with nothing typed on the labels of menu `from`: close
    /// that level and label what is open then.
    fn menu_back(&mut self, from: MenuSig, out: &mut Vec<Effect<H>>) {
        let State::Picking(p) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        out.push(Effect::HideLabels { req: p.req.id });
        let again = Request {
            search: SearchRequest {
                fresh: true,
                menu_wait: Some(MenuWait {
                    from: Some(from),
                    close_level: true,
                    tentative: None,
                }),
                ..p.req.search
            },
            menu_backs: p.req.menu_backs + 1,
            ..p.req
        };
        self.carried = Some((again.id, p.keys, p.backspaces + 1));
        self.state = State::Searching(again);
        out.push(Effect::BeginSearch(again));
    }

    fn search_done(
        &mut self,
        req: ReqId,
        result: Result<Snapshot<H>, String>,
        labeler: &mut impl Labeler<H>,
        out: &mut Vec<Effect<H>>,
    ) {
        let request = match &self.state {
            State::Searching(r) if r.id == req => *r,
            // A cancelled pick's reply: drop it (and its handles).
            _ => return,
        };
        self.state = State::Idle;
        let (keys, backspaces) = self.take_carried(req);
        let base = |end| PickSummary {
            keys,
            backspaces,
            ..PickSummary::new(&request, end)
        };
        let mut snapshot = match result {
            Ok(s) => s,
            Err(error) => {
                out.push(Effect::EndPick(base(PickEnd::Failed(error))));
                return;
            }
        };
        let tentative = request.search.menu_wait.and_then(|w| w.tentative);
        if let (Some(path), true) = (tentative, snapshot.is_empty()) {
            // A menu item was invoked and no menu opened: the pick was
            // that action.
            out.push(Effect::EndPick(base(PickEnd::Done(Outcome::Done(path)))));
            return;
        }
        let request = if tentative.is_some() {
            Request {
                submenus: request.submenus + 1,
                ..request
            }
        } else {
            request
        };
        if snapshot.is_empty() {
            out.push(Effect::EndPick(PickSummary {
                from_cache: snapshot.from_cache(),
                menu: snapshot.menu(),
                ..base(PickEnd::Empty)
            }));
            return;
        }
        let hints = labeler.label(&request, &mut snapshot);
        if hints.len() != snapshot.len() {
            let error = format!("{} labels for {} elements", hints.len(), snapshot.len());
            out.push(Effect::EndPick(PickSummary {
                count: snapshot.len(),
                from_cache: snapshot.from_cache(),
                menu: snapshot.menu(),
                ..base(PickEnd::Failed(error))
            }));
            return;
        }
        let session = PickSession::new(hints.iter().map(|h| h.label.clone()).collect());
        out.push(Effect::ShowLabels {
            req,
            kind: request.kind,
            hints,
        });
        self.state = State::Picking(Box::new(Picking {
            req: request,
            snapshot,
            session,
            keys,
            backspaces,
        }));
    }

    fn action_done(&mut self, req: ReqId, outcome: Outcome, out: &mut Vec<Effect<H>>) {
        let current = matches!(self.state, State::Acting(r) if r == req);
        if current {
            self.state = State::Idle;
        }
        let Some(running) = self.acting.remove(&req) else {
            return;
        };
        // A submenu opened: go on into it, if the pick follows submenus
        // and the user hasn't moved on. A menu item invoked outside any
        // menu (a menu-bar item that doesn't report its menu, as in VS
        // Code), or double- or right-clicked anywhere, may have opened
        // one: look, briefly.
        let search = running.req.search;
        let clicked = running.modifier.is_some_and(|m| m != PickModifier::None);
        let step = match outcome {
            Outcome::Done(ActionPath::Submenu) => Some(None),
            Outcome::Done(path) if running.menu_item && (running.menu_sig.is_none() || clicked) => {
                Some(Some(path))
            }
            _ => None,
        };
        if let (Some(tentative), true) = (step, current && search.menus && search.follow_submenus) {
            let again = Request {
                search: SearchRequest {
                    fresh: true,
                    menu_wait: Some(MenuWait {
                        from: running.menu_sig,
                        close_level: false,
                        tentative,
                    }),
                    ..search
                },
                // A tentative step counts once a menu turns up.
                submenus: running.req.submenus + u32::from(tentative.is_none()),
                ..running.req
            };
            self.carried = Some((again.id, running.keys, running.backspaces));
            self.state = State::Searching(again);
            out.push(Effect::BeginSearch(again));
            return;
        }
        // Stale: search again and show fresh labels, unless the user has
        // moved on (another pick started) or the pick is out of tries.
        if matches!(outcome, Outcome::Stale(_))
            && current
            && running.req.researches < MAX_RESEARCHES
        {
            let again = Request {
                search: SearchRequest {
                    fresh: true,
                    menu_wait: None,
                    ..running.req.search
                },
                researches: running.req.researches + 1,
                ..running.req
            };
            self.carried = Some((again.id, running.keys, running.backspaces));
            self.state = State::Searching(again);
            out.push(Effect::BeginSearch(again));
            return;
        }
        // Still stale here while current means out of tries. A pick the
        // user has left behind ends quietly.
        let gave_up = current && matches!(outcome, Outcome::Stale(_));
        out.push(Effect::EndPick(PickSummary {
            gave_up,
            ..running.end(PickEnd::Done(outcome))
        }));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::app::hints::element_hints;
    use crate::app::snapshot::{id_for_slot, slot_of};
    use crate::app::source::{PickContext, StaleReason};
    use crate::config::ScopeMode;
    use crate::model::{Bounds, Element, Role};

    /// A fake handle table: the name of each slot's control.
    pub(crate) type Names = Arc<Vec<&'static str>>;

    /// A snapshot of named buttons, left to right.
    pub(crate) fn snapshot(names: &[&'static str]) -> Snapshot<Names> {
        let elements = names
            .iter()
            .enumerate()
            .map(|(slot, _)| Element {
                id: id_for_slot(slot),
                role: Role::Button,
                name: None,
                bounds: Bounds {
                    x: slot as i32 * 100,
                    y: 0,
                    width: 50,
                    height: 20,
                },
            })
            .collect();
        Snapshot::new(elements, Arc::new(names.to_vec()), false)
    }

    /// Labels `a`, `b`, … in the snapshot's order, after reversing it
    /// (so a test can tell that labels follow the sort). More than 26
    /// elements get two-letter labels `aa`, `ab`, …
    #[derive(Default)]
    pub(crate) struct ReverseLabeler {
        pub(crate) calls: usize,
    }

    impl Labeler<Names> for ReverseLabeler {
        fn label(&mut self, _req: &Request, snapshot: &mut Snapshot<Names>) -> Vec<Hint> {
            self.calls += 1;
            // Nearest to a point right of everything = last first.
            snapshot.sort_by_proximity((10_000, 0));
            let n = snapshot.len();
            let letter = |i: usize| (b'a' + i as u8) as char;
            let labels: Vec<String> = (0..n)
                .map(|i| {
                    if n <= 26 {
                        letter(i).to_string()
                    } else {
                        format!("{}{}", letter(i / 26), letter(i % 26))
                    }
                })
                .collect();
            element_hints(snapshot.elements(), &labels)
        }
    }

    pub(crate) fn pick_cmd(kind: PickKind) -> Command {
        Command::Pick {
            kind,
            search: SearchRequest {
                scope: ScopeMode::ActiveWindow,
                ctx: PickContext::default(),
                fresh: false,
                menus: false,
                follow_submenus: false,
                menu_wait: None,
            },
        }
    }

    pub(crate) fn key(c: char) -> Input {
        key_mod(c, PickModifier::None)
    }

    pub(crate) fn key_mod(c: char, modifier: PickModifier) -> Input {
        Input::Key {
            key: PickKey::Char {
                os: Some(c),
                qwerty: Some(c),
            },
            modifier,
        }
    }

    pub(crate) const ESC: Input = Input::Key {
        key: PickKey::Esc,
        modifier: PickModifier::None,
    };

    /// A compact, comparable rendering of an effect.
    pub(crate) fn show(e: &Effect<Names>) -> String {
        match e {
            Effect::BeginSearch(r) => format!("search#{} {:?}", r.id.0, r.kind),
            Effect::ShowLabels { req, hints, .. } => format!(
                "show#{} {}",
                req.0,
                hints
                    .iter()
                    .map(|h| h.label.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Effect::SetTyped { req, typed } => format!("typed#{} {typed:?}", req.0),
            Effect::HideLabels { req } => format!("hide#{}", req.0),
            Effect::Perform {
                req,
                chosen,
                action,
                ..
            } => format!(
                "perform#{} {} {action:?}",
                req.0,
                chosen.handle()[chosen.slot()]
            ),
            Effect::StartScroll => "start_scroll".into(),
            Effect::StopScroll(r) => format!("stop_scroll {}", r.as_str()),
            Effect::OpenSettings => "settings".into(),
            Effect::EndPick(s) => {
                let detail = match &s.end {
                    PickEnd::Cancelled(by) => format!(" {}", by.as_str()),
                    PickEnd::Failed(e) => format!(" {e}"),
                    _ => String::new(),
                };
                format!("end#{} {}{detail}", s.req.0, s.end.as_str())
            }
        }
    }

    /// A machine plus a labeler, fed one event at a time.
    pub(crate) struct Rig {
        pub(crate) m: Machine<Names>,
        pub(crate) labeler: ReverseLabeler,
        pub(crate) last: Vec<Effect<Names>>,
    }

    impl Rig {
        pub(crate) fn new() -> Self {
            Self {
                m: Machine::new(),
                labeler: ReverseLabeler::default(),
                last: Vec::new(),
            }
        }

        pub(crate) fn send(&mut self, e: Event<Names>) -> Vec<String> {
            self.last = self.m.handle(e, &mut self.labeler);
            self.last.iter().map(show).collect()
        }

        pub(crate) fn cmd(&mut self, c: Command) -> Vec<String> {
            self.send(Event::Command(c))
        }

        pub(crate) fn pick(&mut self, kind: PickKind) -> Vec<String> {
            self.cmd(pick_cmd(kind))
        }

        pub(crate) fn input(&mut self, i: Input) -> Vec<String> {
            self.send(Event::Input(i))
        }

        pub(crate) fn found(&mut self, req: u64, names: &[&'static str]) -> Vec<String> {
            self.send(Event::SearchDone {
                req: ReqId(req),
                result: Ok(snapshot(names)),
            })
        }

        pub(crate) fn stale(&mut self, req: u64, reason: StaleReason) -> Vec<String> {
            self.send(Event::ActionDone {
                req: ReqId(req),
                outcome: Outcome::Stale(reason),
            })
        }

        /// The request of the last `BeginSearch`.
        pub(crate) fn searched(&self) -> Request {
            self.last
                .iter()
                .find_map(|e| match e {
                    Effect::BeginSearch(r) => Some(*r),
                    _ => None,
                })
                .expect("a BeginSearch effect")
        }

        /// The check of the last `Perform`.
        pub(crate) fn check(&self) -> PreCheck {
            self.last
                .iter()
                .find_map(|e| match e {
                    Effect::Perform { check, .. } => Some(*check),
                    _ => None,
                })
                .expect("a Perform effect")
        }

        pub(crate) fn done(&mut self, req: u64) -> Vec<String> {
            self.send(Event::ActionDone {
                req: ReqId(req),
                outcome: Outcome::Done(ActionPath::Invoke),
            })
        }

        /// The summary in the last batch of effects.
        pub(crate) fn summary(&self) -> &PickSummary {
            self.last
                .iter()
                .find_map(|e| match e {
                    Effect::EndPick(s) => Some(s),
                    _ => None,
                })
                .expect("an EndPick effect")
        }
    }

    #[test]
    fn hotkey_starts_a_search_and_draws_nothing() {
        let mut r = Rig::new();
        assert_eq!(r.pick(PickKind::Element), ["search#1 Element"]);
        assert_eq!(r.m.state_name(), "searching");
    }

    #[test]
    fn labels_follow_the_sort_and_reach_their_element() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        // Sorted right to left: c gets "a", b "b", a "c".
        assert_eq!(r.found(1, &["left", "mid", "right"]), ["show#1 a,b,c"]);
        assert_eq!(r.labeler.calls, 1);
        assert_eq!(
            r.input(key('a')),
            ["hide#1", "perform#1 right Invoke"],
            "label `a` is on the rightmost element"
        );
        assert_eq!(r.m.state_name(), "acting");
        assert_eq!(r.done(1), ["end#1 picked"]);
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn an_empty_search_shows_nothing() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        assert_eq!(r.found(1, &[]), ["end#1 empty"]);
        assert_eq!(r.labeler.calls, 0);
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn a_failed_search_ends_with_its_error() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        let out = r.send(Event::SearchDone {
            req: ReqId(1),
            result: Err("walk failed".into()),
        });
        assert_eq!(out, ["end#1 error walk failed"]);
    }

    #[test]
    fn the_same_hotkey_while_labels_show_closes_without_queueing() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x", "y"]);
        assert_eq!(
            r.pick(PickKind::Element),
            ["hide#1", "end#1 cancelled hotkey"]
        );
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn the_same_hotkey_during_the_search_cancels_and_its_reply_is_dropped() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        assert_eq!(r.pick(PickKind::Element), ["end#1 cancelled hotkey"]);
        assert!(r.found(1, &["x"]).is_empty(), "late reply ignored");
        assert_eq!(r.labeler.calls, 0);
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn a_cancelled_searchs_handles_are_released() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.pick(PickKind::Element);
        let snap = snapshot(&["x"]);
        let handles = Arc::clone(snap.handle());
        r.send(Event::SearchDone {
            req: ReqId(1),
            result: Ok(snap),
        });
        assert_eq!(Arc::strong_count(&handles), 1, "the machine kept nothing");
    }

    #[test]
    fn esc_during_the_search_cancels() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        assert_eq!(r.input(ESC), ["end#1 cancelled esc"]);
    }

    #[test]
    fn other_keys_during_the_search_are_ignored() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        assert!(r.input(key('a')).is_empty());
        assert_eq!(r.m.state_name(), "searching");
    }

    #[test]
    fn the_other_picker_switches_pickers() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        assert_eq!(
            r.pick(PickKind::Window),
            ["hide#1", "end#1 cancelled other_hotkey", "search#2 Window"]
        );
        // During the search too.
        assert_eq!(
            r.pick(PickKind::Element),
            ["end#2 cancelled other_hotkey", "search#3 Element"]
        );
    }

    #[test]
    fn scroll_and_settings_hotkeys_cancel_then_start() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        assert_eq!(
            r.cmd(Command::Scroll),
            ["hide#1", "end#1 cancelled other_hotkey", "start_scroll"]
        );
        assert_eq!(r.m.state_name(), "scrolling");

        let mut r = Rig::new();
        r.pick(PickKind::Element);
        assert_eq!(
            r.cmd(Command::Settings),
            ["end#1 cancelled other_hotkey", "settings"]
        );
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn modifiers_on_the_completing_key_choose_the_action() {
        for (modifier, action) in [
            (PickModifier::None, "Invoke"),
            (PickModifier::Ctrl, "DoubleClick"),
            (PickModifier::Shift, "RightClick"),
        ] {
            let mut r = Rig::new();
            r.pick(PickKind::Element);
            r.found(1, &["only"]);
            assert_eq!(
                r.input(key_mod('a', modifier)),
                ["hide#1".to_string(), format!("perform#1 only {action}")]
            );
            r.done(1);
            assert_eq!(r.summary().modifier, Some(modifier));
        }
    }

    #[test]
    fn window_picks_always_focus() {
        let mut r = Rig::new();
        r.pick(PickKind::Window);
        r.found(1, &["win"]);
        assert_eq!(
            r.input(key_mod('a', PickModifier::Ctrl)),
            ["hide#1", "perform#1 win Focus"]
        );
        r.done(1);
        assert_eq!(r.summary().modifier, None);
    }

    #[test]
    fn typing_reports_the_prefix_and_counts_keys() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x", "y"]);
        assert_eq!(r.input(key('z')), ["typed#1 \"\""], "wrong letter resets");
        assert!(r.input(key(',')).is_empty(), "stray non-letter ignored");
        r.input(key('b'));
        r.done(1);
        let s = r.summary();
        assert_eq!((s.keys, s.backspaces, s.count), (2, 0, 2));
    }

    #[test]
    fn cancel_inputs_close_the_labels() {
        for by in [
            CancelBy::Click,
            CancelBy::Wheel,
            CancelBy::FocusLost,
            CancelBy::Lock,
        ] {
            let mut r = Rig::new();
            r.pick(PickKind::Element);
            assert_eq!(
                r.input(Input::Cancel(by)),
                [format!("end#1 cancelled {}", by.as_str())],
                "during the search"
            );
            r.pick(PickKind::Element);
            r.found(2, &["x"]);
            assert_eq!(
                r.input(Input::Cancel(by)),
                [
                    "hide#2".to_string(),
                    format!("end#2 cancelled {}", by.as_str())
                ],
                "while picking"
            );
        }
    }

    #[test]
    fn esc_while_picking_cancels() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        assert_eq!(r.input(ESC), ["hide#1", "end#1 cancelled esc"]);
    }

    #[test]
    fn a_hotkey_while_acting_starts_a_new_pick_and_the_old_action_ends_its_own() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        assert_eq!(r.pick(PickKind::Element), ["search#2 Element"]);
        assert_eq!(r.done(1), ["end#1 picked"]);
        assert_eq!(r.m.state_name(), "searching", "the new pick goes on");
        assert_eq!(r.m.live_request(), Some(ReqId(2)));
    }

    #[test]
    fn an_action_reply_is_only_used_once() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        r.done(1);
        assert!(r.done(1).is_empty());
        assert!(r.done(7).is_empty());
    }

    fn cached(names: &[&'static str]) -> Snapshot<Names> {
        let s = snapshot(names);
        let (elements, handle) = (s.elements().to_vec(), s.handle().clone());
        Snapshot::new(elements, handle, true)
    }

    #[test]
    fn the_check_depends_on_where_the_labels_came_from() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        assert_eq!(r.check(), PreCheck::Exists, "fresh labels: only existence");
        r.done(1);

        r.pick(PickKind::Element);
        r.send(Event::SearchDone {
            req: ReqId(2),
            result: Ok(cached(&["x"])),
        });
        r.input(key('a'));
        assert_eq!(r.check(), PreCheck::InPlace, "cached labels: position too");
        r.done(2);

        r.pick(PickKind::Window);
        r.found(3, &["w"]);
        r.input(key('a'));
        assert_eq!(
            r.check(),
            PreCheck::Exists,
            "a moved window is the same window"
        );
    }

    #[test]
    fn a_stale_element_searches_again_without_the_cache() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x", "y"]);
        r.input(key('a'));
        assert_eq!(r.stale(1, StaleReason::Gone), ["search#1 Element"]);
        let again = r.searched();
        assert_eq!(again.researches, 1);
        assert!(
            again.search.fresh,
            "the cache would serve the same elements"
        );
        assert_eq!(r.m.state_name(), "searching");
        assert_eq!(r.m.live_request(), Some(ReqId(1)));
        // Fresh labels; typing again acts.
        assert_eq!(r.found(1, &["x", "y"]), ["show#1 a,b"]);
        assert_eq!(r.input(key('b')), ["hide#1", "perform#1 x Invoke"]);
        assert_eq!(r.done(1), ["end#1 picked"]);
        let s = r.summary();
        assert_eq!(s.researches, 1);
        assert_eq!(s.keys, 2, "keys typed before the re-search count too");
        assert!(!s.gave_up);
    }

    #[test]
    fn a_pick_gives_up_after_two_researches() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        for n in 0..MAX_RESEARCHES {
            r.found(1, &["x"]);
            r.input(key('a'));
            assert_eq!(
                r.stale(1, StaleReason::Moved),
                ["search#1 Element"],
                "try {n}"
            );
        }
        r.found(1, &["x"]);
        r.input(key('a'));
        assert_eq!(r.stale(1, StaleReason::Moved), ["end#1 picked"]);
        let s = r.summary();
        assert_eq!(s.end, PickEnd::Done(Outcome::Stale(StaleReason::Moved)));
        assert_eq!(s.researches, MAX_RESEARCHES);
        assert!(s.gave_up, "the user is told");
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn a_research_can_be_cancelled_like_any_search() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        r.stale(1, StaleReason::Gone);
        assert_eq!(r.input(ESC), ["end#1 cancelled esc"]);
        assert_eq!(r.summary().researches, 1);
        assert_eq!(r.summary().keys, 1);
        // Its late reply is dropped.
        assert!(r.found(1, &["x"]).is_empty());

        r.pick(PickKind::Element);
        r.found(2, &["x"]);
        r.input(key('a'));
        r.stale(2, StaleReason::Gone);
        assert_eq!(r.pick(PickKind::Element), ["end#2 cancelled hotkey"]);
    }

    #[test]
    fn a_stale_reply_after_the_user_moved_on_just_ends_its_pick() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        r.pick(PickKind::Element);
        assert_eq!(r.stale(1, StaleReason::Gone), ["end#1 picked"]);
        assert!(!r.summary().gave_up, "no message for a pick left behind");
        assert_eq!(r.m.live_request(), Some(ReqId(2)), "the new pick goes on");
    }

    #[test]
    fn a_failed_action_is_reported() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key('a'));
        r.send(Event::ActionDone {
            req: ReqId(1),
            outcome: Outcome::Failed("no pattern".into()),
        });
        assert_eq!(
            r.summary().end,
            PickEnd::Done(Outcome::Failed("no pattern".into()))
        );
    }

    #[test]
    fn labels_that_fail_to_show_end_the_pick() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        let out = r.send(Event::LabelsFailed {
            req: ReqId(1),
            error: "no overlay".into(),
        });
        assert_eq!(out, ["hide#1", "end#1 error no overlay"]);
    }

    #[test]
    fn scroll_toggles_and_its_end_chains_the_follow_up_in_the_same_step() {
        let mut r = Rig::new();
        assert_eq!(r.cmd(Command::Scroll), ["start_scroll"]);
        assert_eq!(r.cmd(Command::Scroll), ["stop_scroll hotkey"]);
        assert_eq!(r.m.state_name(), "idle");

        r.cmd(Command::Scroll);
        let out = r.send(Event::ScrollEnded {
            follow: Some(pick_cmd(PickKind::Element)),
        });
        assert_eq!(out, ["search#1 Element"]);
    }

    #[test]
    fn a_pick_hotkey_during_scroll_stops_scrolling_then_searches() {
        let mut r = Rig::new();
        r.cmd(Command::Scroll);
        assert_eq!(
            r.pick(PickKind::Window),
            ["stop_scroll pick", "search#1 Window"]
        );
        let mut r = Rig::new();
        r.cmd(Command::Scroll);
        assert_eq!(
            r.cmd(Command::Settings),
            ["stop_scroll settings", "settings"]
        );
    }

    #[test]
    fn a_late_scroll_end_is_ignored() {
        let mut r = Rig::new();
        r.cmd(Command::Scroll);
        r.cmd(Command::Scroll);
        assert!(r
            .send(Event::ScrollEnded {
                follow: Some(Command::Settings)
            })
            .is_empty());
    }

    #[test]
    fn quit_cancels_a_live_pick() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        assert_eq!(r.send(Event::Quit), ["hide#1", "end#1 cancelled quit"]);
    }

    #[test]
    fn quit_stops_scrolling() {
        let mut r = Rig::new();
        r.cmd(Command::Scroll);
        assert_eq!(r.send(Event::Quit), ["stop_scroll quit"]);
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn quit_ends_picks_whose_action_is_still_running() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.found(1, &["x"]);
        r.input(key_mod('a', PickModifier::Shift));
        r.pick(PickKind::Element);
        r.found(2, &["x", "y"]);
        assert_eq!(
            r.send(Event::Quit),
            ["hide#2", "end#2 cancelled quit", "end#1 interrupted"]
        );
        let s = r
            .last
            .iter()
            .find_map(|e| match e {
                Effect::EndPick(s) if s.req == ReqId(1) => Some(s),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (s.count, s.keys, s.modifier),
            (1, 1, Some(PickModifier::Shift))
        );
        assert_eq!(r.m.actions_running(), 0);
        assert!(r.done(1).is_empty(), "a reply after quitting is ignored");
    }

    #[test]
    fn the_summary_records_count_and_cache() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        let elements = snapshot(&["x", "y", "z"]).elements().to_vec();
        r.send(Event::SearchDone {
            req: ReqId(1),
            result: Ok(Snapshot::new(elements, Arc::new(vec!["x", "y", "z"]), true)),
        });
        r.input(ESC);
        let s = r.summary();
        assert_eq!((s.count, s.from_cache), (3, true));
        assert_eq!(s.menu, None);
    }

    #[test]
    fn a_pick_on_a_menu_records_where_the_menu_was_found() {
        let mut r = Rig::new();
        r.pick(PickKind::Element);
        r.send(Event::SearchDone {
            req: ReqId(1),
            result: Ok(snapshot(&["cut", "copy"]).in_menu(MenuKind::InWindow)),
        });
        // Sorted right to left: "copy" gets `a`.
        assert_eq!(r.input(key('a')), ["hide#1", "perform#1 copy Invoke"]);
        r.done(1);
        let s = r.summary();
        assert_eq!((s.count, s.menu), (2, Some(MenuKind::InWindow)));

        // Cancelled on the labels: still recorded.
        r.pick(PickKind::Element);
        r.send(Event::SearchDone {
            req: ReqId(2),
            result: Ok(snapshot(&["new"]).in_menu(MenuKind::Popup)),
        });
        r.input(ESC);
        assert_eq!(r.summary().menu, Some(MenuKind::Popup));
    }

    const BACKSPACE: Input = Input::Key {
        key: PickKey::Backspace,
        modifier: PickModifier::None,
    };

    /// An element pick that looks for menus, following submenus or not.
    fn menu_pick(follow_submenus: bool) -> Command {
        let Command::Pick { kind, search } = pick_cmd(PickKind::Element) else {
            unreachable!()
        };
        Command::Pick {
            kind,
            search: SearchRequest {
                menus: true,
                follow_submenus,
                ..search
            },
        }
    }

    fn found_menu(r: &mut Rig, req: u64, names: &[&'static str]) -> Vec<String> {
        r.send(Event::SearchDone {
            req: ReqId(req),
            result: Ok(snapshot(names).in_menu(MenuKind::Popup)),
        })
    }

    fn opened_submenu(r: &mut Rig, req: u64) -> Vec<String> {
        r.send(Event::ActionDone {
            req: ReqId(req),
            outcome: Outcome::Done(ActionPath::Submenu),
        })
    }

    fn sig(names: &[&'static str]) -> Option<MenuSig> {
        snapshot(names).in_menu(MenuKind::Popup).menu_sig()
    }

    #[test]
    fn picking_a_submenu_item_labels_the_submenu() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["new", "recent"]);
        // Sorted right to left: "recent" gets `a`.
        assert_eq!(r.input(key('a')), ["hide#1", "perform#1 recent Invoke"]);
        assert_eq!(opened_submenu(&mut r, 1), ["search#1 Element"]);
        let again = r.searched();
        assert_eq!(
            again.search.menu_wait,
            Some(MenuWait {
                from: sig(&["new", "recent"]),
                close_level: false,
                tentative: None,
            }),
            "waits for a menu other than the one labelled"
        );
        assert!(again.search.fresh);
        assert_eq!((again.submenus, again.researches), (1, 0));
        assert_eq!(r.m.live_request(), Some(ReqId(1)), "the same pick");

        assert_eq!(found_menu(&mut r, 1, &["a.txt", "b.txt"]), ["show#1 a,b"]);
        assert_eq!(r.input(key('b')), ["hide#1", "perform#1 a.txt Invoke"]);
        assert_eq!(r.done(1), ["end#1 picked"]);
        let s = r.summary();
        assert_eq!((s.submenus, s.menu_backs, s.keys), (1, 0, 2));
        assert_eq!(s.menu, Some(MenuKind::Popup));
    }

    #[test]
    fn with_auto_reshow_off_the_pick_ends_when_the_submenu_opens() {
        let mut r = Rig::new();
        r.cmd(menu_pick(false));
        found_menu(&mut r, 1, &["new", "recent"]);
        r.input(key('a'));
        assert_eq!(opened_submenu(&mut r, 1), ["end#1 picked"]);
        assert_eq!(r.summary().submenus, 0);

        // Nor without the menu setting (the search would label the app).
        let mut r = Rig::new();
        r.cmd(pick_cmd(PickKind::Element));
        r.found(1, &["file", "edit"]);
        r.input(key('a'));
        assert_eq!(opened_submenu(&mut r, 1), ["end#1 picked"]);
    }

    #[test]
    fn a_menu_bar_item_labels_the_menu_it_opens() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        r.found(1, &["file", "edit"]);
        r.input(key('a'));
        assert_eq!(opened_submenu(&mut r, 1), ["search#1 Element"]);
        assert_eq!(
            r.searched().search.menu_wait,
            Some(MenuWait {
                from: None,
                close_level: false,
                tentative: None,
            }),
            "labels that weren't a menu's: wait for any menu"
        );
    }

    /// A snapshot of menu items (a menu bar), not on a menu.
    fn menu_bar(names: &[&'static str]) -> Snapshot<Names> {
        let s = snapshot(names);
        let elements = s
            .elements()
            .iter()
            .map(|e| Element {
                role: Role::MenuItem,
                ..e.clone()
            })
            .collect();
        Snapshot::new(elements, Arc::new(names.to_vec()), false)
    }

    fn found_bar(r: &mut Rig, req: u64, names: &[&'static str]) -> Vec<String> {
        r.send(Event::SearchDone {
            req: ReqId(req),
            result: Ok(menu_bar(names)),
        })
    }

    #[test]
    fn a_menu_item_outside_a_menu_may_open_one() {
        // VS Code's menu-bar items don't report their menus: invoked.
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_bar(&mut r, 1, &["file", "edit"]);
        assert_eq!(r.input(key('a')), ["hide#1", "perform#1 edit Invoke"]);
        assert_eq!(r.done(1), ["search#1 Element"]);
        let again = r.searched();
        assert_eq!(
            again.search.menu_wait,
            Some(MenuWait {
                from: None,
                close_level: false,
                tentative: Some(ActionPath::Invoke),
            })
        );
        assert_eq!(again.submenus, 0, "not yet: no menu may open");
        assert_eq!(found_menu(&mut r, 1, &["copy", "paste"]), ["show#1 a,b"]);
        r.input(ESC);
        assert_eq!(r.summary().submenus, 1, "a menu did open");
    }

    #[test]
    fn when_no_menu_opens_the_pick_was_the_action() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_bar(&mut r, 1, &["file", "edit"]);
        r.input(key('a'));
        r.done(1);
        assert_eq!(
            r.send(Event::SearchDone {
                req: ReqId(1),
                result: Ok(Snapshot::new(Vec::new(), Names::default(), false)),
            }),
            ["end#1 picked"]
        );
        let s = r.summary();
        assert_eq!(s.end, PickEnd::Done(Outcome::Done(ActionPath::Invoke)));
        assert_eq!(s.submenus, 0);
    }

    #[test]
    fn a_double_or_right_click_on_a_menu_item_looks_for_a_menu() {
        for modifier in [PickModifier::Ctrl, PickModifier::Shift] {
            // On a menu-bar item.
            let mut r = Rig::new();
            r.cmd(menu_pick(true));
            found_bar(&mut r, 1, &["file", "edit"]);
            r.input(key_mod('a', modifier));
            assert_eq!(r.done(1), ["search#1 Element"]);
            assert_eq!(r.searched().search.menu_wait.unwrap().from, None);
            // On a menu: from that menu.
            let mut r = Rig::new();
            r.cmd(menu_pick(true));
            let menu = menu_bar(&["new", "recent"]).in_menu(MenuKind::InWindow);
            let from = menu.menu_sig();
            r.send(Event::SearchDone {
                req: ReqId(1),
                result: Ok(menu),
            });
            r.input(key_mod('a', modifier));
            assert_eq!(r.done(1), ["search#1 Element"]);
            let wait = r.searched().search.menu_wait.unwrap();
            assert_eq!((wait.from, wait.close_level), (from, false));
            assert!(wait.tentative.is_some());
        }
    }

    #[test]
    fn only_menu_items_look_for_a_menu() {
        // Buttons.
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        r.found(1, &["ok", "cancel"]);
        r.input(key('a'));
        assert_eq!(r.done(1), ["end#1 picked"]);
        // A leaf item on a menu: it ran, and the menu closed.
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        r.send(Event::SearchDone {
            req: ReqId(1),
            result: Ok(menu_bar(&["cut", "copy"]).in_menu(MenuKind::Popup)),
        });
        r.input(key('a'));
        assert_eq!(r.done(1), ["end#1 picked"]);
        // Without following submenus.
        let mut r = Rig::new();
        r.cmd(menu_pick(false));
        found_bar(&mut r, 1, &["file", "edit"]);
        r.input(key('a'));
        assert_eq!(r.done(1), ["end#1 picked"]);
    }

    #[test]
    fn backspace_with_nothing_typed_closes_a_menu_level() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["a.txt", "b.txt"]);
        assert_eq!(r.input(BACKSPACE), ["hide#1", "search#1 Element"]);
        let again = r.searched();
        assert_eq!(
            again.search.menu_wait,
            Some(MenuWait {
                from: sig(&["a.txt", "b.txt"]),
                close_level: true,
                tentative: None,
            })
        );
        assert_eq!(again.menu_backs, 1);
        // The menu below gets labels (or, with none left, the app).
        assert_eq!(found_menu(&mut r, 1, &["new", "recent"]), ["show#1 a,b"]);
        r.input(ESC);
        let s = r.summary();
        assert_eq!((s.menu_backs, s.backspaces), (1, 1));
    }

    #[test]
    fn backspace_erases_typed_letters_first_and_only_menus_go_up() {
        const MANY: [&str; 27] = [
            "m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8", "m9", "m10", "m11", "m12", "m13",
            "m14", "m15", "m16", "m17", "m18", "m19", "m20", "m21", "m22", "m23", "m24", "m25",
            "m26",
        ];
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &MANY);
        assert_eq!(r.input(key('a')), ["typed#1 \"a\""]);
        assert_eq!(r.input(BACKSPACE), ["typed#1 \"\""], "erases");
        assert_eq!(
            r.input(BACKSPACE),
            ["hide#1", "search#1 Element"],
            "then up"
        );

        // Labels that aren't a menu's: Backspace with nothing typed
        // closes them (owner, 2026-12-14).
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        r.found(1, &["x", "y"]);
        assert_eq!(r.input(BACKSPACE), ["hide#1", "end#1 cancelled backspace"]);
        assert_eq!(r.summary().backspaces, 1);
        assert_eq!(r.m.state_name(), "idle");
    }

    #[test]
    fn a_menu_step_is_cancelled_like_any_search() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["new", "recent"]);
        r.input(key('a'));
        opened_submenu(&mut r, 1);
        assert_eq!(r.input(ESC), ["end#1 cancelled esc"]);
        assert_eq!(r.summary().submenus, 1);
        assert!(
            found_menu(&mut r, 1, &["a.txt"]).is_empty(),
            "late reply dropped"
        );

        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["new", "recent"]);
        r.input(BACKSPACE);
        assert_eq!(r.cmd(menu_pick(true)), ["end#1 cancelled hotkey"]);
    }

    #[test]
    fn a_submenu_opened_after_the_user_moved_on_just_ends_its_pick() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["new", "recent"]);
        r.input(key('a'));
        r.cmd(menu_pick(true)); // a new pick while the action runs
        assert_eq!(opened_submenu(&mut r, 1), ["end#1 picked"]);
        assert_eq!(r.m.live_request(), Some(ReqId(2)));
    }

    #[test]
    fn a_research_after_a_menu_step_doesnt_wait_again() {
        let mut r = Rig::new();
        r.cmd(menu_pick(true));
        found_menu(&mut r, 1, &["new", "recent"]);
        r.input(key('a'));
        opened_submenu(&mut r, 1);
        found_menu(&mut r, 1, &["a.txt", "b.txt"]);
        r.input(key('a'));
        r.stale(1, StaleReason::Gone);
        let again = r.searched();
        assert_eq!(again.search.menu_wait, None);
        assert_eq!((again.researches, again.submenus), (1, 1));
    }

    #[test]
    fn a_labeler_that_drops_labels_fails_the_pick() {
        struct Short;
        impl Labeler<Names> for Short {
            fn label(&mut self, _: &Request, s: &mut Snapshot<Names>) -> Vec<Hint> {
                element_hints(&s.elements()[..1], &["a".to_string()])
            }
        }
        let mut m = Machine::<Names>::new();
        m.handle(Event::Command(pick_cmd(PickKind::Element)), &mut Short);
        let out = m.handle(
            Event::SearchDone {
                req: ReqId(1),
                result: Ok(snapshot(&["x", "y"])),
            },
            &mut Short,
        );
        assert_eq!(
            out.iter().map(show).collect::<Vec<_>>(),
            ["end#1 error 1 labels for 2 elements"]
        );
    }

    #[test]
    fn slots_survive_the_sort() {
        // The labeler reversed the order; each element still names its
        // own handle slot.
        let mut s = snapshot(&["l", "m", "r"]);
        ReverseLabeler::default().label(
            &Request {
                id: ReqId(1),
                kind: PickKind::Element,
                search: SearchRequest {
                    scope: ScopeMode::ActiveWindow,
                    ctx: PickContext::default(),
                    fresh: false,
                    menus: false,
                    follow_submenus: false,
                    menu_wait: None,
                },
                researches: 0,
                submenus: 0,
                menu_backs: 0,
            },
            &mut s,
        );
        let names: Vec<&str> = s
            .elements()
            .iter()
            .map(|e| s.handle()[slot_of(e.id)])
            .collect();
        assert_eq!(names, ["r", "m", "l"]);
    }

    /// Seeded random event sequences, checking the rules that must hold
    /// whatever the user and the worker do.
    mod random_sequences {
        use std::collections::{HashMap, HashSet};

        use super::*;

        /// xorshift64*: deterministic, no dependency.
        struct Rng(u64);

        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 >> 12;
                self.0 ^= self.0 << 25;
                self.0 ^= self.0 >> 27;
                self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
            }

            fn below(&mut self, n: u64) -> u64 {
                self.next() % n
            }
        }

        /// What the checker knows about each pick.
        #[derive(Default)]
        struct Book {
            begun: HashSet<u64>,
            shown: HashSet<u64>,
            performed: HashSet<u64>,
            /// Actions sent per pick (more than one after a re-search).
            actions: HashMap<u64, u32>,
            /// Re-searches seen.
            researches: usize,
            /// Label sets shown.
            shows: usize,
            ended: HashMap<u64, u32>,
            searches_out: Vec<u64>,
            actions_out: Vec<u64>,
            /// Actions on a pick with two-letter labels.
            two_key: usize,
            /// Picks whose labels have two letters.
            two_key_picks: HashSet<u64>,
        }

        impl Book {
            fn record(&mut self, effects: &[Effect<Names>]) {
                for e in effects {
                    match e {
                        Effect::BeginSearch(r) if r.researches > 0 => {
                            // A re-search: same pick, after its action
                            // found the element stale; it is live again
                            // and needs fresh labels before acting.
                            assert!(r.search.fresh, "a re-search skips the cache");
                            assert!(r.researches <= MAX_RESEARCHES);
                            assert!(
                                self.performed.remove(&r.id.0),
                                "re-search#{} after an action",
                                r.id.0
                            );
                            self.researches += 1;
                            self.searches_out.push(r.id.0);
                        }
                        Effect::BeginSearch(r) => {
                            assert!(self.begun.insert(r.id.0), "request ids are fresh");
                            self.searches_out.push(r.id.0);
                        }
                        Effect::ShowLabels { req, hints, .. } => {
                            assert!(self.begun.contains(&req.0));
                            self.shown.insert(req.0);
                            self.shows += 1;
                            if hints.iter().any(|h| h.label.len() == 2) {
                                self.two_key_picks.insert(req.0);
                            }
                        }
                        Effect::Perform { req, .. } => {
                            assert!(
                                self.shown.contains(&req.0),
                                "perform#{} without its labels shown",
                                req.0
                            );
                            assert!(self.performed.insert(req.0), "one action at a time");
                            // Labels shown again before another action.
                            self.shown.remove(&req.0);
                            let n = self.actions.entry(req.0).or_default();
                            *n += 1;
                            assert!(*n <= 1 + MAX_RESEARCHES, "pick {} acted {n} times", req.0);
                            self.two_key += usize::from(self.two_key_picks.contains(&req.0));
                            self.actions_out.push(req.0);
                        }
                        Effect::EndPick(s) => {
                            *self.ended.entry(s.req.0).or_default() += 1;
                            assert_eq!(self.ended[&s.req.0], 1, "end#{} twice", s.req.0);
                        }
                        _ => {}
                    }
                }
            }

            /// Picks begun but neither ended nor acting.
            fn live(&self) -> usize {
                self.begun
                    .iter()
                    .filter(|r| !self.ended.contains_key(r) && !self.performed.contains(r))
                    .count()
            }
        }

        /// Enough elements for two-letter labels.
        const MANY: [&str; 30] = [
            "e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7", "e8", "e9", "e10", "e11", "e12", "e13",
            "e14", "e15", "e16", "e17", "e18", "e19", "e20", "e21", "e22", "e23", "e24", "e25",
            "e26", "e27", "e28", "e29",
        ];

        fn random_event(rng: &mut Rng, book: &mut Book, live: Option<ReqId>) -> Event<Names> {
            let names: &[&'static str] = match rng.below(4) {
                0 => &[],
                1 => &["x"],
                2 => &["x", "y", "z"],
                _ => &MANY,
            };
            // Usually answer the live search, so picks get as far as
            // typing; sometimes a cancelled one's late reply.
            if let Some(live) = live.filter(|r| book.searches_out.contains(&r.0)) {
                if rng.below(3) == 0 {
                    book.searches_out.retain(|r| *r != live.0);
                    return Event::SearchDone {
                        req: live,
                        result: Ok(snapshot(names)),
                    };
                }
            }
            match rng.below(14) {
                0 => Event::Command(pick_cmd(PickKind::Element)),
                1 => Event::Command(pick_cmd(PickKind::Window)),
                2 => Event::Command(Command::Scroll),
                3 => Event::Command(Command::Settings),
                4 => Event::Input(ESC),
                // Rarer: with nothing typed it ends the pick.
                5 if rng.below(3) == 0 => Event::Input(Input::Key {
                    key: PickKey::Backspace,
                    modifier: PickModifier::None,
                }),
                6 | 7 => Event::Input(key((b'a' + rng.below(4) as u8) as char)),
                8 => Event::Input(Input::Cancel(CancelBy::Click)),
                9 | 10 if !book.searches_out.is_empty() => {
                    // Any outstanding search, cancelled or not, replies.
                    let i = rng.below(book.searches_out.len() as u64) as usize;
                    let req = book.searches_out.swap_remove(i);
                    let result = if rng.below(8) == 0 {
                        Err("walk failed".into())
                    } else {
                        Ok(snapshot(names))
                    };
                    Event::SearchDone {
                        req: ReqId(req),
                        result,
                    }
                }
                11 if !book.actions_out.is_empty() => {
                    let req = book.actions_out.remove(0);
                    let outcome = match rng.below(3) {
                        0 => Outcome::Stale(StaleReason::Moved),
                        _ => Outcome::Done(ActionPath::Invoke),
                    };
                    Event::ActionDone {
                        req: ReqId(req),
                        outcome,
                    }
                }
                12 => Event::ScrollEnded {
                    follow: (rng.below(2) == 0).then(|| pick_cmd(PickKind::Element)),
                },
                _ => Event::Input(key('a')),
            }
        }

        #[test]
        fn the_rules_hold_for_any_sequence() {
            let (mut performed, mut shown, mut two_key, mut researches) = (0, 0, 0, 0);
            for seed in 1..=300u64 {
                let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
                let mut r = Rig::new();
                let mut book = Book::default();
                for _ in 0..200 {
                    let event = random_event(&mut rng, &mut book, r.m.live_request());
                    let was_live = r.m.live_request().is_some();
                    let is_esc = matches!(event, Event::Input(i) if i == ESC);
                    r.send(event);
                    book.record(&r.last);
                    assert!(book.live() <= 1, "seed {seed}: two picks live");
                    assert_eq!(
                        book.live(),
                        usize::from(r.m.live_request().is_some()),
                        "seed {seed}: machine and book agree on the live pick"
                    );
                    if was_live && is_esc {
                        assert!(r.m.live_request().is_none(), "seed {seed}: Esc closes");
                    }
                }
                // Finish: Esc closes a live pick, then every outstanding
                // reply arrives; every pick has then ended exactly once.
                r.send(Event::Input(ESC));
                book.record(&r.last);
                for req in std::mem::take(&mut book.searches_out) {
                    r.found(req, &["x"]);
                    book.record(&r.last);
                }
                for req in std::mem::take(&mut book.actions_out) {
                    r.done(req);
                    book.record(&r.last);
                }
                assert!(r.m.live_request().is_none(), "seed {seed}");
                assert_eq!(r.m.actions_running(), 0, "seed {seed}");
                for req in &book.begun {
                    assert_eq!(book.ended.get(req), Some(&1), "seed {seed}: pick {req}");
                }
                performed += book.actions.values().sum::<u32>();
                shown += book.shows;
                two_key += book.two_key;
                researches += book.researches;
            }
            // The sequences reach every state, not just idle, complete
            // two-letter labels and search again after stale elements.
            assert!(
                performed > 500 && shown > 1500 && two_key > 90 && researches > 50,
                "{performed} {shown} {two_key} {researches}"
            );
        }
    }
}
