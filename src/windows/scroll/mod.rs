//! Scroll mode's Windows shell (#54). The key logic and the motion model
//! are platform-free in [`crate::scroll`]; this module owns the OS side.
//!
//! - The keyboard and mouse hooks run on jumpkey's input thread
//!   ([`crate::windows::input`]).
//! - [`areas`]: finding scrollable areas with UI Automation.
//! - [`engine`]: the worker that turns motion into tagged wheel input and
//!   runs jumps.
//! - [`indicator`]: the click-through outline and digit badges.
//! - [`session`]: one session, driven from the main loop.

pub mod areas;
pub mod engine;
pub mod indicator;
pub mod session;
