//! Pure `zbus` async `org.mpris.MediaPlayer2` controller and player selection helpers.
//!
//! Handles playback state, metadata, seek clamping, excluded player filtering, and player cycling.

use std::collections::HashMap;
use std::time::Duration;

use niridesk_ipc::MediaCommand;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy};

use super::{DbusServiceError, next_stream_item, variant_as_i64, variant_as_str};

// ============================================================================
// 4. MPRIS Media Controller (`org.mpris.MediaPlayer2`, Session Bus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MprisPlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

impl MprisPlaybackStatus {
    fn from_dbus(s: &str) -> Self {
        match s {
            "Playing" => Self::Playing,
            "Paused" => Self::Paused,
            _ => Self::Stopped,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MprisTrackInfo {
    pub bus_name: String,
    pub player_identity: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: Option<String>,
    pub status: MprisPlaybackStatus,
    pub position_us: i64,
    pub length_us: Option<i64>,
}

#[derive(Clone)]
pub struct MprisController {
    conn: Connection,
}

impl MprisController {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_session() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::session().await?))
    }

    pub async fn list_player_bus_names(&self) -> Result<Vec<String>, DbusServiceError> {
        let dbus = zbus::fdo::DBusProxy::new(&self.conn).await?;
        let names = dbus.list_names().await?;
        let mut players: Vec<String> = names
            .into_iter()
            .map(|n| n.to_string())
            .filter(|n| {
                n.starts_with("org.mpris.MediaPlayer2.") && !is_excluded_mpris_bus_name(n)
            })
            .collect();
        players.sort();
        Ok(players)
    }

