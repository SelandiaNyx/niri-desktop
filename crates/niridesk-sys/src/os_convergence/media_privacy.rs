//! Zero-subprocess microphone & camera privacy shield and persistent `uvcvideo` block guard.
//!
//! - **What this file owns**:
//!   - [`scan_v4l2_cameras_in`]: `/sys/class/video4linux/video*/name` enumeration.
//!   - [`scan_camera_holders_in`]: bounded `/proc/<pid>/fd` scan matching `/dev/video[0-9]+`.
//!   - [`scan_alsa_capture_in`]: zero-subprocess `/proc/asound/card*/pcm*c/sub*/status` reader.
//!   - [`probe_media_privacy_snapshot`] combining camera, mic capture, default mute, and block state.
//!   - [`render_camera_block_conf`] & [`set_camera_privacy_shield_via_polkit`] managing isolated
//!     `/etc/modprobe.d/98-niridesk-camera-block.conf`.
//! - **Explicitly does NOT own**: Audio mixer volume/profiles (`audio/`, `audio_profiles.rs`) or
//!   screencast layer rules (`niri/conf/layer-rules.kdl`).
//! - **Safety & isolation invariants**: Never touches `99-niridesk-blacklist.conf`; skips `EACCES`
//!   processes and caps FD scanning at `512` entries per PID; degrades cleanly without cameras/ALSA.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::audio::AudioController;
use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::firmware_usb_trust::sanitize_single_line;
use super::{backup_existing_file, map_pkexec_err};

/// Isolated modprobe drop-in disabling USB UVC cameras on demand.
pub const CAMERA_BLOCK_MODPROBE_PATH: &str = "/etc/modprobe.d/98-niridesk-camera-block.conf";
const MAX_FDS_PER_PID: usize = 512;
const MAX_V4L2_CAMERAS: usize = 64;
const MAX_MEDIA_HOLDERS: usize = 128;
const AUDIO_QUERY_TIMEOUT: Duration = Duration::from_millis(800);

