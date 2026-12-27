//! Pure `zbus` async `org.mpris.MediaPlayer2` controller and player selection helpers.
//!
//! Handles playback state, metadata, seek clamping, excluded player filtering, and player cycling.

use std::collections::HashMap;
use std::time::Duration;

use niridesk_ipc::MediaCommand;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

use super::{
    DBUS_CALL_TIMEOUT, DBUS_CONNECT_TIMEOUT, DbusServiceError, is_bidi_or_format_char,
    next_stream_item, sanitize_bounded_url, sanitize_display_text, variant_as_i64, variant_as_str,
    with_dbus_timeout,
};

const MAX_MPRIS_PLAYERS: usize = 32;
const MAX_MPRIS_IDENTITY_CHARS: usize = 128;
const MAX_MPRIS_META_CHARS: usize = 256;
const MAX_MPRIS_ART_URL_CHARS: usize = 2048;
const MAX_MPRIS_ARTISTS: usize = 16;
const MPRIS_PLAYER_TIMEOUT: Duration = Duration::from_millis(800);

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
        let conn = with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "MPRIS connect_session", async {
            Ok(Connection::session().await?)
        })
        .await?;
        Ok(Self::new(conn))
    }

    async fn player_proxy<'a>(&'a self, bus_name: &'a str) -> Result<Proxy<'a>, DbusServiceError> {
        Ok(Proxy::new(
            &self.conn,
            bus_name,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?)
    }

    pub async fn list_player_bus_names(&self) -> Result<Vec<String>, DbusServiceError> {
        let names = with_dbus_timeout(DBUS_CALL_TIMEOUT, "MPRIS list_names", async {
            let dbus = zbus::fdo::DBusProxy::new(&self.conn).await?;
            Ok(dbus.list_names().await?)
        })
        .await?;
        let mut players: Vec<String> = names
            .into_iter()
            .map(|n| n.to_string())
            .filter(|n| is_valid_mpris_bus_name(n))
            .collect();
        players.sort();
        players.truncate(MAX_MPRIS_PLAYERS);
        Ok(players)
    }

    pub async fn list_tracks(&self) -> Result<Vec<MprisTrackInfo>, DbusServiceError> {
        let names = self.list_player_bus_names().await?;
        let mut tracks = Vec::with_capacity(names.len());
        for bus_name in names {
            let Ok(Some(track)) =
                tokio::time::timeout(MPRIS_PLAYER_TIMEOUT, self.probe_player_track(&bus_name))
                    .await
            else {
                continue;
            };
            tracks.push(track);
        }
        // Prioritize `Playing` over `Paused` over `Stopped`
        tracks.sort_by_key(|t| match t.status {
            MprisPlaybackStatus::Playing => 0_u8,
            MprisPlaybackStatus::Paused => 1,
            MprisPlaybackStatus::Stopped => 2,
        });
        tracks.truncate(MAX_MPRIS_PLAYERS);
        Ok(tracks)
    }

    async fn probe_player_track(&self, bus_name: &str) -> Option<MprisTrackInfo> {
        let root_proxy = Proxy::new(
            &self.conn,
            bus_name,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2",
        )
        .await
        .ok()?;
        let player_proxy = self.player_proxy(bus_name).await.ok()?;
        let raw_identity = root_proxy
            .get_property::<String>("Identity")
            .await
            .unwrap_or_else(|_| bus_name.trim_start_matches("org.mpris.MediaPlayer2.").to_string());
        if is_excluded_mpris_bus_name(&raw_identity) {
            return None;
        }
        let cleaned_id = sanitize_display_text(&raw_identity, MAX_MPRIS_IDENTITY_CHARS);
        let player_identity = if cleaned_id.is_empty() {
            sanitize_display_text(
                bus_name.trim_start_matches("org.mpris.MediaPlayer2."),
                MAX_MPRIS_IDENTITY_CHARS,
            )
        } else {
            cleaned_id
        };
        if is_excluded_mpris_bus_name(&player_identity) {
            return None;
        }
        let status_raw = player_proxy
            .get_property::<String>("PlaybackStatus")
            .await
            .unwrap_or_else(|_| "Stopped".into());
        let position_us = player_proxy
            .get_property::<i64>("Position")
            .await
            .unwrap_or(0)
            .max(0);
        let meta: HashMap<String, OwnedVariant> = player_proxy
            .get_property("Metadata")
            .await
            .unwrap_or_default();
        Some(build_sanitized_mpris_track(
            bus_name.to_string(),
            player_identity,
            &status_raw,
            position_us,
            &meta,
        ))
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
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "MPRIS SetPosition", async {
            let player_proxy = self.player_proxy(&track.bus_name).await?;
            let meta: HashMap<String, OwnedVariant> = player_proxy
                .get_property("Metadata")
                .await
                .unwrap_or_default();
            if let Some(track_obj) = extract_track_id(&meta)
                && player_proxy
                    .call::<_, _, ()>("SetPosition", &(&track_obj, clamped_us))
                    .await
                    .is_ok()
            {
                return Ok(());
            }
            let offset_us = clamped_us.saturating_sub(track.position_us.max(0));
            player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await?;
            Ok(())
        })
        .await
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
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "MPRIS Seek", async {
            let player_proxy = self.player_proxy(&track.bus_name).await?;
            if player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await.is_ok() {
                return Ok(());
            }
            let clamped_us = clamp_mpris_seek_position_us(
                track.position_us.max(0).saturating_add(offset_us),
                track.length_us,
            );
            let meta: HashMap<String, OwnedVariant> = player_proxy
                .get_property("Metadata")
                .await
                .unwrap_or_default();
            if let Some(track_obj) = extract_track_id(&meta) {
                player_proxy
                    .call::<_, _, ()>("SetPosition", &(&track_obj, clamped_us))
                    .await?;
                return Ok(());
            }
            Err(DbusServiceError::Rejected(format!(
                "player '{}' rejected Seek({offset_us}) and exposed no usable mpris:trackid",
                track.player_identity
            )))
        })
        .await
    }

    /// Subscribe to real-time MPRIS player `PropertiesChanged`, `Seeked`, and `NameOwnerChanged`
    /// signals on the session bus, emitting coalesced `active_track()` updates with zero polling.
    pub async fn subscribe_active_track(
        &self,
    ) -> Result<(mpsc::Receiver<Option<MprisTrackInfo>>, tokio::task::JoinHandle<()>), DbusServiceError>
    {
        // Use a dedicated session connection for `AddMatch` signal streaming so MPRIS
        // `PropertiesChanged` rules never compete with method calls on the shared client bus.
        let sig_conn = with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "MPRIS subscribe session", async {
            Ok(Connection::session().await?)
        })
        .await?;
        let _ = with_dbus_timeout(DBUS_CALL_TIMEOUT, "MPRIS AddMatch", async {
            let dbus_proxy = Proxy::new(
                &sig_conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .await?;
            for rule in [
                "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.mpris.MediaPlayer2.Player',member='Seeked',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
            ] {
                let _ = dbus_proxy.call::<_, _, ()>("AddMatch", &(rule,)).await;
            }
            Ok(())
        })
        .await;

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
            Some(b) => {
                if !is_valid_mpris_bus_name(b) {
                    return Err(DbusServiceError::Rejected(
                        "invalid MPRIS player bus name".into(),
                    ));
                }
                b.to_string()
            }
            None => self
                .active_track()
                .await?
                .map(|t| t.bus_name)
                .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?,
        };
        let method = match command {
            MediaCommand::PlayPause => "PlayPause",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
            MediaCommand::Stop => "Stop",
        };
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "MPRIS dispatch", async {
            let player_proxy = self.player_proxy(&resolved_bus).await?;
            player_proxy.call::<_, _, ()>(method, &()).await?;
            Ok(())
        })
        .await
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

