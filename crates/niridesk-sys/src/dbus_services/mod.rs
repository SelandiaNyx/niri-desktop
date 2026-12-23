//! Pure `zbus` async D-Bus clients and desktop agents for system & session orchestration.
//!
//! Manages `NetworkManagerClient` (Wi-Fi/VPN), `BluezClient` (adapters/devices/pairing),
//! `PowerProfilesClient` & `PerfOrchestrator`, `MprisController`, `LogindManager` / `InhibitGuard`,
//! and `PolkitAgentRegistration` (`POLKIT_AGENT_OBJECT_PATH`) for interactive privilege elevation.
//! Does NOT own `/proc`/DRM hardware telemetry (`hardware.rs`), `systemd` unit files (`systemd_ctrl.rs`),
//! or raw Linux-PAM FFI (`pam.rs`).
//! Degradation invariant: unavailable optional daemons surface typed `DbusServiceError` values cleanly.

use std::pin::Pin;

use thiserror::Error;
use zbus::export::futures_core::Stream;
use zbus::OwnedVariant;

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
