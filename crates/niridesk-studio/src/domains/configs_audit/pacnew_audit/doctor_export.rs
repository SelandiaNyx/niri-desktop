//! Zero-PII diagnostic `.tar.gz` bundle export bridge from Studio (`"system-audit"`) to
//! `niridesk-ctl --json doctor --bundle <path>`.
//!
//! - **What this file owns**:
//!   - Default timestamped destination path (`default_doctor_bundle_path`).
//!   - Safe `.tar.gz` extension normalizer (`ensure_tar_gz_extension`).
//!   - Sibling / `PATH` resolver for `niridesk-ctl` (`resolve_niridesk_ctl_binary`).
//!   - Bounded, timed async runner (`export_doctor_bundle_via_ctl`) delegating to
//!     `niridesk_sys::polkit::run_command_output_bounded_async` (`kill_on_drop(true)`, bounded reap,
//!     and concurrent capped stream draining that prevents pipe deadlocks & premature `SIGPIPE`).
//!   - Strict JSON response parser (`parse_doctor_bundle_json`) and single-language copy helper
//!     (`format_doctor_bundle_success`).
//! - **Explicitly does NOT own**: PII redaction rules, DRM/sysfs probing, or `.tar.gz` creation
//!   (all delegated strictly to `niridesk-ctl doctor` so zero logic is duplicated).
//! - **Safety boundaries**: Zero shell invocation, zero `sudo`, strict absolute binary resolution
//!   (rejecting relative/`..`/control-char `PATH` entries), `env_clear()` with minimal validated
//!   session allowlist (`HOME`, `XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`,
//!   `WAYLAND_DISPLAY`, `NIRI_SOCKET`), `--opt=<path>` form immune to leading `-`, hard 20s timeout
//!   with explicit kill and bounded reap, and `512 KiB` stream cap.

use std::env;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_ipc::UiLocale;
use niridesk_sys::default_bundle_export_path;
use niridesk_sys::polkit::{PkexecError, run_command_output_bounded_async};
use tokio::process::Command;

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::i18n_helpers::format_bytes_compact;

