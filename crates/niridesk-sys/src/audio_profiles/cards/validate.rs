//! Strict identifier validation and argument construction for PipeWire/PulseAudio card and
//! profile names.
//!
//! Rejects empty/untrimmed input, oversized identifiers, leading `-` flag injection, `.`/`..`,
//! path separators, control bytes, and shell metacharacters. Does NOT invoke `pactl` or `libpulse`
//! ([`super::probe`]).

use crate::audio::AudioError;

/// Validate a PipeWire/PulseAudio card name (`alsa_card.*`, `bluez_card.*`, etc.).
///
/// Rejects empty strings, leading `-` (CLI flag injection), whitespace, NUL/control bytes,
/// path separators, and shell metacharacters.
pub fn validate_card_name(name: &str) -> Result<&str, AudioError> {
    validate_pactl_identifier(name, "card name")
}

/// Validate a PipeWire/PulseAudio card profile token (`a2dp-sink-ldac`, `output:hdmi-stereo`, etc.).
pub fn validate_profile_name(name: &str) -> Result<&str, AudioError> {
    validate_pactl_identifier(name, "profile name")
}

pub(super) fn validate_pactl_identifier<'a>(raw: &'a str, field: &str) -> Result<&'a str, AudioError> {
    if raw.is_empty() || raw != raw.trim() {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: empty or untrimmed identifier"
        )));
    }
    if raw.len() > 256 {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: exceeds 256 bytes"
        )));
    }
    if raw.starts_with('-') {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: cannot start with '-'"
        )));
    }
    if matches!(raw, "." | "..") {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: cannot be '.' or '..'"
        )));
    }
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '+' | '-'))
    {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: contains disallowed characters"
        )));
    }
    Ok(raw)
}

/// Construct validated arguments for `pactl set-card-profile <card> <profile>`.
pub fn build_set_card_profile_args(
    card_name: &str,
    profile_name: &str,
) -> Result<[String; 3], AudioError> {
    let card = validate_card_name(card_name)?;
    let profile = validate_profile_name(profile_name)?;
    Ok([
        "set-card-profile".to_string(),
        card.to_string(),
        profile.to_string(),
    ])
}