const CAMERA_SHIELD_PKEXEC_SCRIPT: &str = "\
if [ -n \"$1\" ]; then \
  install -D -m 0644 -- \"$1\" \"$2\"; \
  modprobe -r uvcvideo || true; \
else \
  rm -f -- \"$2\"; \
  modprobe uvcvideo || true; \
fi";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaPrivacyKind {
    Microphone,
    Camera,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveMediaHolder {
    pub pid: u32,
    pub comm: String,
    pub resource: String,
    pub kind: MediaPrivacyKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPrivacySnapshot {
    pub cameras: Vec<String>,
    pub active_camera_holders: Vec<ActiveMediaHolder>,
    pub active_mic_streams: Vec<ActiveMediaHolder>,
    pub default_mic_muted: bool,
    pub uvcvideo_loaded: bool,
    pub camera_blocked_persistent: bool,
}

/// Enumerate V4L2 camera device names under `sys_v4l2` (e.g. `/sys/class/video4linux`).
pub fn scan_v4l2_cameras_in(sys_v4l2: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(sys_v4l2) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in rd.flatten() {
        if names.len() >= MAX_V4L2_CAMERAS {
            break;
        }
        let fname = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = fname.strip_prefix("video") else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let raw_name =
            crate::fs_safe::read_string_bounded_strict(&entry.path().join("name"), 16 * 1024, false)
                .unwrap_or_default();
        let name = sanitize_single_line(&raw_name, 128);
        let display = if name.is_empty() { fname } else { name };
        if !names.contains(&display) {
            names.push(display);
        }
    }
    names.sort();
    names
}

fn read_comm(proc_root: &Path, pid: u32) -> String {
    let raw = crate::fs_safe::read_string_bounded_strict(
        &proc_root.join(pid.to_string()).join("comm"),
        4 * 1024,
        false,
    )
    .unwrap_or_default();
    sanitize_single_line(&raw, 64)
}

fn is_video_device_path(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("/dev/video") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

/// Bounded zero-subprocess scan of `/proc/<pid>/fd` for open `/dev/videoN` camera devices.
pub fn scan_camera_holders_in(proc_root: &Path) -> Vec<ActiveMediaHolder> {
    let Ok(rd) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        if out.len() >= MAX_MEDIA_HOLDERS {
            break;
        }
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(fd_dir) else {
            continue;
        };
        for fd_entry in fds.flatten().take(MAX_FDS_PER_PID) {
            if out.len() >= MAX_MEDIA_HOLDERS {
                break;
            }
            let Ok(target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            let tstr = target.to_string_lossy().into_owned();
            if is_video_device_path(&tstr) {
                let comm = read_comm(proc_root, pid);
                let holder = ActiveMediaHolder {
                    pid,
                    comm: if comm.is_empty() { format!("pid-{pid}") } else { comm },
                    resource: tstr,
                    kind: MediaPrivacyKind::Camera,
                };
                if !out.iter().any(|h: &ActiveMediaHolder| h.pid == holder.pid && h.resource == holder.resource) {
                    out.push(holder);
                }
            }
        }
    }
    out.sort_by_key(|h| (h.pid, h.resource.clone()));
    out
}

/// Zero-subprocess scan of `/proc/asound/card*/pcm*c/sub*/status` for active capture streams.
pub fn scan_alsa_capture_in(proc_asound: &Path, proc_root: &Path) -> Vec<ActiveMediaHolder> {
    let Ok(cards) = fs::read_dir(proc_asound) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for card in cards.flatten() {
        if out.len() >= MAX_MEDIA_HOLDERS {
            break;
        }
        let cname = card.file_name().to_string_lossy().into_owned();
        if !cname
            .strip_prefix("card")
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(pcms) = fs::read_dir(card.path()) else {
            continue;
        };
        for pcm in pcms.flatten() {
            if out.len() >= MAX_MEDIA_HOLDERS {
                break;
            }
            let pname = pcm.file_name().to_string_lossy().into_owned();
            if !pname
                .strip_prefix("pcm")
                .and_then(|s| s.strip_suffix('c'))
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
            {
                continue;
            }
            let Ok(subs) = fs::read_dir(pcm.path()) else {
                continue;
            };
            for sub in subs.flatten() {
                if out.len() >= MAX_MEDIA_HOLDERS {
                    break;
                }
                let status_path = sub.path().join("status");
                let Ok(raw) =
                    crate::fs_safe::read_string_bounded_strict(&status_path, 64 * 1024, false)
                else {
                    continue;
                };
                if !raw.lines().any(|l| l.trim() == "state: RUNNING") {
                    continue;
                }
                let pid = raw
                    .lines()
                    .find_map(|l| {
                        l.trim()
                            .strip_prefix("owner_pid")
                            .and_then(|r| r.trim().strip_prefix(':'))
                            .and_then(|v| v.trim().parse::<u32>().ok())
                    })
                    .unwrap_or(0);
                let comm = if pid > 0 {
                    let c = read_comm(proc_root, pid);
                    if c.is_empty() { format!("pid-{pid}") } else { c }
                } else {
                    "alsa-capture".to_string()
                };
                out.push(ActiveMediaHolder {
                    pid,
                    comm,
                    resource: format!("{cname}/{pname}"),
                    kind: MediaPrivacyKind::Microphone,
                });
            }
        }
    }
    out.sort_by(|a, b| a.pid.cmp(&b.pid).then_with(|| a.resource.cmp(&b.resource)));
    out
}

fn is_module_loaded(proc_modules_path: &Path, module: &str) -> bool {
    crate::fs_safe::read_string_bounded_strict(proc_modules_path, 512 * 1024, false)
        .ok()
        .is_some_and(|raw| {
            raw.lines()
                .any(|l| l.split_whitespace().next() == Some(module))
        })
}

/// Collect live microphone/camera privacy snapshot without blocking GTK threads.
pub async fn probe_media_privacy_snapshot() -> MediaPrivacySnapshot {
    let sys_part = tokio::task::spawn_blocking(|| {
        let cameras = scan_v4l2_cameras_in(Path::new("/sys/class/video4linux"));
        let active_camera_holders = scan_camera_holders_in(Path::new("/proc"));
        let active_mic_streams = scan_alsa_capture_in(Path::new("/proc/asound"), Path::new("/proc"));
        let uvcvideo_loaded = is_module_loaded(Path::new("/proc/modules"), "uvcvideo");
        let camera_blocked_persistent = Path::new(CAMERA_BLOCK_MODPROBE_PATH).is_file();
        (cameras, active_camera_holders, active_mic_streams, uvcvideo_loaded, camera_blocked_persistent)
    })
    .await
    .unwrap_or_default();

    let audio = AudioController::new(false);
    let default_mic_muted = tokio::time::timeout(AUDIO_QUERY_TIMEOUT, audio.refresh_snapshot())
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|s| s.active_source().map(|src| src.muted))
        .unwrap_or(false);

    MediaPrivacySnapshot {
        cameras: sys_part.0,
        active_camera_holders: sys_part.1,
        active_mic_streams: sys_part.2,
        default_mic_muted,
        uvcvideo_loaded: sys_part.3,
        camera_blocked_persistent: sys_part.4,
    }
}

/// Canonical content for `/etc/modprobe.d/98-niridesk-camera-block.conf`.
pub fn render_camera_block_conf() -> &'static str {
    "# Managed by NiriDesk Studio Domain 4 — Camera Privacy Shield\nblacklist uvcvideo\ninstall uvcvideo /bin/false\n"
}

/// Persist and apply the global USB camera (`uvcvideo`) privacy shield via a single Polkit prompt.
pub fn set_camera_privacy_shield_via_polkit(block: bool) -> Result<(), SystemOpsError> {
    let path = Path::new(CAMERA_BLOCK_MODPROBE_PATH);
    let mut staged_path: Option<std::path::PathBuf> = None;
    let stage_arg = if block {
        backup_existing_file("camera-block-modprobe", path);
        let stage_dir = crate::fs_safe::private_runtime_or_temp_dir("os-conv-stage")?;
        let sf = stage_dir.join(format!("stage-{}-camera-block.conf", std::process::id()));
        crate::fs_safe::atomic_write_bytes_strict(
            &sf,
            render_camera_block_conf().as_bytes(),
            0o600,
            true,
        )?;
        let s = sf.to_string_lossy().into_owned();
        staged_path = Some(sf);
        s
    } else {
        if path.exists() {
            backup_existing_file("camera-block-modprobe", path);
        }
        String::new()
    };

    let args = vec![
        "sh".to_string(),
        "-euc".to_string(),
        CAMERA_SHIELD_PKEXEC_SCRIPT.to_string(),
        "niridesk-camera-shield".to_string(),
        stage_arg,
        CAMERA_BLOCK_MODPROBE_PATH.to_string(),
    ];
    let res = run_pkexec_sync(&args, Duration::from_secs(20), "camera privacy shield");
    if let Some(sf) = staged_path {
        let _ = fs::remove_file(sf);
    }
    let out = res.map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "camera privacy shield failed: {stderr}"
        )));
    }
    Ok(())
}