const CTL_BUNDLE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CTL_STREAM_BYTES: usize = 512 * 1024;
const SANITIZED_CTL_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Summary returned by `niridesk-ctl --json doctor --bundle <path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::domains::configs_audit) struct DoctorBundleSummary {
    pub path: String,
    pub bytes: u64,
    pub entries: usize,
    pub redactions_applied: usize,
}

/// Convert Unix epoch seconds into UTC `YYYYMMDD-HHMMSS` using Howard Hinnant's civil-date formula.
fn format_utc_stamp(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let rem_secs = epoch_secs % 86_400;
    let hour = rem_secs / 3_600;
    let minute = (rem_secs % 3_600) / 60;
    let second = rem_secs % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}{m:02}{d:02}-{hour:02}{minute:02}{second:02}")
}

/// Default save path for a zero-PII diagnostic archive under the user's Documents directory.
pub(super) fn default_doctor_bundle_path() -> PathBuf {
    let base_dir = default_bundle_export_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    base_dir.join(format!("niridesk-doctor-{}.tar.gz", format_utc_stamp(secs)))
}

/// Ensure user-selected archive path ends with `.tar.gz` or `.tgz`.
pub(in crate::domains::configs_audit) fn ensure_tar_gz_extension(path: PathBuf) -> PathBuf {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return path;
    }
    let mut os = path.into_os_string();
    os.push(".tar.gz");
    PathBuf::from(os)
}

fn is_safe_env_value(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty() && !bytes.iter().any(u8::is_ascii_control)
}

fn is_safe_abs_path(val: &OsStr) -> bool {
    is_safe_env_value(val)
        && val.as_bytes().starts_with(b"/")
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_wayland_display(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    is_safe_env_value(val)
        && if bytes.starts_with(b"/") {
            is_safe_abs_path(val)
        } else {
            bytes != b"." && bytes != b".." && !bytes.contains(&b'/')
        }
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

/// Locate sibling `niridesk-ctl` next to `niridesk-studio`, falling back to strict absolute `PATH`.
pub(super) fn resolve_niridesk_ctl_binary() -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("niridesk-ctl");
        if is_safe_abs_path(sibling.as_os_str()) && is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        if !is_safe_abs_path(dir.as_os_str()) {
            continue;
        }
        let candidate = dir.join("niridesk-ctl");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Parse the `bundle` object from `niridesk-ctl --json doctor --bundle <path>`.
pub(in crate::domains::configs_audit) fn parse_doctor_bundle_json(
    raw: &str,
) -> Result<DoctorBundleSummary, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid doctor JSON output: {e}"))?;
    let Some(bundle) = val.get("bundle").and_then(serde_json::Value::as_object) else {
        return Err("doctor response did not include a bundle summary".to_string());
    };
    let raw_path = bundle
        .get("path")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "bundle summary missing path".to_string())?;
    // Fail closed: never return or echo hostile paths carrying controls or Bidi/format chars.
    if raw_path
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("bundle summary path contains invalid control or format characters".to_string());
    }
    let path = raw_path.to_string();
    let bytes = bundle
        .get("bytes")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "bundle summary missing bytes".to_string())?;
    let entries_u64 = bundle
        .get("entries")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "bundle summary missing entries".to_string())?;
    let redactions_u64 = bundle
        .get("redactions_applied")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "bundle summary missing redactions_applied".to_string())?;
    Ok(DoctorBundleSummary {
        path,
        bytes,
        entries: usize::try_from(entries_u64).unwrap_or(usize::MAX),
        redactions_applied: usize::try_from(redactions_u64).unwrap_or(usize::MAX),
    })
}

/// Invoke `niridesk-ctl --json doctor --bundle <dest>` asynchronously with bounded timeout/output.
pub(super) async fn export_doctor_bundle_via_ctl(
    dest_path: PathBuf,
    socket_path: PathBuf,
) -> Result<DoctorBundleSummary, String> {
    let bin = resolve_niridesk_ctl_binary()
        .ok_or_else(|| "niridesk-ctl executable not found next to Studio or in PATH".to_string())?;

    if dest_path.as_os_str().is_empty()
        || dest_path
            .as_os_str()
            .as_bytes()
            .iter()
            .any(u8::is_ascii_control)
    {
        return Err("invalid diagnostic bundle destination path".to_string());
    }
    if !socket_path.as_os_str().is_empty()
        && socket_path
            .as_os_str()
            .as_bytes()
            .iter()
            .any(u8::is_ascii_control)
    {
        return Err("invalid IPC socket path".to_string());
    }

    let mut cmd = Command::new(&bin);
    cmd.env_clear()
        .env("PATH", SANITIZED_CTL_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "NIRI_SOCKET"] {
        if let Some(val) = env::var_os(key).filter(|v| is_safe_abs_path(v)) {
            cmd.env(key, val);
        }
    }
    if let Some(val) = env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_env_value(v)) {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", val);
    }
    if let Some(val) = env::var_os("WAYLAND_DISPLAY").filter(|v| is_safe_wayland_display(v)) {
        cmd.env("WAYLAND_DISPLAY", val);
    }
    if !socket_path.as_os_str().is_empty() {
        let mut sock_arg = OsString::from("--socket=");
        sock_arg.push(&socket_path);
        cmd.arg(sock_arg);
    }
    let mut bundle_arg = OsString::from("--bundle=");
    bundle_arg.push(&dest_path);
    cmd.args(["--json", "doctor"]).arg(bundle_arg);

    let out = match run_command_output_bounded_async(
        cmd,
        CTL_BUNDLE_TIMEOUT,
        MAX_CTL_STREAM_BYTES,
        "niridesk-ctl doctor --bundle",
    )
    .await
    {
        Ok(out) => out,
        Err(PkexecError::TimedOut { .. }) => {
            return Err("diagnostic bundle export timed out after 20s".to_string());
        }
        Err(err) => return Err(format!("failed to run niridesk-ctl: {err}")),
    };
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("niridesk-ctl exited with status {}", out.status)
        } else {
            detail
        });
    }
    let out_str = String::from_utf8_lossy(&out.stdout);
    parse_doctor_bundle_json(&out_str)
}

/// Format a pure single-language success summary (path is displayed in a separate
/// `.nd-user-content` label so `zh_CN` / `en_US` static copy audits stay 100% pure).
pub(in crate::domains::configs_audit) fn format_doctor_bundle_success(
    summary: &DoctorBundleSummary,
    loc: UiLocale,
) -> String {
    let size = format_bytes_compact(summary.bytes);
    match loc {
        UiLocale::ZhCn => format!(
            "已导出脱敏诊断包：{} 份文件（{size}），共剥离 {} 处隐私信息",
            summary.entries, summary.redactions_applied
        ),
        UiLocale::EnUs => format!(
            "Exported redacted support bundle: {} files ({size}), {} PII redactions applied",
            summary.entries, summary.redactions_applied
        ),
    }
}