fn is_eligible_track(t: &MprisTrackInfo) -> bool {
    !is_excluded_mpris_bus_name(&t.bus_name) && !is_excluded_mpris_bus_name(&t.player_identity)
}

/// Select the preferred MPRIS track by `bus_name`, ignoring excluded wallpaper renderers and
/// gracefully falling back to the first `Playing`/`Paused`/titled track when unavailable.
pub fn select_mpris_track<'a>(tracks: &'a [MprisTrackInfo], preferred_bus: Option<&str>) -> Option<&'a MprisTrackInfo> {
    if let Some(bus) = preferred_bus.filter(|b| !b.is_empty() && !is_excluded_mpris_bus_name(b))
        && let Some(found) = tracks.iter().find(|t| t.bus_name == bus && !is_excluded_mpris_bus_name(&t.player_identity))
    {
        return Some(found);
    }
    tracks
        .iter()
        .filter(|t| is_eligible_track(t))
        .find(|t| t.status != MprisPlaybackStatus::Stopped || !t.title.is_empty())
        .or_else(|| tracks.iter().find(|t| is_eligible_track(t)))
}

/// Step forward/backward across eligible MPRIS player bus names, wrapping around cleanly.
pub fn cycle_mpris_player_bus(tracks: &[MprisTrackInfo], current_bus: Option<&str>, step: isize) -> Option<String> {
    let eligible: Vec<&MprisTrackInfo> = tracks.iter().filter(|t| is_eligible_track(t)).collect();
    if eligible.is_empty() {
        return None;
    }
    let idx = current_bus.and_then(|bus| eligible.iter().position(|t| t.bus_name == bus)).unwrap_or(0);
    let next = (idx as isize + step).rem_euclid(eligible.len() as isize) as usize;
    Some(eligible[next].bus_name.clone())
}

