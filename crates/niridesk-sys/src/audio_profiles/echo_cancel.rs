//! PipeWire built-in WebRTC echo-cancel / noise-suppression drop-in guard
//! (`$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`) and read-only
//! `EasyEffects` detection.
//!
//! Does NOT own card enumeration or Bluetooth codec switching ([`super::cards`]).

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::audio::AudioError;
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};

use super::cards::command_exists_in_path;
use super::{
    NIRIDESK_ECHO_CANCEL_SINK_NAME, NIRIDESK_ECHO_CANCEL_SOURCE_NAME, PIPEWIRE_ECHO_CANCEL_REL,
};

const SYSTEMCTL_TIMEOUT_SECS: u64 = 8;

/// Options persisted inside `~/.config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelOptions {
    pub noise_suppression: bool,
    pub gain_control: bool,
    pub high_pass_filter: bool,
    pub voice_detection: bool,
    pub monitor_mode: bool,
}

impl Default for EchoCancelOptions {
    fn default() -> Self {
        Self {
            noise_suppression: true,
            gain_control: true,
            high_pass_filter: true,
            voice_detection: true,
            monitor_mode: true,
        }
    }
}

/// Read-only detection result for third-party `EasyEffects` (never spawns or modifies it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EasyEffectsStatus {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub flatpak_installed: bool,
    pub running: bool,
}

/// Complete read-only snapshot of PipeWire built-in echo cancellation & noise suppression state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelStatus {
    pub conf_installed: bool,
    pub conf_path: PathBuf,
    pub module_available: bool,
    pub webrtc_aec_available: bool,
    pub runtime_node_active: bool,
    pub options: EchoCancelOptions,
    pub easyeffects: EasyEffectsStatus,
}

impl EchoCancelStatus {
    pub fn is_supported(&self) -> bool {
        self.module_available && self.webrtc_aec_available
    }
}

/// Outcome returned after enabling, updating, or disabling `52-niridesk-echo-cancel.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelApplyOutcome {
    pub enabled: bool,
    pub conf_path: PathBuf,
    pub conf_written: bool,
    pub service_restarted: bool,
    pub restart_notice: Option<String>,
}

fn xdg_config_home() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

/// Return the default user drop-in path (`$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`).
pub fn default_echo_cancel_conf_path() -> PathBuf {
    xdg_config_home().join(PIPEWIRE_ECHO_CANCEL_REL)
}

/// Detect whether PipeWire's `libpipewire-module-echo-cancel.so` and `libspa-aec-webrtc.so`
/// exist on this `x86_64` Arch Linux (or multi-arch) host.
pub fn detect_pipewire_echo_cancel_modules() -> (bool, bool) {
    let pw_dirs = [
        Path::new("/usr/lib/pipewire-0.3"),
        Path::new("/usr/lib64/pipewire-0.3"),
        Path::new("/usr/local/lib/pipewire-0.3"),
        Path::new("/usr/lib/x86_64-linux-gnu/pipewire-0.3"),
    ];
    let aec_dirs = [
        Path::new("/usr/lib/spa-0.2/aec"),
        Path::new("/usr/lib64/spa-0.2/aec"),
        Path::new("/usr/local/lib/spa-0.2/aec"),
        Path::new("/usr/lib/x86_64-linux-gnu/spa-0.2/aec"),
    ];
    detect_pipewire_echo_cancel_modules_in(&pw_dirs, &aec_dirs)
}

/// Pure testable helper for detecting PipeWire echo-cancel and WebRTC SPA AEC shared libraries.
pub fn detect_pipewire_echo_cancel_modules_in(
    module_dirs: &[&Path],
    spa_aec_dirs: &[&Path],
) -> (bool, bool) {
    let mod_ok = module_dirs
        .iter()
        .any(|d| d.join("libpipewire-module-echo-cancel.so").is_file());
    let aec_ok = spa_aec_dirs
        .iter()
        .any(|d| d.join("libspa-aec-webrtc.so").is_file());
    (mod_ok, aec_ok)
}

