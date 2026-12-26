//! Input caps, queue bounds, timeout clamping, and byte-boundary truncation helpers for
//! `org.freedesktop.Notifications`.
//!
//! - **Owns**: Numeric limits protecting RAM, CPU, and SQLite WAL from hostile D-Bus floods,
//!   UTF-8-safe raw byte slicing, and `expire_timeout` normalization.
//! - **Does NOT own**: Markup parsing, Bidi sanitization, or D-Bus object dispatch.
//! - **Safety**: Pure arithmetic/slicing with zero panicking paths and zero `unsafe`.

use std::time::Duration;

pub const NOTIFICATIONS_BUS_NAME: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_OBJECT_PATH: &str = "/org/freedesktop/Notifications";

/// Maximum characters persisted per notification summary/body to bound RAM & SQLite WAL growth
/// even under 10KB+ fuzz bursts.
pub const MAX_SUMMARY_CHARS: usize = 256;
pub const MAX_BODY_CHARS: usize = 2048;

// Character caps for sanitized metadata and action fields.
pub(super) const MAX_APP_NAME_CHARS: usize = 64;
pub(super) const MAX_APP_ICON_CHARS: usize = 128;
pub(super) const MAX_SYNC_TAG_CHARS: usize = 128;
pub(super) const MAX_CATEGORY_CHARS: usize = 64;
pub(super) const MAX_DESKTOP_ENTRY_CHARS: usize = 128;
pub(super) const MAX_ACTION_PAIRS: usize = 6;
pub(super) const MAX_ACTION_KEY_CHARS: usize = 128;
pub(super) const MAX_ACTION_LABEL_CHARS: usize = 64;
pub(super) const MAX_ACTION_FALLBACK_LABEL_CHARS: usize = 32;

// Raw pre-sanitization byte/element caps so multi-MB D-Bus payloads cannot stall parsing.
pub(super) const MAX_RAW_APP_NAME_BYTES: usize = 1024;
pub(super) const MAX_RAW_APP_ICON_BYTES: usize = 2048;
pub(super) const MAX_RAW_SUMMARY_BYTES: usize = 16 * 1024;
pub(super) const MAX_RAW_BODY_BYTES: usize = 64 * 1024;
pub(super) const MAX_RAW_HINT_STR_BYTES: usize = 2048;
pub(super) const MAX_RAW_ACTION_ELEMENTS: usize = 64;
pub(super) const MAX_HINTS_ENTRIES: usize = 64;
pub(super) const MAX_HINT_KEY_BYTES: usize = 128;

// Queue backpressure & RPC reply bounds (preserves `UnboundedSender` API while bounding in-flight work).
pub(super) const MAX_IN_FLIGHT_COMMANDS: usize = 128;
pub(super) const COMMAND_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const SESSION_BUS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

// Freedesktop `expire_timeout` bounds matching `daemon::domain_pipelines::ingestion`.
pub(super) const MIN_EXPIRE_TIMEOUT_MS: i32 = 1_500;
pub(super) const MAX_EXPIRE_TIMEOUT_MS: i32 = 15_000;

// Safe bounds for Freedesktop `image-data` / `image_data` / `icon_data` pixel buffers.
pub(super) const MAX_IMAGE_DIMENSION: u32 = 1024;
pub(super) const MAX_IMAGE_DATA_BYTES: usize = 4 * 1024 * 1024;

/// Truncate `raw` to at most `max_bytes` along a valid UTF-8 character boundary.
pub(super) fn truncate_str_to_bytes(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

/// Normalize Freedesktop `expire_timeout` into safe bounds:
/// - `< 0` -> `-1` (server default duration)
/// - `0` -> `0` (never expire / sticky)
/// - `> 0` -> clamped to `MIN_EXPIRE_TIMEOUT_MS..=MAX_EXPIRE_TIMEOUT_MS`
pub(super) fn clamp_expire_timeout_ms(expire_timeout: i32) -> i32 {
    if expire_timeout < 0 {
        -1
    } else if expire_timeout == 0 {
        0
    } else {
        expire_timeout.clamp(MIN_EXPIRE_TIMEOUT_MS, MAX_EXPIRE_TIMEOUT_MS)
    }
}
