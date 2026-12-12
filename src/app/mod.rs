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
//! - [`hints`]: what the overlay draws, and the modifier the user held.
//! - [`pick`]: the label matcher the overlay runs on each key.
//!
//! The cache that stores search results ([`crate::cache`]) keeps the
//! handles with the elements, so a cache hit builds an equally safe
//! snapshot. Later step 6 PRs add the state machine and the driver
//! that runs it.

pub mod anchor;
pub mod hints;
pub mod pick;
#[cfg(test)]
mod regression;
pub mod snapshot;
pub mod source;

pub use anchor::{hint_anchor, resolve_active_monitor};
pub use hints::{element_hints, Hint, PickModifier};
pub use pick::{PickKey, PickSession, PickStep};
pub use snapshot::{number_slots, Chosen, SlotTable, Snapshot, SnapshotId};
pub use source::{
    ActionPath, ElementSource, Outcome, PickContext, PreCheck, SearchRequest, StaleReason,
    WindowRef,
};