/// Read-only detection of `EasyEffects` binary, Flatpak export, and live process status.
pub fn detect_easyeffects_status() -> EasyEffectsStatus {
    let path_var = env::var_os("PATH");
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        });
    let user_flatpak = data_home.map(|d| d.join("flatpak/exports/bin"));
    let sys_flatpak = Path::new("/var/lib/flatpak/exports/bin");
    let mut flatpak_dirs: Vec<&Path> = vec![sys_flatpak];
    if let Some(ref u) = user_flatpak {
        flatpak_dirs.push(u.as_path());
    }
    detect_easyeffects_status_in(path_var.as_deref(), &flatpak_dirs, Path::new("/proc"))
}

/// Pure testable read-only detector for `EasyEffects` installation & process presence.
pub fn detect_easyeffects_status_in(
    path_var: Option<&OsStr>,
    flatpak_bin_dirs: &[&Path],
    proc_root: &Path,
) -> EasyEffectsStatus {
    let binary_path = command_exists_in_path("easyeffects", path_var);
    let flatpak_installed = flatpak_bin_dirs.iter().any(|dir| {
        dir.join("com.github.wwmm.easyeffects")
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    });
    let installed = binary_path.is_some() || flatpak_installed;

    let mut running = false;
    if let Ok(entries) = fs::read_dir(proc_root) {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let comm_path = entry.path().join("comm");
            if let Ok(comm) = crate::fs_safe::read_string_bounded_strict(&comm_path, 4 * 1024, false)
                && comm.trim().eq_ignore_ascii_case("easyeffects")
            {
                running = true;
                break;
            }
        }
    }

    EasyEffectsStatus {
        installed,
        binary_path,
        flatpak_installed,
        running,
    }
}

/// Render an isolated PipeWire SPA-JSON drop-in configuring `libpipewire-module-echo-cancel`
/// with PipeWire's built-in `aec/libspa-aec-webrtc` plugin and `flags = [ ifexists nofail ]`.
///
/// NOTE: PipeWire >= 1.2 replaced legacy `aec.method = webrtc` with `library.name = aec/libspa-aec-webrtc`
/// (emitting a deprecation warning if `aec.method` is passed). Using `flags = [ ifexists nofail ]`
/// prevents PipeWire startup failure if optional AEC plugins are absent on minimal hosts.
pub fn render_echo_cancel_conf(opts: &EchoCancelOptions) -> String {
    format!(
        "# Managed by NiriDesk Studio — PipeWire Built-in Echo Cancellation & Noise Suppression\n\
         # Zero third-party daemon dependency: uses PipeWire libpipewire-module-echo-cancel + WebRTC AEC.\n\
         context.modules = [\n\
           {{\n\
             name = libpipewire-module-echo-cancel\n\
             flags = [ ifexists nofail ]\n\
             args = {{\n\
               library.name = aec/libspa-aec-webrtc\n\
               monitor.mode = {monitor_mode}\n\
               aec.args = {{\n\
                 webrtc.noise_suppression = {noise_suppression}\n\
                 webrtc.gain_control = {gain_control}\n\
                 webrtc.high_pass_filter = {high_pass_filter}\n\
                 webrtc.voice_detection = {voice_detection}\n\
               }}\n\
               capture.props = {{\n\
                 node.name = \"niridesk_echo_cancel_capture\"\n\
                 node.description = \"NiriDesk Echo-Cancel Capture\"\n\
                 node.passive = true\n\
               }}\n\
               source.props = {{\n\
                 node.name = \"{source_name}\"\n\
                 node.description = \"NiriDesk Noise-Suppressed Mic\"\n\
                 media.class = Audio/Source\n\
               }}\n\
               sink.props = {{\n\
                 node.name = \"{sink_name}\"\n\
                 node.description = \"NiriDesk Echo-Cancel Sink\"\n\
               }}\n\
               playback.props = {{\n\
                 node.name = \"niridesk_echo_cancel_playback\"\n\
                 node.description = \"NiriDesk Echo-Cancel Playback\"\n\
                 node.passive = true\n\
               }}\n\
             }}\n\
           }}\n\
         ]\n",
        monitor_mode = opts.monitor_mode,
        noise_suppression = opts.noise_suppression,
        gain_control = opts.gain_control,
        high_pass_filter = opts.high_pass_filter,
        voice_detection = opts.voice_detection,
        source_name = NIRIDESK_ECHO_CANCEL_SOURCE_NAME,
        sink_name = NIRIDESK_ECHO_CANCEL_SINK_NAME,
    )
}

