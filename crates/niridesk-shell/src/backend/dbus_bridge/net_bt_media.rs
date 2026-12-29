//! Timeout-bounded NetworkManager, BlueZ, systemd-logind inhibit, and MPRIS controls,
//! plus Bidi-safe OSD media metadata sanitization.

use std::time::Duration;

use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{BluetoothSnapshot, BluezClient, NetworkManagerClient};
use tokio::sync::mpsc;

use super::{DBUS_OP_TIMEOUT, DbusBridge};
use crate::state::UiEvent;

const MAX_OSD_MEDIA_CHARS: usize = 96;

/// Collapse all Unicode whitespace (`\r`/`\n`/`\t`/`\x0B`/`\x0C`/`\u{0085}` and non-control
/// whitespace) to `' '` before stripping remaining C0/DEL/C1 controls and Unicode Bidi chars,
/// trim edges, and cap scalar count without ellipsis.
// Cannot delegate directly to `niridesk_sys::text_sanitize::sanitize_single_line`: that helper
// appends `'…'` on truncation.
pub(super) fn sanitize_osd_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut count = 0_usize;
    for ch in raw.chars() {
        // Check `is_whitespace()` before `is_control()` so CR/LF/TAB/VT/FF/NEL and Unicode
        // whitespace collapse to `' '` instead of fusing adjacent words.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    out
}

impl DbusBridge {
    pub(in crate::backend) async fn set_wifi_enabled(&self, enabled: bool) {
        if let Some(ref nm) = self.nm_client {
            let _ = tokio::time::timeout(DBUS_OP_TIMEOUT, nm.set_wifi_enabled(enabled)).await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        } else {
            let _ = self.ui_tx.send(UiEvent::NetworkUpdated {
                status: None,
                access_points: Vec::new(),
            });
        }
    }

    pub(in crate::backend) async fn request_wifi_scan(&self) {
        if let Some(ref nm) = self.nm_client {
            let _ = tokio::time::timeout(DBUS_OP_TIMEOUT, nm.request_wifi_scan()).await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        } else {
            // Clear `wifi_scanning` cleanly when NetworkManager is absent (`iwd`/`systemd-networkd`).
            let _ = self.ui_tx.send(UiEvent::NetworkUpdated {
                status: None,
                access_points: Vec::new(),
            });
        }
    }

