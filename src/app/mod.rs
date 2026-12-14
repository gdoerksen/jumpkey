//! The pick flow, platform-free (roadmap step 6).
//!
//! Everything a pick needs that isn't a Win32 call lives here, so it can
//! be tested with fakes and checked on Linux:
//!
//! - [`snapshot`]: the elements one search found, owning the backend
//!   handles they refer to. Choosing an element consumes the snapshot,
//!   so an action can only run against the elements whose labels were
//!   shown (issue #22, weakness 6).
//! - [`source`]: the [`ElementSource`] contract a backend implements
//!   (search and perform), and the neutral types it speaks (window
//!   references, pick context, outcomes).
//! - [`anchor`]: where the shortest labels radiate from.
//! - [`click`]: the pointer steps of a synthesized click, and when the
//!   pointer goes back.
//! - [`hints`]: what the overlay draws, and the modifier the user held.
//! - [`layout`]: where each label's badge goes, monitor by monitor.
//! - [`pick`]: the label matcher the overlay runs on each key.
//! - [`keys`]: which keys a pick takes from the keyboard hook.
//! - [`menu`]: whether a pick labels only an open menu (roadmap step
//!   7b), and which windows may be one.
//! - [`machine`]: the pick flow as a state machine. It turns hotkeys,
//!   input and worker replies into effects for the shell, and never
//!   blocks.
//! - [`driver`]: runs the machine against the shell's [`Ports`],
//!   feeding back effects that finish at once without recursion.
//! - [`worker`]: the loop of the thread that owns the
//!   [`ElementSource`], so searching and acting never block the main
//!   thread.
//!
//! The cache that stores search results ([`crate::cache`]) keeps the
//! handles with the elements, so a cache hit builds an equally safe
//! snapshot.

pub mod anchor;
pub mod click;
pub mod driver;
pub mod hints;
pub mod keys;
pub mod layout;
pub mod machine;
pub mod menu;
pub mod pick;
#[cfg(test)]
mod regression;
pub mod snapshot;
pub mod source;
pub mod worker;

pub use anchor::{hint_anchor, resolve_active_monitor};
pub use driver::{Driver, Ports};
pub use hints::{element_hints, Hint, PickModifier};
pub use machine::{
    CancelBy, Command, Effect, Event, Input, Labeler, Machine, PickEnd, PickSummary, ReqId, Request,
};
pub use pick::{PickKey, PickSession, PickStep};
pub use snapshot::{id_for_slot, number_slots, slot_of, Chosen, SlotTable, Snapshot, SnapshotId};
pub use source::{
    ActionPath, ElementSource, MenuKind, MenuProbe, MenuSig, MenuWait, Outcome, PickContext,
    PreCheck, SearchRequest, StaleReason, WindowRef,
};
pub use worker::{serve, Job, JobTiming, Reply};
