//! Privacy-safe MPRIS metadata snapshot normalization (with invisible Unicode format/Bidi
//! override/isolate stripping), `NIRIDESK_LOCK_HIDE_MEDIA` env parsing, and shared Cairo hit-box
//! geometry.

use std::env;

use niridesk_design::tr;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo, is_excluded_mpris_bus_name};

/// Environment variable that hides the lockscreen Now-Playing MPRIS card and skips D-Bus polling.
pub const ENV_HIDE_MEDIA: &str = "NIRIDESK_LOCK_HIDE_MEDIA";

/// Maximum character lengths for truncated MPRIS text lines inside the lockscreen card.
pub const MAX_MEDIA_TITLE_CHARS: usize = 34;
pub const MAX_MEDIA_SUBTITLE_CHARS: usize = 36;

/// Sanitized, display-ready Now-Playing snapshot sourced from `org.mpris.MediaPlayer2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlayingSnapshot {
    pub bus_name: String,
    pub player_identity: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

impl NowPlayingSnapshot {
    /// Build a privacy-safe, wallpaper-daemon-filtered, truncated snapshot from `MprisTrackInfo`.
    /// Returns `None` for excluded wallpaper daemons or stopped players with empty titles.
    pub fn from_mpris_track(track: &MprisTrackInfo) -> Option<Self> {
        if is_excluded_mpris_bus_name(&track.bus_name)
            || is_excluded_mpris_bus_name(&track.player_identity)
        {
            return None;
        }
        if track.status == MprisPlaybackStatus::Stopped && track.title.trim().is_empty() {
            return None;
        }

        let clean_title = sanitize_and_truncate(&track.title, MAX_MEDIA_TITLE_CHARS);
        let clean_artist = sanitize_and_truncate(&track.artist, MAX_MEDIA_SUBTITLE_CHARS);
        let clean_identity =
            sanitize_and_truncate(&track.player_identity, MAX_MEDIA_SUBTITLE_CHARS);

        Some(Self {
            bus_name: track.bus_name.clone(),
            player_identity: clean_identity,
            title: clean_title,
            artist: clean_artist,
            playing: track.status == MprisPlaybackStatus::Playing,
        })
    }

    /// Return the display title, falling back cleanly to a single-language placeholder.
    pub fn display_title(&self, locale: UiLocale) -> String {
        if self.title.is_empty() {
            tr(locale, "未知曲目", "Untitled Track").to_string()
        } else {
            self.title.clone()
        }
    }

    /// Return the secondary subtitle line (artist, falling back to player identity or playback state).
    pub fn display_subtitle(&self, locale: UiLocale) -> String {
        if !self.artist.is_empty() {
            self.artist.clone()
        } else if !self.player_identity.is_empty() {
            self.player_identity.clone()
        } else if self.playing {
            tr(locale, "正在播放", "Playing").to_string()
        } else {
            tr(locale, "已暂停", "Paused").to_string()
        }
    }

    /// Return a pure single-language playback state label for accessibility/status copy checks.
    pub fn playback_state_label(&self, locale: UiLocale) -> &'static str {
        if self.playing {
            tr(locale, "正在播放", "Playing")
        } else {
            tr(locale, "已暂停", "Paused")
        }
    }
}

/// Returns `true` for invisible Unicode format/Bidi controls (`U+061C`, `U+200B..=U+200F`,
/// `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) capable of spoofing displayed
/// metadata. Strips `U+200D` (ZWJ) for full workspace-canonical parity; no caller/test relies on
/// preserving emoji ZWJ sequences.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Strip invisible Unicode format/Bidi codepoints and control characters, collapse whitespace,
/// and truncate to `max_chars` with `"…"`.
pub fn sanitize_and_truncate(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .filter(|&c| !is_bidi_format_char(c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let total = cleaned.chars().count();
    if total <= max_chars {
        return cleaned;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = cleaned.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Parse an env-style boolean toggle (`"1"`, `"true"`, `"yes"`, `"on"` -> `true`;
/// `"0"`, `"false"`, `"no"`, `"off"` -> `false`).
pub fn parse_env_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Resolve whether lockscreen media info should be hidden given an optional config preference
/// and the `NIRIDESK_LOCK_HIDE_MEDIA` environment variable (env takes precedence when set).
pub fn resolve_hide_media_setting(config_hide_media: Option<bool>, env_value: Option<&str>) -> bool {
    if let Some(raw) = env_value
        && let Some(parsed) = parse_env_bool(raw)
    {
        return parsed;
    }
    config_hide_media.unwrap_or(false)
}

/// Check the live `NIRIDESK_LOCK_HIDE_MEDIA` environment variable combined with config toggle.
pub fn is_media_hidden_from_env(config_hide_media: bool) -> bool {
    let env_val = env::var(ENV_HIDE_MEDIA).ok();
    resolve_hide_media_setting(Some(config_hide_media), env_val.as_deref())
}

/// Interactive transport actions exposed on the lockscreen Now-Playing pill & media keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControlAction {
    Previous,
    PlayPause,
    Next,
}

impl MediaControlAction {
    /// Convert into the workspace-canonical `niridesk_ipc::MediaCommand`.
    pub const fn to_media_command(self) -> MediaCommand {
        match self {
            Self::Previous => MediaCommand::Previous,
            Self::PlayPause => MediaCommand::PlayPause,
            Self::Next => MediaCommand::Next,
        }
    }
}

/// Axis-aligned bounding box in physical framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl HitRect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Return `true` when point `(px, py)` lies inside `[x, x + w] × [y, y + h]`.
    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }
}

/// Exact physical-pixel hit boxes for the three media transport controls inside the frosted pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaHitTargets {
    pub card: HitRect,
    pub previous: HitRect,
    pub play_pause: HitRect,
    pub next: HitRect,
}

impl MediaHitTargets {
    /// Resolve which media button (if any) contains physical point `(px, py)`.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<MediaControlAction> {
        if self.previous.contains(px, py) {
            Some(MediaControlAction::Previous)
        } else if self.play_pause.contains(px, py) {
            Some(MediaControlAction::PlayPause)
        } else if self.next.contains(px, py) {
            Some(MediaControlAction::Next)
        } else {
            None
        }
    }
}
