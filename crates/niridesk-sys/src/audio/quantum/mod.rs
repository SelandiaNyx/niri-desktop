//! Explicit, session-only PipeWire buffer controls. A mixer refresh and a
//! power profile change never query or override the clock. Recheck server,
//! rate, range, previous forced value and pinned metadata object before a
//! single write. Only a complete independent readback enables undo.

mod report;
#[cfg(test)]
mod tests;
mod transaction;
mod transport;

use super::endpoint::PipeWireServer;
use report::Reading;
pub use transaction::{ClockDocument, ClockReview, ClockSession};
use transport::ClockServer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockIssue {
    Unavailable,
    Invalid,
    Unsupported,
    Unchanged,
    Changed,
    Busy,
    Unconfirmed,
}

pub const PRESETS: [Option<u32>; 4] = [None, Some(256), Some(512), Some(1024)];
