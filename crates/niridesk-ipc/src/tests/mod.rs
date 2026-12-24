//! Integration and unit test suite for `niridesk-ipc`.
//!
//! ## Submodules
//! - `protocol_and_framing`: `StudioTab` / `UiLocale` compatibility, `bincode`/`serde_json`
//!   round-trips, frame validation, and 1,200-input fuzz sweep.
//! - `transport_and_events`: 64-client stress test, socket bind/inode guards, partial frame reads,
//!   lagged subscriber recovery, shutdown handling, and slow-client timeout isolation.

mod protocol_and_framing;
mod transport_and_events;