pub(super) fn is_valid_mpris_bus_name(name: &str) -> bool {
    name.strip_prefix("org.mpris.MediaPlayer2.").is_some_and(|rest| !rest.is_empty())
        && name.len() <= 255
        && !name.chars().any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
        && !is_excluded_mpris_bus_name(name)
}

fn extract_track_id(meta: &HashMap<String, OwnedVariant>) -> Option<OwnedObjectPath> {
    let raw = meta.get("mpris:trackid").and_then(|v| {
        OwnedObjectPath::try_from(v.clone()).ok().map(|p| p.to_string()).or_else(|| variant_as_str(v))
    })?;
    (!raw.is_empty() && !raw.ends_with("/NoTrack")).then(|| OwnedObjectPath::try_from(raw).ok()).flatten()
}

pub(super) fn build_sanitized_mpris_track(
    bus_name: String,
    player_identity: String,
    status_raw: &str,
    position_us: i64,
    meta: &HashMap<String, OwnedVariant>,
) -> MprisTrackInfo {
    let clean_field = |key: &str| {
        meta.get(key).and_then(variant_as_str).map(|s| sanitize_display_text(&s, MAX_MPRIS_META_CHARS)).unwrap_or_default()
    };
    MprisTrackInfo {
        bus_name,
        player_identity,
        title: clean_field("xesam:title"),
        artist: sanitize_display_text(&extract_mpris_artist(meta.get("xesam:artist")), MAX_MPRIS_META_CHARS),
        album: clean_field("xesam:album"),
        art_url: meta.get("mpris:artUrl").and_then(variant_as_str).and_then(|s| sanitize_bounded_url(&s, MAX_MPRIS_ART_URL_CHARS)),
        status: MprisPlaybackStatus::from_dbus(status_raw),
        position_us: position_us.max(0),
        length_us: meta.get("mpris:length").and_then(variant_as_i64).filter(|&len| len > 0),
    }
}

fn extract_mpris_artist(val: Option<&OwnedVariant>) -> String {
    let Some(v) = val else { return String::new(); };
    if let Ok(list) = Vec::<String>::try_from(v.clone()) {
        return list.into_iter().filter(|s| !s.is_empty()).take(MAX_MPRIS_ARTISTS).collect::<Vec<_>>().join(", ");
    }
    variant_as_str(v).unwrap_or_default()
}