fn extract_spa_bool(raw: &str, key: &str) -> Option<bool> {
    for line in raw.lines() {
        let code = line.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if let Some((lhs, rhs)) = code.split_once('=')
            && lhs.trim() == key
        {
            let val = rhs.trim().trim_end_matches(',').trim();
            if val == "true" {
                return Some(true);
            }
            if val == "false" {
                return Some(false);
            }
        }
    }
    None
}

/// Parse an existing `52-niridesk-echo-cancel.conf` back into [`EchoCancelOptions`].
pub fn parse_echo_cancel_conf(raw: &str) -> Option<EchoCancelOptions> {
    let has_module = raw.lines().any(|line| {
        line.split('#')
            .next()
            .unwrap_or("")
            .contains("libpipewire-module-echo-cancel")
    });
    if !has_module {
        return None;
    }
    let defaults = EchoCancelOptions::default();
    Some(EchoCancelOptions {
        noise_suppression: extract_spa_bool(raw, "webrtc.noise_suppression")
            .unwrap_or(defaults.noise_suppression),
        gain_control: extract_spa_bool(raw, "webrtc.gain_control")
            .unwrap_or(defaults.gain_control),
        high_pass_filter: extract_spa_bool(raw, "webrtc.high_pass_filter")
            .unwrap_or(defaults.high_pass_filter),
        voice_detection: extract_spa_bool(raw, "webrtc.voice_detection")
            .unwrap_or(defaults.voice_detection),
        monitor_mode: extract_spa_bool(raw, "monitor.mode").unwrap_or(defaults.monitor_mode),
    })
}

fn atomic_write_conf(path: &Path, content: &str) -> Result<(), AudioError> {
    crate::fs_safe::atomic_write_bytes_strict(path, content.as_bytes(), 0o644, true)?;
    Ok(())
}

/// Pure filesystem writer/remover for `52-niridesk-echo-cancel.conf` under `xdg_config_dir`.
pub fn write_echo_cancel_conf_in(
    enable: bool,
    xdg_config_dir: &Path,
    opts: &EchoCancelOptions,
) -> Result<bool, AudioError> {
    let conf_path = xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL);
    if !enable {
        match fs::symlink_metadata(&conf_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(AudioError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to remove symlinked echo-cancel drop-in",
                )));
            }
            Ok(meta) if meta.is_file() => fs::remove_file(&conf_path)?,
            Ok(_) => {
                return Err(AudioError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to remove non-regular echo-cancel drop-in",
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        return Ok(false);
    }
    let rendered = render_echo_cancel_conf(opts);
    atomic_write_conf(&conf_path, &rendered)?;
    Ok(true)
}

/// Pure testable probe of [`EchoCancelStatus`] in an isolated `xdg_config_dir`.
pub fn probe_echo_cancel_status_in(
    xdg_config_dir: &Path,
    runtime_node_active: bool,
    module_available: bool,
    webrtc_aec_available: bool,
    easyeffects: EasyEffectsStatus,
) -> EchoCancelStatus {
    let conf_path = xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL);
    let conf_installed = fs::symlink_metadata(&conf_path)
        .map(|m| m.is_file())
        .unwrap_or(false);
    let options = if conf_installed {
        crate::fs_safe::read_string_bounded_strict(&conf_path, 256 * 1024, true)
            .ok()
            .and_then(|txt| parse_echo_cancel_conf(&txt))
            .unwrap_or_default()
    } else {
        EchoCancelOptions::default()
    };

    EchoCancelStatus {
        conf_installed,
        conf_path,
        module_available,
        webrtc_aec_available,
        runtime_node_active,
        options,
        easyeffects,
    }
}

