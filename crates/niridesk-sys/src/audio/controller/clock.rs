//! PipeWire `pw-metadata` runtime clock helpers and `pactl` event-facility filtering.
//!
//! - **What this file owns**:
//!   - [`is_relevant_pactl_event`]: filters event lines to state-bearing audio facilities.
//!   - [`query_pipewire_clock_settings`] & [`parse_pw_metadata_settings`]: reads `clock.quantum`,
//!     `clock.force-quantum`, `clock.rate`, and `clock.force-rate` from `pw-metadata -n settings 0`.
//!   - `run_pw_metadata_set`: bounded `4 s` `pw-metadata` writer used by `mixer.rs`.
//! - **Explicitly does NOT own**: `AudioController` state (`mod.rs`), `libpulse` mixer operations
//!   (`mixer.rs`), or persistent WirePlumber/PipeWire drop-in configs (`audio_guard.rs`).
//! - **Safety & degradation invariants**:
//!   - Every `pw-metadata` subprocess runs via `crate::cmd_env::sanitized_tokio_command`
//!     (`SessionEnvScope::UserBus`) and `crate::polkit::run_command_output_bounded_async`
//!     with `LC_ALL=C`, `Stdio::null()` stdin, `kill_on_drop(true)`, a `256 KiB` output cap,
//!     and a `4 s` timeout.
//!   - Failed queries degrade silently to `PipeWireClockSettings::default()`; forced values of `0`
//!     normalize to `None` (PipeWire's "automatic / unforced" sentinel).

use std::collections::HashMap;
use std::time::Duration;

use crate::audio::{AudioError, PipeWireClockSettings};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};

const PW_METADATA_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_PW_METADATA_OUTPUT_BYTES: usize = 256 * 1024;

/// Return `true` only for state-bearing audio topology events (`sink`, `source`, `sink-input`, `server`, `card`).
pub fn is_relevant_pactl_event(line: &str) -> bool {
    let Some((_, on_part)) = line.split_once(" on ") else {
        return false;
    };
    let facility = on_part.split_whitespace().next().unwrap_or("");
    matches!(
        facility,
        "sink" | "source" | "sink-input" | "server" | "card"
    )
}

/// Read PipeWire runtime clock settings via `pw-metadata -n settings 0`.
pub async fn query_pipewire_clock_settings() -> PipeWireClockSettings {
    let Ok(mut cmd) = sanitized_tokio_command("pw-metadata", SessionEnvScope::UserBus) else {
        return PipeWireClockSettings::default();
    };
    cmd.args(["-n", "settings", "0"]);
    let Ok(output) = run_command_output_bounded_async(
        cmd,
        PW_METADATA_TIMEOUT,
        MAX_PW_METADATA_OUTPUT_BYTES,
        "pw-metadata -n settings 0",
    )
    .await
    else {
        return PipeWireClockSettings::default();
    };
    if !output.status.success() {
        return PipeWireClockSettings::default();
    }
    parse_pw_metadata_settings(&String::from_utf8_lossy(&output.stdout))
}

/// Parse `pw-metadata -n settings 0` stdout into [`PipeWireClockSettings`].
/// Values of `0` for `clock.force-quantum` and `clock.force-rate` normalize to `None`.
pub fn parse_pw_metadata_settings(stdout: &str) -> PipeWireClockSettings {
    let mut map: HashMap<String, u32> = HashMap::new();
    for line in stdout.lines() {
        let Some(k_start) = line.find("key:'") else {
            continue;
        };
        let after_k = &line[k_start + 5..];
        let Some(k_end) = after_k.find('\'') else {
            continue;
        };
        let key = &after_k[..k_end];

        let Some(v_start) = after_k.find("value:'") else {
            continue;
        };
        let after_v = &after_k[v_start + 7..];
        let Some(v_end) = after_v.find('\'') else {
            continue;
        };
        if let Ok(num) = after_v[..v_end].trim().parse::<u32>() {
            map.insert(key.to_string(), num);
        }
    }

    PipeWireClockSettings {
        quantum: map.get("clock.quantum").copied(),
        force_quantum: map.get("clock.force-quantum").copied().filter(|&v| v > 0),
        rate: map.get("clock.rate").copied(),
        force_rate: map.get("clock.force-rate").copied().filter(|&v| v > 0),
    }
}

pub(super) async fn run_pw_metadata_set(key: &str, value: &str) -> Result<(), AudioError> {
    let mut cmd = sanitized_tokio_command("pw-metadata", SessionEnvScope::UserBus)
        .map_err(AudioError::Io)?;
    cmd.args(["-n", "settings", "0", key, value]);
    let output = run_command_output_bounded_async(
        cmd,
        PW_METADATA_TIMEOUT,
        MAX_PW_METADATA_OUTPUT_BYTES,
        "pw-metadata",
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut { .. } => AudioError::CommandFailed("pw-metadata timed out".into()),
        PkexecError::Io(io_err) => AudioError::Io(io_err),
        other => AudioError::CommandFailed(format!("pw-metadata {key}={value} failed: {other}")),
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AudioError::CommandFailed(format!(
            "pw-metadata {key}={value} failed: {stderr}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pw_metadata_settings_normalizes_zero_forces_and_skips_malformed_lines() {
        let raw = "\
Found \"settings\" metadata 32
update: id:0 key:'clock.rate' value:' 96000 ' type:''
update: id:0 key:'clock.quantum' value:'512' type:''
update: id:0 key:'clock.force-quantum' value:'0' type:''
update: id:0 key:'clock.force-rate' value:'0' type:''
update: id:0 key:'clock.quantum' value:'not-a-number' type:''
update: id:0 key:'unterminated value:'128'
update: id:0 key:'missing-value'
";
        let parsed = parse_pw_metadata_settings(raw);
        assert_eq!(parsed.rate, Some(96_000));
        assert_eq!(parsed.quantum, Some(512));
        assert_eq!(parsed.force_quantum, None);
        assert_eq!(parsed.force_rate, None);

        assert_eq!(parse_pw_metadata_settings(""), PipeWireClockSettings::default());
    }

    #[test]
    fn is_relevant_pactl_event_rejects_malformed_and_unrelated_facilities() {
        assert!(is_relevant_pactl_event("Event 'change' on card #7"));
        assert!(!is_relevant_pactl_event(""));
        assert!(!is_relevant_pactl_event("no separator here"));
        assert!(!is_relevant_pactl_event("Event 'new' on "));
        assert!(!is_relevant_pactl_event("Event 'new' on module #3"));
        assert!(!is_relevant_pactl_event("Event 'new' on sink-input-extra #9"));
    }
}
