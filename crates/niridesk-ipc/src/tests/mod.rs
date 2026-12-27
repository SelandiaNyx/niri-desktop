//! Integration and unit test suite for `niridesk-ipc`.
//!
//! ## Submodules
//! - `protocol`: `StudioTab` / `UiLocale` compatibility, `bincode`/`serde_json`
//!   round-trips, card ID validation, and canonical Bidi wire-string preservation.
//! - `framing`: Frame header validation, length bounds, codec mismatches, async stream
//!   decoding, and 1,200-input fuzz sweep.
//! - `transport_and_events`: 64-client stress test, socket bind/inode guards, partial frame reads,
//!   lagged subscriber recovery, shutdown handling, and slow-client timeout isolation.

mod framing;
mod protocol;
mod transport_and_events;
