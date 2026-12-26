//! Bounded per-session assistant reply-duration cache for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - [`MAX_REPLY_DURATIONS_CACHE`]: upper bound on cached assistant message durations inside a
//!   single daemon session.
//! - [`record_reply_duration`]: bounded insert with oldest-`message_id` eviction when full.
//!
//! ## What This Module Does NOT Own
//! - Duration badge rendering (`super::super::chat_view`).
//! - Streaming start/finish lifecycle transitions (`super::super::stream_state`).

use std::collections::HashMap;

/// Upper bound on cached assistant message durations inside a single daemon session.
pub(in super::super) const MAX_REPLY_DURATIONS_CACHE: usize = 256;

/// Insert a completed assistant reply duration while keeping the map bounded at
/// [`MAX_REPLY_DURATIONS_CACHE`], evicting the smallest (oldest) `message_id` when full.
pub(in super::super) fn record_reply_duration(
    map: &mut HashMap<i64, u64>,
    message_id: i64,
    elapsed_ms: u64,
) {
    while map.len() >= MAX_REPLY_DURATIONS_CACHE
        && !map.contains_key(&message_id)
        && let Some(&oldest_id) = map.keys().min()
    {
        map.remove(&oldest_id);
    }
    map.insert(message_id, elapsed_ms);
}
