//! Bounded subprocess probes, symlink-safe drop-in removal, and PipeWire reload orchestration.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::parse_render::{
    parse_pw_dump_high_rate_usb_sinks, parse_pw_top_xrun_errors,
    render_pipewire_pulse_wine_guard_conf, render_wireplumber_usb_guard_conf,
};
use super::{
    AudioGuardApplyOutcome, AudioGuardStatus, PIPEWIRE_PULSE_WINE_GUARD_REL,
    UsbAudioSinkGuardInfo, WIREPLUMBER_USB_GUARD_REL, xdg_config_home,
};
use crate::fs_safe::{effective_uid, lookup_effective_user_passwd};
use crate::polkit::{SANITIZED_PKEXEC_PATH, read_async_stream_bounded};
use crate::system_ops::SystemOpsError;

const MAX_PW_DUMP_BYTES: usize = 8 * 1024 * 1024;
const MAX_PW_TEXT_BYTES: usize = 512 * 1024;
const REAP_GRACE_TIMEOUT: Duration = Duration::from_millis(200);

fn is_safe_abs_path(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    bytes.starts_with(b"/")
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_dbus_addr(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().all(u8::is_ascii_whitespace)
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
}

fn resolve_bin_in_path_var(bin: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return None;
    }
    let path_var = path_var?;
    env::split_paths(path_var).find_map(|dir| {
        if dir.as_os_str().is_empty()
            || !dir.is_absolute()
            || dir.as_os_str().as_bytes().contains(&0)
            || dir
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

fn resolve_bin_in_path(bin: &str) -> Option<PathBuf> {
    resolve_bin_in_path_var(bin, env::var_os("PATH").as_deref())
}

fn validated_runtime_dir() -> Option<OsString> {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| is_safe_abs_path(v))
        .or_else(|| {
            let cand = format!("/run/user/{}", effective_uid());
            Path::new(&cand).is_dir().then_some(OsString::from(cand))
        })
}

fn validated_home_dir() -> Option<OsString> {
    env::var_os("HOME")
        .filter(|v| is_safe_abs_path(v))
        .or_else(|| {
            lookup_effective_user_passwd()
                .ok()
                .map(|info| info.home_dir.into_os_string())
                .filter(|v| is_safe_abs_path(v))
        })
}

fn validated_dbus_addr() -> Option<OsString> {
    env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_dbus_addr(v))
}

fn build_sanitized_session_cmd_with(
    bin: &Path,
    args: &[&str],
    xdg_runtime_dir: Option<&OsStr>,
    dbus_addr: Option<&OsStr>,
    home_dir: Option<&OsStr>,
) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Some(dir) = xdg_runtime_dir.filter(|v| is_safe_abs_path(v)) {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    if let Some(addr) = dbus_addr.filter(|v| is_safe_dbus_addr(v)) {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
    }
    if let Some(home) = home_dir.filter(|v| is_safe_abs_path(v)) {
        cmd.env("HOME", home);
    }
    cmd
}

fn build_sanitized_session_cmd(
    program: &str,
    args: &[&str],
    include_dbus: bool,
    include_home: bool,
) -> Option<Command> {
    let bin = resolve_bin_in_path(program)?;
    let xdg_runtime_dir = validated_runtime_dir();
    let dbus_addr = include_dbus.then(validated_dbus_addr).flatten();
    let home_dir = include_home.then(validated_home_dir).flatten();
    Some(build_sanitized_session_cmd_with(
        &bin,
        args,
        xdg_runtime_dir.as_deref(),
        dbus_addr.as_deref(),
        home_dir.as_deref(),
    ))
}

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
    let mut cmd = build_sanitized_session_cmd(program, args, false, true)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;

    let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        let (buf, status_res) = tokio::join!(
            read_async_stream_bounded(stdout, max_bytes),
            child.wait(),
        );
        let status = status_res.ok()?;
        Some((status, buf))
    })
    .await;

    let Ok(Some((status, buf))) = res else {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(REAP_GRACE_TIMEOUT, child.wait()).await;
        return None;
    };
    if !status.success() && buf.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

async fn run_cmd_status_bounded(
    program: &str,
    args: &[&str],
    timeout_secs: u64,
    include_dbus: bool,
    include_home: bool,
) -> bool {
    let Some(mut cmd) = build_sanitized_session_cmd(program, args, include_dbus, include_home)
    else {
        return false;
    };
    let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    match tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(_)) => false,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(REAP_GRACE_TIMEOUT, child.wait()).await;
            false
        }
    }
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
        quantum_adjusted_from_256 = run_cmd_status_bounded(
            "pw-metadata",
            &["-n", "settings", "0", "clock.force-quantum", "512"],
            3,
            false,
            true,
        )
        .await;
    }

    // Reload WirePlumber & PipeWire-Pulse cleanly in user session (never requires root).
    let services_restarted = run_cmd_status_bounded(
        "systemctl",
        &[
            "--user",
            "restart",
            "wireplumber.service",
            "pipewire-pulse.service",
        ],
        8,
        true,
        false,
    )
    .await;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn session_cmd_sanitizes_env_and_rejects_unsafe_values() {
        let bin = Path::new("/usr/bin/systemctl");
        let cmd = build_sanitized_session_cmd_with(
            bin,
            &["--user", "restart", "wireplumber.service"],
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("unix:path=/run/user/1000/bus")),
            Some(OsStr::new("/home/alice/../bob")),
        );
        let envs: BTreeMap<_, _> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string)))
            .collect();
        assert_eq!(cmd.as_std().get_program(), bin.as_os_str());
        assert_eq!(
            envs.get(OsStr::new("PATH")).and_then(|v| v.as_deref()),
            Some(OsStr::new(SANITIZED_PKEXEC_PATH))
        );
        assert_eq!(
            envs.get(OsStr::new("LC_ALL")).and_then(|v| v.as_deref()),
            Some(OsStr::new("C"))
        );
        assert_eq!(
            envs.get(OsStr::new("NO_COLOR")).and_then(|v| v.as_deref()),
            Some(OsStr::new("1"))
        );
        assert_eq!(
            envs.get(OsStr::new("XDG_RUNTIME_DIR"))
                .and_then(|v| v.as_deref()),
            Some(OsStr::new("/run/user/1000"))
        );
        assert_eq!(
            envs.get(OsStr::new("DBUS_SESSION_BUS_ADDRESS"))
                .and_then(|v| v.as_deref()),
            Some(OsStr::new("unix:path=/run/user/1000/bus"))
        );
        assert!(!envs.contains_key(OsStr::new("HOME")));
        assert!(!envs.contains_key(OsStr::new("LD_PRELOAD")));
    }

    #[test]
    fn validators_and_bin_resolution_reject_traversal_and_controls() {
        assert!(!is_safe_abs_path(OsStr::new("relative/dir")));
        assert!(!is_safe_abs_path(OsStr::new("/run/../tmp")));
        assert!(!is_safe_abs_path(OsStr::new("/run/user/1000\nBAD")));
        assert!(!is_safe_dbus_addr(OsStr::new("   ")));
        assert!(!is_safe_dbus_addr(OsStr::new("unix:path=/tmp/a\0b")));
        assert_eq!(resolve_bin_in_path_var("", Some(OsStr::new("/usr/bin"))), None);
        assert_eq!(resolve_bin_in_path_var("a/b", Some(OsStr::new("/usr/bin"))), None);
        assert_eq!(resolve_bin_in_path_var("sh", Some(OsStr::new(":./bin:/usr/../bin"))), None);
        assert_eq!(resolve_bin_in_path_var("sh\0x", Some(OsStr::new("/usr/bin"))), None);
    }
}