    pub async fn list_tracks(&self) -> Result<Vec<MprisTrackInfo>, DbusServiceError> {
        let names = self.list_player_bus_names().await?;
        let mut tracks = Vec::new();

        for bus_name in names {
            let Ok(root_proxy) = Proxy::new(
                &self.conn,
                bus_name.as_str(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2",
            )
            .await
            else {
                continue;
            };
            let Ok(player_proxy) = Proxy::new(
                &self.conn,
                bus_name.as_str(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            else {
                continue;
            };

            let player_identity = root_proxy
                .get_property::<String>("Identity")
                .await
                .unwrap_or_else(|_| {
                    bus_name
                        .trim_start_matches("org.mpris.MediaPlayer2.")
                        .to_string()
                });
            if is_excluded_mpris_bus_name(&player_identity) {
                continue;
            }
            let status_raw = player_proxy
                .get_property::<String>("PlaybackStatus")
                .await
                .unwrap_or_else(|_| "Stopped".into());
            let status = MprisPlaybackStatus::from_dbus(&status_raw);
            let position_us = player_proxy.get_property::<i64>("Position").await.unwrap_or(0);
            let meta: HashMap<String, OwnedVariant> = player_proxy
                .get_property("Metadata")
                .await
                .unwrap_or_default();

            let title = meta
                .get("xesam:title")
                .and_then(variant_as_str)
                .unwrap_or_default();
            let artist = extract_mpris_artist(meta.get("xesam:artist"));
            let album = meta
                .get("xesam:album")
                .and_then(variant_as_str)
                .unwrap_or_default();
            let art_url = meta
                .get("mpris:artUrl")
                .and_then(variant_as_str)
                .filter(|s| !s.is_empty());
            let length_us = meta.get("mpris:length").and_then(variant_as_i64);

            tracks.push(MprisTrackInfo {
                bus_name,
                player_identity,
                title,
                artist,
                album,
                art_url,
                status,
                position_us,
                length_us,
            });
        }

        // Prioritize `Playing` over `Paused` over `Stopped`
        tracks.sort_by_key(|t| match t.status {
            MprisPlaybackStatus::Playing => 0_u8,
            MprisPlaybackStatus::Paused => 1,
            MprisPlaybackStatus::Stopped => 2,
        });
        Ok(tracks)
    }

    /// Return the primary eligible MPRIS media player track (`Playing` > `Paused` > `Stopped`),
    /// retaining paused or finished tracks so users can resume or skip previous/next.
    pub async fn active_track(&self) -> Result<Option<MprisTrackInfo>, DbusServiceError> {
        let tracks = self.list_tracks().await?;
        Ok(select_mpris_track(&tracks, None).cloned())
    }

    /// Return the preferred MPRIS track when `preferred_bus` is still present, falling back
    /// cleanly to the primary active track if that player exited or is excluded.
    pub async fn active_track_for_bus(
        &self,
        preferred_bus: Option<&str>,
    ) -> Result<Option<MprisTrackInfo>, DbusServiceError> {
        let tracks = self.list_tracks().await?;
        Ok(select_mpris_track(&tracks, preferred_bus).cloned())
    }

    /// Seek an MPRIS player to an absolute playback timestamp in microseconds using
    /// `org.mpris.MediaPlayer2.Player.SetPosition` (with automatic `Seek` fallback when
    /// `mpris:trackid` is unavailable, `NoTrack`, or rejected by the player).
    pub async fn set_position(
        &self,
        target_bus: Option<&str>,
        target_position_us: i64,
    ) -> Result<(), DbusServiceError> {
        let tracks = self.list_tracks().await?;
        let track = select_mpris_track(&tracks, target_bus)
            .cloned()
            .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?;
        let clamped_us = clamp_mpris_seek_position_us(target_position_us, track.length_us);

        let player_proxy = Proxy::new(
            &self.conn,
            track.bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;

        let meta: HashMap<String, OwnedVariant> = player_proxy
            .get_property("Metadata")
            .await
            .unwrap_or_default();
        let track_id_opt = meta
            .get("mpris:trackid")
            .and_then(|v| {
                OwnedObjectPath::try_from(v.clone())
                    .ok()
                    .map(|p| p.to_string())
                    .or_else(|| variant_as_str(v))
            })
            .filter(|id| !id.is_empty() && !id.ends_with("/NoTrack"));

        if let Some(track_id_str) = track_id_opt
            && let Ok(track_obj) = ObjectPath::try_from(track_id_str.as_str())
            && player_proxy
                .call::<_, _, ()>("SetPosition", &(track_obj, clamped_us))
                .await
                .is_ok()
        {
            return Ok(());
        }

        let offset_us = clamped_us.saturating_sub(track.position_us.max(0));
        player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await?;
        Ok(())
    }

    /// Seek an MPRIS player relatively by `offset_us` microseconds (`org.mpris.MediaPlayer2.Player.Seek`),
    /// automatically falling back to clamped `SetPosition` for players that reject relative `Seek`.
    pub async fn seek_relative(
        &self,
        target_bus: Option<&str>,
        offset_us: i64,
    ) -> Result<(), DbusServiceError> {
        let tracks = self.list_tracks().await?;
        let track = select_mpris_track(&tracks, target_bus)
            .cloned()
            .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?;
        let player_proxy = Proxy::new(
            &self.conn,
            track.bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;
        if player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await.is_ok() {
            return Ok(());
        }
        // Fallback for players whose `Seek` is unsupported or errors at track bounds:
        // compute clamped target timestamp and issue `SetPosition`.
        let clamped_us = clamp_mpris_seek_position_us(
            track.position_us.max(0).saturating_add(offset_us),
            track.length_us,
        );
        let meta: HashMap<String, OwnedVariant> = player_proxy
            .get_property("Metadata")
            .await
            .unwrap_or_default();
        if let Some(track_id_str) = meta
            .get("mpris:trackid")
            .and_then(|v| {
                OwnedObjectPath::try_from(v.clone())
                    .ok()
                    .map(|p| p.to_string())
                    .or_else(|| variant_as_str(v))
            })
            .filter(|id| !id.is_empty() && !id.ends_with("/NoTrack"))
            && let Ok(track_obj) = ObjectPath::try_from(track_id_str.as_str())
        {
            player_proxy
                .call::<_, _, ()>("SetPosition", &(track_obj, clamped_us))
                .await?;
            return Ok(());
        }
        Err(DbusServiceError::Rejected(format!(
            "player '{}' rejected Seek({offset_us}) and exposed no usable mpris:trackid",
            track.player_identity
        )))
    }

    /// Subscribe to real-time MPRIS player `PropertiesChanged`, `Seeked`, and `NameOwnerChanged`
    /// signals on the session bus, emitting coalesced `active_track()` updates with zero polling.
    pub async fn subscribe_active_track(
        &self,
    ) -> Result<(mpsc::Receiver<Option<MprisTrackInfo>>, tokio::task::JoinHandle<()>), DbusServiceError>
    {
        // Use a dedicated session connection for `AddMatch` signal streaming so MPRIS
        // `PropertiesChanged` rules never compete with method calls on the shared client bus.
        let sig_conn = Connection::session().await?;
        if let Ok(dbus_proxy) = Proxy::new(
            &sig_conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        {
            for rule in [
                "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.mpris.MediaPlayer2.Player',member='Seeked',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
            ] {
                let _ = dbus_proxy.call::<_, _, ()>("AddMatch", &(rule,)).await;
            }
        }

        let (tx, rx) = mpsc::channel(16);
        let controller = self.clone();
        let handle = tokio::spawn(async move {
            let mut stream = zbus::MessageStream::from(&sig_conn);
            while let Some(msg_res) = next_stream_item(&mut stream).await {
                let Ok(msg) = msg_res else {
                    continue;
                };
                if msg.message_type() != zbus::message::Type::Signal {
                    continue;
                }
                let header = msg.header();
                let iface = header.interface().map(|i| i.as_str()).unwrap_or("");
                let member = header.member().map(|m| m.as_str()).unwrap_or("");
                let relevant = (iface == "org.freedesktop.DBus.Properties"
                    && member == "PropertiesChanged"
                    && header
                        .path()
                        .is_some_and(|p| p.as_str() == "/org/mpris/MediaPlayer2"))
                    || (iface == "org.mpris.MediaPlayer2.Player"
                        && member == "Seeked"
                        && header
                            .path()
                            .is_some_and(|p| p.as_str() == "/org/mpris/MediaPlayer2"))
                    || (iface == "org.freedesktop.DBus" && member == "NameOwnerChanged");
                if !relevant {
                    continue;
                }
                // Coalesce burst Metadata + PlaybackStatus updates from players switching tracks.
                tokio::time::sleep(Duration::from_millis(60)).await;
                let track = controller.active_track().await.ok().flatten();
                if tx.send(track).await.is_err() {
                    break;
                }
            }
        });
        Ok((rx, handle))
    }

    /// Dispatch `PlayPause`, `Next`, `Previous`, or `Stop` to `target_bus` (or the active player).
    pub async fn dispatch(
        &self,
        command: MediaCommand,
        target_bus: Option<&str>,
    ) -> Result<(), DbusServiceError> {
        let resolved_bus = match target_bus {
            Some(b) => b.to_string(),
            None => self
                .active_track()
                .await?
                .map(|t| t.bus_name)
                .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?,
        };

        let player_proxy = Proxy::new(
            &self.conn,
            resolved_bus.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;

        let method = match command {
            MediaCommand::PlayPause => "PlayPause",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
            MediaCommand::Stop => "Stop",
        };
        player_proxy.call::<_, _, ()>(method, &()).await?;
        Ok(())
    }
}

/// Return `true` when an MPRIS D-Bus name or player identity belongs to a desktop wallpaper
/// renderer (`niridesk-wallpaperd`, `mpvpaper`, `linux-wallpaperengine`) rather than a media app.
pub fn is_excluded_mpris_bus_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mpvpaper")
        || lower.contains("niridesk-wallpaperd")
        || lower.contains("wallpaperd")
        || lower.contains("wallpaperengine")
}

/// Clamp an MPRIS seek position in microseconds to `[0, length_us]` (or `>= 0` when duration is unknown).
pub fn clamp_mpris_seek_position_us(target_us: i64, length_us: Option<i64>) -> i64 {
    let non_neg = target_us.max(0);
    match length_us {
        Some(len) if len > 0 => non_neg.min(len),
        _ => non_neg,
    }
}

/// Select the preferred MPRIS track by `bus_name`, ignoring excluded wallpaper renderers and
/// gracefully falling back to the first `Playing`/`Paused`/titled track when unavailable.
pub fn select_mpris_track<'a>(
    tracks: &'a [MprisTrackInfo],
    preferred_bus: Option<&str>,
) -> Option<&'a MprisTrackInfo> {
    if let Some(bus) = preferred_bus.filter(|b| !b.is_empty() && !is_excluded_mpris_bus_name(b))
        && let Some(found) = tracks
            .iter()
            .find(|t| t.bus_name == bus && !is_excluded_mpris_bus_name(&t.player_identity))
    {
        return Some(found);
    }
    tracks
        .iter()
        .filter(|t| {
            !is_excluded_mpris_bus_name(&t.bus_name)
                && !is_excluded_mpris_bus_name(&t.player_identity)
        })
        .find(|t| t.status != MprisPlaybackStatus::Stopped || !t.title.is_empty())
        .or_else(|| {
            tracks.iter().find(|t| {
                !is_excluded_mpris_bus_name(&t.bus_name)
                    && !is_excluded_mpris_bus_name(&t.player_identity)
            })
        })
}

/// Step forward/backward across eligible MPRIS player bus names, wrapping around cleanly.
pub fn cycle_mpris_player_bus(
    tracks: &[MprisTrackInfo],
    current_bus: Option<&str>,
    step: isize,
) -> Option<String> {
    let eligible: Vec<&MprisTrackInfo> = tracks
        .iter()
        .filter(|t| {
            !is_excluded_mpris_bus_name(&t.bus_name)
                && !is_excluded_mpris_bus_name(&t.player_identity)
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let idx = current_bus
        .and_then(|bus| eligible.iter().position(|t| t.bus_name == bus))
        .unwrap_or(0);
    let next = (idx as isize + step).rem_euclid(eligible.len() as isize) as usize;
    Some(eligible[next].bus_name.clone())
}

fn extract_mpris_artist(val: Option<&OwnedVariant>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Ok(list) = Vec::<String>::try_from(v.clone()) {
        return list
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
    }
    variant_as_str(v).unwrap_or_default()
}