    pub(in crate::backend) async fn connect_wifi(&self, ssid: &str) {
        if let Some(ref nm) = self.nm_client {
            match tokio::time::timeout(DBUS_OP_TIMEOUT, nm.connect_wifi(ssid, None)).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::debug!(?err, ssid, "QuickDeck open/saved Wi-Fi connect failed");
                    let _ = self
                        .ui_tx
                        .send(UiEvent::WifiConnectNeedsAuth(ssid.to_string()));
                }
                Err(_) => {
                    tracing::debug!(ssid, "QuickDeck Wi-Fi connect timed out");
                }
            }
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(in crate::backend) async fn disconnect_wifi(&self) {
        if let Some(ref nm) = self.nm_client {
            let _ = tokio::time::timeout(DBUS_OP_TIMEOUT, nm.disconnect_wifi()).await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(in crate::backend) async fn refresh_network(&self) {
        if let Some(ref nm) = self.nm_client {
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(in crate::backend) async fn set_bluetooth_powered(&self, powered: bool) {
        if let Some(ref bz) = self.bluez_client {
            let _ = tokio::time::timeout(DBUS_OP_TIMEOUT, bz.set_powered(powered)).await;
            self.refresh_and_publish_bluetooth(bz).await;
        } else {
            let _ = self
                .ui_tx
                .send(UiEvent::BluetoothUpdated(BluetoothSnapshot::default()));
        }
    }

    pub(in crate::backend) async fn refresh_bluetooth(&self) {
        if let Some(ref bz) = self.bluez_client {
            self.refresh_and_publish_bluetooth(bz).await;
        }
    }

    pub(in crate::backend) async fn set_bluetooth_device_connected(
        &self,
        object_path: &str,
        connect: bool,
    ) {
        if let Some(ref bz) = self.bluez_client {
            if connect {
                let _ =
                    tokio::time::timeout(DBUS_OP_TIMEOUT, bz.connect_device(object_path)).await;
            } else {
                let _ =
                    tokio::time::timeout(DBUS_OP_TIMEOUT, bz.disconnect_device(object_path)).await;
            }
            self.refresh_and_publish_bluetooth(bz).await;
        }
    }

    async fn refresh_and_publish_bluetooth(&self, bz: &BluezClient) {
        if let Ok(Ok(snap)) = tokio::time::timeout(DBUS_OP_TIMEOUT, bz.snapshot()).await {
            self.latest_bt_tx.send_replace(Some(snap.clone()));
            let _ = self.ui_tx.send(UiEvent::BluetoothUpdated(snap));
        }
    }

    pub(in crate::backend) async fn set_idle_inhibit_guard(&mut self, inhibited: bool) {
        if !inhibited {
            self.logind_inhibit_guard = None;
        } else if self.logind_inhibit_guard.is_none()
            && let Some(ref lg) = self.logind_mgr
        {
            self.logind_inhibit_guard = tokio::time::timeout(
                DBUS_OP_TIMEOUT,
                lg.inhibit_idle_sleep("niridesk-shell", "User enabled Stay-Awake mode"),
            )
            .await
            .ok()
            .and_then(Result::ok);
        }
    }

    /// The watch channel describes who owns this one FD. Never adopt an
    /// existing manual lock for a scene or duplicate the logind/Wayland lock.
    /// Only an explicit transition to a held state may request an inhibitor.
    pub(in crate::backend) async fn review_idle(
        &mut self,
        owner: niridesk_ipc::SceneAwake,
        change: Option<(niridesk_ipc::SceneAwake, niridesk_ipc::SceneAwake)>,
    ) -> Option<niridesk_ipc::SceneAwake> {
        use niridesk_ipc::SceneAwake::Available;
        if self
            .logind_inhibit_guard
            .as_ref()
            .is_some_and(|fd| !fd.is_held())
        {
            self.logind_inhibit_guard = None;
            return None;
        }
        let actual = if self.logind_inhibit_guard.is_none() {
            self.logind_mgr.as_ref()?;
            Available
        } else {
            owner
        };
        let Some((before, target)) = change else {
            return Some(actual);
        };
        if actual != before {
            return Some(actual);
        }
        self.set_idle_inhibit_guard(target != Available).await;
        if target == Available {
            return Some(Available);
        }
        if self
            .logind_inhibit_guard
            .as_ref()
            .is_some_and(|fd| fd.is_held())
        {
            Some(target)
        } else {
            self.logind_inhibit_guard = None;
            None
        }
    }

    pub(in crate::backend) async fn media_control(&self, command: niridesk_ipc::MediaCommand) {
        if let Some(ref mp) = self.mpris_client {
            let ok = tokio::time::timeout(DBUS_OP_TIMEOUT, mp.dispatch(command, None))
                .await
                .is_ok_and(|res| res.is_ok());
            // Brief settle for MPRIS player to flip PlaybackStatus / Metadata before OSD snapshot.
            if ok {
                tokio::time::sleep(Duration::from_millis(55)).await;
            }
            if let Ok(Ok(track)) = tokio::time::timeout(DBUS_OP_TIMEOUT, mp.active_track()).await {
                if ok
                    && let Some(ref info) = track
                {
                    let raw_title = if info.title.is_empty() {
                        &info.player_identity
                    } else {
                        &info.title
                    };
                    let _ = self.ui_tx.send(UiEvent::ShowOsd(
                        niridesk_ipc::OsdPayload::MediaPlayback {
                            title: sanitize_osd_text(raw_title, MAX_OSD_MEDIA_CHARS),
                            artist: sanitize_osd_text(&info.artist, MAX_OSD_MEDIA_CHARS),
                            playing: info.status == niridesk_sys::MprisPlaybackStatus::Playing,
                        },
                    ));
                }
                let _ = self.ui_tx.send(UiEvent::MprisUpdated(track));
            }
        }
    }

    pub(in crate::backend) async fn refresh_mpris(&self) {
        if let Some(ref mp) = self.mpris_client
            && let Ok(Ok(track)) = tokio::time::timeout(DBUS_OP_TIMEOUT, mp.active_track()).await
        {
            let _ = self.ui_tx.send(UiEvent::MprisUpdated(track));
        }
    }
}

pub(super) async fn publish_network_snapshot(
    nm: &NetworkManagerClient,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    let status = tokio::time::timeout(DBUS_OP_TIMEOUT, nm.status())
        .await
        .ok()
        .and_then(Result::ok);
    let access_points = tokio::time::timeout(DBUS_OP_TIMEOUT, nm.list_access_points())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let _ = ui_tx.send(UiEvent::NetworkUpdated {
        status,
        access_points,
    });
}
