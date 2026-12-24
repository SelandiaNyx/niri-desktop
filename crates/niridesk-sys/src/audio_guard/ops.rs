//! Bounded subprocess probes, symlink-safe drop-in removal, and PipeWire reload orchestration.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::parse_render::{
    parse_pw_dump_high_rate_usb_sinks, parse_pw_top_xrun_errors,
    render_pipewire_pulse_wine_guard_conf, render_wireplumber_usb_guard_conf,
};
use super::{
    AudioGuardApplyOutcome, AudioGuardStatus, PIPEWIRE_PULSE_WINE_GUARD_REL,
    UsbAudioSinkGuardInfo, WIREPLUMBER_USB_GUARD_REL, xdg_config_home,
};
use crate::system_ops::SystemOpsError;

const MAX_PW_DUMP_BYTES: usize = 8 * 1024 * 1024;
const MAX_PW_TEXT_BYTES: usize = 512 * 1024;

fn atomic_write_conf(path: &Path, content: &str) -> Result<(), SystemOpsError> {
    crate::fs_safe::atomic_write_bytes_strict(path, content.as_bytes(), 0o644, true)?;
    Ok(())
}

/// Remove `path` only if it is a regular non-symlink file; refuse symlinks and special files.
fn remove_non_symlink_file_if_exists(path: &Path) -> Result<(), SystemOpsError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(SystemOpsError::Io(err)),
    };
    if meta.file_type().is_symlink() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to remove symlinked audio guard config: {}",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to remove non-regular audio guard path: {}",
            path.display()
        )));
    }
    fs::remove_file(path)?;
    Ok(())
}

async fn run_cmd_stdout_bounded(
    program: &str,
    args: &[&str],
    timeout_secs: u64,
    max_bytes: usize,
) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;

    let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
        let _ = stdout
            .take(max_bytes as u64)
            .read_to_end(&mut buf)
            .await;
        let status = child.wait().await.ok()?;
        Some((status, buf))
    })
    .await;

    let Ok(Some((status, buf))) = res else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return None;
    };
    if !status.success() && buf.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Read-only probe of current PipeWire high-rate USB sinks, XRUN counters, and NiriDesk guard files.
pub async fn probe_audio_xrun_guard_status() -> AudioGuardStatus {
    let xdg = xdg_config_home();
    let wp_path = xdg.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = xdg.join(PIPEWIRE_PULSE_WINE_GUARD_REL);

    let (dump_opt, top_opt) = tokio::join!(
        run_cmd_stdout_bounded("pw-dump", &[], 3, MAX_PW_DUMP_BYTES),
        run_cmd_stdout_bounded("pw-top", &["-b", "-n", "2"], 3, MAX_PW_TEXT_BYTES),
    );

    let mut sinks = dump_opt
        .as_deref()
        .map(parse_pw_dump_high_rate_usb_sinks)
        .unwrap_or_default();

    let xruns = top_opt
        .as_deref()
        .map(parse_pw_top_xrun_errors)
        .unwrap_or_default();

    let mut total_usb_xruns = 0_u64;
    for sink in &mut sinks {
        if let Some(&err_cnt) = xruns.get(&sink.node_name) {
            sink.xrun_errors = err_cnt;
            total_usb_xruns = total_usb_xruns.saturating_add(err_cnt);
        }
    }

    AudioGuardStatus {
        wireplumber_guard_installed: wp_path.is_file(),
        pulse_wine_guard_installed: pulse_path.is_file(),
        wireplumber_conf_path: wp_path,
        pipewire_pulse_conf_path: pulse_path,
        high_rate_usb_sinks: sinks,
        total_usb_xruns,
    }
}

/// Pure filesystem writer/remover for isolated testing and production execution.
pub fn write_audio_xrun_guard_files_in(
    enable: bool,
    xdg_config_dir: &Path,
    high_rate_sinks: &[UsbAudioSinkGuardInfo],
) -> Result<(bool, bool), SystemOpsError> {
    let wp_path = xdg_config_dir.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = xdg_config_dir.join(PIPEWIRE_PULSE_WINE_GUARD_REL);

    if !enable {
        remove_non_symlink_file_if_exists(&wp_path)?;
        remove_non_symlink_file_if_exists(&pulse_path)?;
        return Ok((false, false));
    }

    let wp_written = if high_rate_sinks.is_empty() {
        remove_non_symlink_file_if_exists(&wp_path)?;
        false
    } else {
        let wp_conf = render_wireplumber_usb_guard_conf(high_rate_sinks);
        atomic_write_conf(&wp_path, &wp_conf)?;
        true
    };

    let pulse_conf = render_pipewire_pulse_wine_guard_conf();
    atomic_write_conf(&pulse_path, &pulse_conf)?;
    Ok((wp_written, true))
}

/// Enable or disable the universal high-rate USB & Wine/Proton audio XRUN guard,
/// lifting any fragile `force-quantum = 256` lock to `512` and reloading user PipeWire/WirePlumber.
pub async fn apply_audio_xrun_guard(enable: bool) -> Result<AudioGuardApplyOutcome, SystemOpsError> {
    let status = probe_audio_xrun_guard_status().await;
    let xdg = xdg_config_home();
    let sinks = status.high_rate_usb_sinks.clone();

    let (wp_written, pulse_written) = tokio::task::spawn_blocking(move || {
        write_audio_xrun_guard_files_in(enable, &xdg, &sinks)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    // If enabling and PipeWire is currently force-locked at fragile 256, raise to safe 512.
    let mut quantum_adjusted_from_256 = false;
    if enable
        && let Some(meta) =
            run_cmd_stdout_bounded("pw-metadata", &["-n", "settings"], 3, MAX_PW_TEXT_BYTES).await
        && meta.contains("key:'clock.force-quantum' value:'256'")
    {
        let ok = tokio::time::timeout(
            Duration::from_secs(3),
            Command::new("pw-metadata")
                .args(["-n", "settings", "0", "clock.force-quantum", "512"])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|s| s.success());
        quantum_adjusted_from_256 = ok;
    }

    // Reload WirePlumber & PipeWire-Pulse cleanly in user session (never requires root).
    let services_restarted = tokio::time::timeout(
        Duration::from_secs(8),
        Command::new("systemctl")
            .args([
                "--user",
                "restart",
                "wireplumber.service",
                "pipewire-pulse.service",
            ])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|s| s.success());

    Ok(AudioGuardApplyOutcome {
        enabled: enable,
        targeted_usb_sinks: if enable {
            status.high_rate_usb_sinks.len()
        } else {
            0
        },
        wireplumber_conf_written: wp_written,
        pipewire_pulse_conf_written: pulse_written,
        quantum_adjusted_from_256,
        services_restarted,
    })
}
