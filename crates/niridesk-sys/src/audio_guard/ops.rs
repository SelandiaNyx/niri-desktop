//! Passive file status and bounded, opt-in measurements of running PipeWire.
//! No shell, service management, clock changes, or writes. A socket alone
//! is not proof a server is running (it may belong to a socket activator).

use super::{AudioGuardStatus, AudioTarget, observation::Observation, xdg_config_home};
use crate::{
    audio::endpoint::PipeWireServer,
    fs_safe::{effective_uid, transaction::Directory},
    polkit::run_command_output_bounded_async,
    system_ops::SystemOpsError,
};
use std::{path::Path, time::Duration};

async fn query(
    server: &PipeWireServer,
    tool: &'static str,
    args: &[&str],
    limit: usize,
) -> Result<String, SystemOpsError> {
    let failed = || SystemOpsError::CommandFailed("audio-unavailable".into());
    let mut command = server.diagnostic(tool).await.map_err(|_| failed())?;
    command.args(args);
    let output = run_command_output_bounded_async(command, Duration::from_secs(3), limit, tool)
        .await
        .map_err(|_| failed())?;
    if !output.status.success() || output.stdout.len() >= limit {
        return Err(failed());
    }
    String::from_utf8(output.stdout).map_err(|_| failed())
}

pub(super) async fn observe_usb() -> Result<Observation, SystemOpsError> {
    let unavailable = || SystemOpsError::CommandFailed("audio-unavailable".into());
    let server = PipeWireServer::current().await.map_err(|_| unavailable())?;
    let dump = query(&server, "pw-dump", &[], 8 * 1024 * 1024).await?;
    if server != PipeWireServer::current().await.map_err(|_| unavailable())? {
        return Err(unavailable());
    }
    tokio::task::spawn_blocking(move || Observation::parse(&dump, Some(server)))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| SystemOpsError::Validation("audio-inventory".into()))
}

pub(crate) fn read_owned(path: &Path) -> Option<String> {
    let dir = Directory::open(path.parent()?, effective_uid()).ok()?;
    let file = dir.read(path.file_name()?, 256 * 1024).ok()??;
    String::from_utf8(file.data).ok()
}

fn files_at(root: &Path) -> AudioGuardStatus {
    let wp = root.join(AudioTarget::Usb.relative());
    let pulse = root.join(AudioTarget::Pulse.relative());
    AudioGuardStatus {
        wireplumber_guard_installed: AudioTarget::Usb
            .classify(read_owned(&wp).as_deref())
            .enabled(),
        pulse_wine_guard_installed: AudioTarget::Pulse
            .classify(read_owned(&pulse).as_deref())
            .enabled(),
        wireplumber_conf_path: wp,
        pipewire_pulse_conf_path: pulse,
        high_rate_usb_sinks: Vec::new(),
        total_usb_xruns: None,
    }
}

/// Reading a tile never starts a sound server or even spawns a CLI.
pub async fn probe_audio_guard_files() -> AudioGuardStatus {
    tokio::task::spawn_blocking(|| files_at(&xdg_config_home()))
        .await
        .unwrap_or_default()
}

/// Invoked only for an explicit health audit. Do not offer edits on a failed
/// inventory. XRUN counters are optional telemetry, not a reason to write.
pub async fn probe_audio_xrun_guard_status() -> AudioGuardStatus {
    let mut status = probe_audio_guard_files().await;
    let Ok(mut first) = observe_usb().await else {
        return status;
    };
    // pw-top exposes a numeric id but no serial. Take an independent
    // inventory after sampling to catch unplug/replug in the same slot.
    if !first.sinks.is_empty()
        && let Some(server) = first.server.as_ref()
        && let Ok(top) = query(server, "pw-top", &["-b", "-n", "2"], 512 * 1024).await
    {
        let Ok(now) = observe_usb().await else {
            return status;
        };
        if now != first {
            status.high_rate_usb_sinks = now.sinks;
            return status;
        }
        status.total_usb_xruns = first.measure(&top);
    }
    status.high_rate_usb_sinks = first.sinks;
    status
}
