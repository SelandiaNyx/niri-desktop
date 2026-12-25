//! Timeout-bounded async wrappers around native `libpulse` card enumeration/profile switching
//! (`crate::audio::pulse_ops`) and shared `PATH` executable lookup for `audio_profiles`.
//!
//! Does NOT contain raw `unsafe` `libpulse` FFI definitions (`crate::audio::pulse_ffi` /
//! `crate::audio::pulse_ops`), nor `pactl` JSON parsing ([`super::parse`]).

use std::env;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use crate::audio::AudioError;

use super::types::{AudioCardInfo, AudioCardsProbe};
use super::validate::build_set_card_profile_args;

const PACTL_QUERY_TIMEOUT_SECS: u64 = 4;
const PACTL_SET_TIMEOUT_SECS: u64 = 5;

pub(in crate::audio_profiles) fn command_exists_in_path(
    bin: &str,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return None;
    }
    let pv = path_var?;
    for dir in env::split_paths(pv) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(bin);
        if candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        {
            return Some(candidate);
        }
    }
    None
}

/// Probe PipeWire/PulseAudio audio cards directly via native `libpulse` FFI (zero `pactl` spawns),
/// degrading cleanly when the audio daemon is offline.
pub async fn probe_audio_cards_status() -> AudioCardsProbe {
    let res = tokio::time::timeout(
        Duration::from_secs(PACTL_QUERY_TIMEOUT_SECS),
        tokio::task::spawn_blocking(crate::audio::pulse_ops::list_audio_cards),
    )
    .await;

    match res {
        Ok(Ok(Ok(cards))) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: true,
            cards,
            error: None,
        },
        Ok(Ok(Err(err))) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some(err.to_string()),
        },
        Ok(Err(err)) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some(err.to_string()),
        },
        Err(_) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some("libpulse card probe timed out".to_string()),
        },
    }
}

/// Convenience wrapper returning only discovered audio cards (`Vec::new()` when offline).
pub async fn probe_audio_cards() -> Vec<AudioCardInfo> {
    probe_audio_cards_status().await.cards
}

/// Switch a PipeWire/PulseAudio card's active profile directly via native `libpulse` FFI
/// after validating both identifiers against malformed characters.
pub async fn set_card_profile(card_name: &str, profile_name: &str) -> Result<(), AudioError> {
    let _ = build_set_card_profile_args(card_name, profile_name)?;
    let card_owned = card_name.to_string();
    let prof_owned = profile_name.to_string();
    tokio::time::timeout(
        Duration::from_secs(PACTL_SET_TIMEOUT_SECS),
        tokio::task::spawn_blocking(move || {
            crate::audio::pulse_ops::set_card_profile(&card_owned, &prof_owned)
        }),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("libpulse set-card-profile timed out".to_string()))?
    .map_err(|e| AudioError::CommandFailed(e.to_string()))?
}