async fn check_runtime_echo_cancel_source_active() -> bool {
    tokio::time::timeout(
        Duration::from_secs(3),
        tokio::task::spawn_blocking(|| {
            crate::audio::pulse_ops::has_source_named(NIRIDESK_ECHO_CANCEL_SOURCE_NAME)
        }),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(false)
}

/// Read-only probe of PipeWire Echo-Cancel drop-in status, module presence, live virtual source,
/// and optional `EasyEffects` status.
pub async fn probe_echo_cancel_status() -> EchoCancelStatus {
    let xdg = xdg_config_home();
    let runtime_active_fut = check_runtime_echo_cancel_source_active();
    let fs_probe_fut = tokio::task::spawn_blocking(move || {
        let (mod_ok, aec_ok) = detect_pipewire_echo_cancel_modules();
        let easyeffects = detect_easyeffects_status();
        (xdg, mod_ok, aec_ok, easyeffects)
    });

    let (runtime_node_active, fs_res) = tokio::join!(runtime_active_fut, fs_probe_fut);
    let (xdg, mod_ok, aec_ok, easyeffects) = fs_res.unwrap_or_else(|_| {
        (
            xdg_config_home(),
            false,
            false,
            EasyEffectsStatus::default(),
        )
    });

    probe_echo_cancel_status_in(&xdg, runtime_node_active, mod_ok, aec_ok, easyeffects)
}

/// Atomically enable, reconfigure, or disable `52-niridesk-echo-cancel.conf` and gracefully run
/// `systemctl --user try-restart pipewire.service` (returning a clean notice if systemd user
/// session is unavailable).
pub async fn apply_echo_cancel_guard(
    enable: bool,
    opts: EchoCancelOptions,
) -> Result<EchoCancelApplyOutcome, AudioError> {
    let xdg = xdg_config_home();
    let conf_path = xdg.join(PIPEWIRE_ECHO_CANCEL_REL);

    let conf_written = tokio::task::spawn_blocking(move || {
        write_echo_cancel_conf_in(enable, &xdg, &opts)
    })
    .await
    .map_err(|e| AudioError::Io(std::io::Error::other(e.to_string())))??;

    let (service_restarted, restart_notice) =
        match sanitized_tokio_command("systemctl", SessionEnvScope::UserBus) {
            Err(err) => (false, Some(err.to_string())),
            Ok(mut cmd) => {
                cmd.args(["--user", "try-restart", "pipewire.service"]);
                match crate::polkit::run_command_output_bounded_async(
                    cmd,
                    Duration::from_secs(SYSTEMCTL_TIMEOUT_SECS),
                    1024 * 1024,
                    "systemctl --user try-restart pipewire.service",
                )
                .await
                {
                    Ok(out) if out.status.success() => (true, None),
                    Ok(out) => {
                        let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        (
                            false,
                            Some(if err_txt.is_empty() {
                                format!("systemctl exited with {}", out.status)
                            } else {
                                err_txt
                            }),
                        )
                    }
                    Err(crate::polkit::PkexecError::TimedOut { .. }) => (
                        false,
                        Some("systemctl --user try-restart pipewire.service timed out".to_string()),
                    ),
                    Err(crate::polkit::PkexecError::Io(err)) => (false, Some(err.to_string())),
                    Err(err) => (false, Some(err.to_string())),
                }
            }
        };

    Ok(EchoCancelApplyOutcome {
        enabled: enable,
        conf_path,
        conf_written,
        service_restarted,
        restart_notice,
    })
}
