//! Pure `zbus` async D-Bus clients and desktop agents for system & session orchestration.
//!
//! Manages `NetworkManagerClient` (Wi-Fi/VPN), `BluezClient` (adapters/devices/pairing),
//! `PowerProfilesClient` & `PerfOrchestrator`, `MprisController`, `LogindManager` / `InhibitGuard`,
//! and `PolkitAgentRegistration` (`POLKIT_AGENT_OBJECT_PATH`) for interactive privilege elevation.
//! Does NOT own `/proc`/DRM hardware telemetry (`hardware.rs`), `systemd` unit files (`systemd_ctrl.rs`),
//! or raw Linux-PAM FFI (`pam.rs`).
//! Degradation invariant: unavailable optional daemons surface typed `DbusServiceError` values cleanly.

use std::pin::Pin;
use std::time::Duration;

use thiserror::Error;
use zbus::export::futures_core::Stream;
use zbus::OwnedVariant;

/// Default bounded timeout for read/control D-Bus RPCs against external daemons.
pub(super) const DBUS_CALL_TIMEOUT: Duration = Duration::from_secs(4);
/// Bounded timeout for D-Bus RPCs that perform handshakes or wait on authority checks.
pub(super) const DBUS_LONG_TIMEOUT: Duration = Duration::from_secs(15);
/// Bounded timeout for opening a system or session D-Bus connection.
pub(super) const DBUS_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);

mod bluez;
mod mpris_client;
mod network_manager;
pub mod nm_settings;
mod polkit_agent;
mod power_logind;

#[cfg(test)]
mod tests;

pub use bluez::{BluetoothAdapterInfo, BluetoothDeviceInfo, BluetoothSnapshot, BluezClient};
pub use mpris_client::{
    MprisController, MprisPlaybackStatus, MprisTrackInfo, clamp_mpris_seek_position_us,
    cycle_mpris_player_bus, is_excluded_mpris_bus_name, select_mpris_track,
};
pub use network_manager::{
    NetworkManagerClient, NetworkStatus, WifiAccessPoint, WifiSecurity, classify_nm_wifi_security,
};
pub use nm_settings::{
    apply_nm_connection_dns_dbus, delete_nm_saved_connection_dbus, probe_nm_devices_dbus,
    probe_nm_saved_connections_dbus, set_nm_connection_active_dbus,
    set_nm_connection_autoconnect_dbus,
};
pub use polkit_agent::{
    POLKIT_AGENT_OBJECT_PATH, PolkitAgentEvent, PolkitAgentRegistration, PolkitAuthPrompt,
    PolkitHelperOutcome, authenticate_polkit_cookie, extract_polkit_usernames,
};
pub use power_logind::{
    InhibitGuard, LogindManager, PerfOrchestrator, PerfPolicyConfig, PerfTransitionOutcome,
    PowerProfilesClient, matches_gaming_window,
};

#[derive(Debug, Error)]
pub enum DbusServiceError {
    #[error("D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("D-Bus standard interface error: {0}")]
    Fdo(#[from] zbus::fdo::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("service operation unavailable or rejected: {0}")]
    Rejected(String),
}

pub(super) async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

pub(super) fn variant_as_str(v: &OwnedVariant) -> Option<String> {
    <&str>::try_from(v)
        .map(ToOwned::to_owned)
        .ok()
        .or_else(|| String::try_from(v.clone()).ok())
}

pub(super) fn variant_as_bool(v: &OwnedVariant) -> Option<bool> {
    bool::try_from(v).ok()
}

pub(super) fn variant_as_u8(v: &OwnedVariant) -> Option<u8> {
    u8::try_from(v).ok()
}

pub(super) fn variant_as_u32(v: &OwnedVariant) -> Option<u32> {
    u32::try_from(v).ok()
}

pub(super) fn variant_as_i64(v: &OwnedVariant) -> Option<i64> {
    i64::try_from(v).ok()
}

/// Run an async D-Bus operation under a hard timeout, mapping expiry to `DbusServiceError::Rejected`.
pub(super) async fn with_dbus_timeout<T, F>(
    timeout: Duration,
    label: &str,
    fut: F,
) -> Result<T, DbusServiceError>
where
    F: std::future::Future<Output = Result<T, DbusServiceError>>,
{
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| DbusServiceError::Rejected(format!("{label} timed out")))?
}

/// Canonical 17-character Unicode Bidi override/isolate and invisible zero-width format filter.
#[inline]
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line D-Bus display text with whitespace-first ordering.
///
/// Whitespace (`\r`, `\n`, `\t`, `\x0B`, `\x0C`, Unicode spaces) is normalized **before**
/// `char::is_control()` so tabs/newlines collapse into single spaces instead of gluing words.
/// Strips all 17 canonical Bidi/format marks and remaining control chars, truncating to at most
/// `max_chars` Unicode scalar values (reserving one slot for `'…'` when truncated).
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut char_count = 0_usize;
    let mut truncated = false;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`, `\n`, `\r`, `\x0B`, `\x0C` match both.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if char_count >= max_chars {
                truncated = true;
                break;
            }
            cleaned.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= max_chars {
            truncated = true;
            break;
        }
        cleaned.push(ch);
        char_count += 1;
    }

    if !truncated {
        return cleaned;
    }

    while char_count >= max_chars && cleaned.pop().is_some() {
        char_count -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Validate and bound an untrusted media artwork URL (`https://`, `http://`, or `file://` only).
pub(super) fn sanitize_bounded_url(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || max_chars == 0 || trimmed.chars().count() > max_chars {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("file://"))
        .then(|| trimmed.to_string())
}

/// Clamp daemon-reported byte percentage properties (battery / signal strength) to `0..=100`.
#[inline]
pub(super) fn clamp_percent_u8(pct: u8) -> u8 {
    pct.min(100)
}
