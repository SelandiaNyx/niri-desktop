//! D-Bus session and system service bridge for `niridesk-shell`.
//!
//! Decomposed into cohesive submodules:
//! - `startup`: Connection setup, SNI watcher, Polkit agent registration, and initial probes.
//! - `network`: Serialized NetworkManager status and explicit scans.
//! - `net_bt_media`: Timeout-bounded BlueZ, Logind inhibit, and MPRIS controls.
//! - `tray_power_polkit`: Timeout-bounded SNI/DBusMenu actions, power dispatch, and Polkit auth.
//! - `notif_relay`: Bounded FIFO `NotificationIdTracker` and notification relay task.
//! - `tests`: FIFO eviction/sync-tag cleanup and OSD Bidi/control sanitization tests.
//!
//! Explicitly does NOT own PipeWire audio, backlight/DDC-CI brightness, Wayland gamma/clipboard/idle
//! daemons (`audio_brightness.rs`, `telemetry_workers/`), wallpaper rendering (`wallpaper/`),
//! or child process spawning (`launchers/` handles `niridesk-lock` via [`SessionLockerHandle`]).
//!
//! ## Safety & Degradation Boundaries
//! - Honors `ephemeral` and `host_safe_dbus` so isolated/nested test runs never hijack host D-Bus
//!   names or trigger destructive power actions (`PowerOff` / `Reboot` / `Logout` / `Suspend`).
//! - All D-Bus operations are bounded by timeouts and degrade cleanly when a daemon is absent.

use std::sync::Arc;
use std::time::Duration;

use niridesk_sys::{
    BluetoothSnapshot, BluezClient, InhibitGuard, LogindManager, MprisController,
    PolkitAgentRegistration, PowerProfilesClient,
};
use tokio::sync::{mpsc, watch};

use crate::state::UiEvent;

mod network;
mod net_bt_media;
mod notif_relay;
mod startup;
mod tray_menu;
mod tray_power_polkit;

#[cfg(test)]
mod tests;

pub(super) const DBUS_OP_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const SNI_ACTION_TIMEOUT: Duration = Duration::from_secs(4);

/// Aggregated session/system D-Bus clients and watcher connections managed by the backend hub.
pub(super) struct DbusBridge {
    pub(super) dbus_notif_conn: Option<zbus::Connection>,
    pub(super) sni_conn: Option<zbus::Connection>,
    pub(super) nm_client: Option<network::NetworkFeed>,
    pub(super) bluez_client: Option<BluezClient>,
    pub(super) latest_bt_tx: watch::Sender<Option<BluetoothSnapshot>>,
    pub(super) latest_bt_rx: watch::Receiver<Option<BluetoothSnapshot>>,
    pub(super) logind_mgr: Option<LogindManager>,
    pub(super) logind_inhibit_guard: Option<InhibitGuard>,
    pub(super) polkit_reg: Option<Arc<PolkitAgentRegistration>>,
    pub(super) mpris_client: Option<MprisController>,
    pub(super) ephemeral: bool,
    pub(super) ui_tx: mpsc::UnboundedSender<UiEvent>,
}

/// Optional system clients initialized during D-Bus startup that belong to sibling modules.
pub(super) struct DbusStartupOutputs {
    pub(super) bridge: DbusBridge,
    pub(super) ppd_client: Option<PowerProfilesClient>,
}

impl DbusBridge {
    pub(super) fn logind_cloned(&self) -> Option<LogindManager> {
        self.logind_mgr.clone()
    }

    pub(super) fn latest_bt_rx(&self) -> &watch::Receiver<Option<BluetoothSnapshot>> {
        &self.latest_bt_rx
    }

    /// Release all owned D-Bus connections, clients, guards, and registrations during shutdown.
    pub(super) fn shutdown_drop(&mut self) {
        drop(self.logind_inhibit_guard.take());
        drop(self.polkit_reg.take());
        drop(self.mpris_client.take());
        drop(self.logind_mgr.take());
        drop(self.bluez_client.take());
        drop(self.nm_client.take());
        drop(self.sni_conn.take());
        drop(self.dbus_notif_conn.take());
    }
}
