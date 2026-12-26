//! Timeout-bounded NetworkManager, BlueZ, systemd-logind inhibit, and MPRIS controls,
//! plus Bidi-safe OSD media metadata sanitization.

use std::time::Duration;

use niridesk_sys::{BluetoothSnapshot, BluezClient, NetworkManagerClient};
use tokio::sync::mpsc;

use super::{DBUS_OP_TIMEOUT, DbusBridge};
use crate::state::UiEvent;

const MAX_OSD_MEDIA_CHARS: usize = 96;

fn is_bidi_format_char(c: char) -> bool {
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

/// Strip control and Unicode Bidi chars, collapse whitespace runs, trim, and cap length.
pub(super) fn sanitize_osd_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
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
