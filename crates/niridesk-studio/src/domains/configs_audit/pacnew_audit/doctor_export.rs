//! Bridge for the system-audit card. All file and subprocess work runs
//! on the background runtime. Studio pins the selected parent and requires
//! a v2 controller before the first write. Neither output stream is echoed.

mod receipt;
#[cfg(test)]
mod tests;
mod ui;

use std::env;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::fs_safe::{self, transaction::Directory};
use niridesk_sys::polkit::{PkexecError, run_command_output_bounded_async};
use serde::Deserialize;
use tokio::process::Command;

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::i18n_helpers::format_bytes_compact;

pub(super) use ui::strip;

const CTL_BUNDLE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CTL_STREAM_BYTES: usize = 64 * 1024;
const SANITIZED_CTL_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const JOURNAL_LIMIT: u16 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(in crate::domains::configs_audit) struct DoctorBundleSummary {
    pub path: String,
    pub bytes: u64,
    pub entries: usize,
    pub redactions_applied: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Issue {
    Chooser,
    Name,
    Folder,
    Occupied,
    Changed,
    Missing,
    Incompatible,
    Timeout,
    Unverified,
    Prepare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Journal {
    Skipped,
    Unavailable,
    NoVisibleEntries,
    Counted(u16),
}

struct Saved {
    summary: DoctorBundleSummary,
    journal: Journal,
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

/// Supply a name only. The native chooser manages the initial directory.
pub(super) fn default_doctor_bundle_path() -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    PathBuf::from(format!("niridesk-doctor-{}.tar.gz", format_utc_stamp(secs)))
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

fn safe_text(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.chars().any(|ch| {
            ch.is_control()
                || is_bidi_or_invisible_format(ch)
                || matches!(ch, '\u{2028}' | '\u{2029}')
        })
}

fn trusted_controller(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some((file, dir)) = std::fs::symlink_metadata(path)
        .ok()
        .zip(std::fs::symlink_metadata(parent).ok())
    else {
        return false;
    };
    let uid = fs_safe::effective_uid();
    is_safe_abs_path(path.as_os_str())
        && file.is_file()
        && dir.is_dir()
        && (file.uid() == uid || file.uid() == 0)
        && (dir.uid() == uid || dir.uid() == 0)
        && file.mode() & 0o6022 == 0
        && file.mode() & 0o111 != 0
        && dir.mode() & 0o022 == 0
}

fn resolve_niridesk_ctl_binary() -> Option<PathBuf> {
    // A graphical login PATH may contain application-controlled directories.
    // Prefer our own installation and then the usual system installations.
    let sibling = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("niridesk-ctl")));
    sibling
        .into_iter()
        .chain([
            PathBuf::from("/usr/bin/niridesk-ctl"),
            PathBuf::from("/usr/local/bin/niridesk-ctl"),
        ])
        .find(|file| trusted_controller(file))
}

fn controller_command(
    bin: &Path,
    path: &Path,
    socket: &Path,
    parent: (u64, u64),
    counts: bool,
) -> Result<Command, Issue> {
    let mut cmd = Command::new(bin);
    cmd.env_clear()
        .env("PATH", SANITIZED_CTL_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Ok(home) = fs_safe::resolve_home_dir_trusted() {
        cmd.env("HOME", home);
    }
    for key in ["XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "NIRI_SOCKET"] {
        if let Some(val) = env::var_os(key).filter(|v| is_safe_abs_path(v)) {
            cmd.env(key, val);
        }
    }
    if let Some(val) = env::var_os("DBUS_SESSION_BUS_ADDRESS") {
        let bus = val
            .to_str()
            .filter(|text| {
                text.starts_with("unix:path=/") && !text.contains(';') && safe_text(text)
            })
            .unwrap_or("unix:path=/dev/null");
        cmd.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }
    if let Some(val) = env::var_os("WAYLAND_DISPLAY").filter(|v| is_safe_wayland_display(v)) {
        cmd.env("WAYLAND_DISPLAY", val);
    }
    if !socket.as_os_str().is_empty() {
        if !socket.to_str().is_some_and(safe_text) {
            return Err(Issue::Prepare);
        }
        let mut sock_arg = OsString::from("--socket=");
        sock_arg.push(socket);
        cmd.arg(sock_arg);
    }
    // Never retry without this guard. A legacy controller could otherwise
    // overwrite an existing name before the JSON version can be checked.
    cmd.args(["--json", "doctor"])
        .arg(format!("--bundle-parent-v2={},{}", parent.0, parent.1));
    if counts {
        cmd.arg(format!("--journal-lines={JOURNAL_LIMIT}"));
    } else {
        cmd.arg("--no-journal");
    }
    let mut bundle = OsString::from("--bundle=");
    bundle.push(path);
    cmd.arg(bundle);
    Ok(cmd)
}

async fn export_doctor_bundle_via_ctl(
    path: PathBuf,
    socket: PathBuf,
    counts: bool,
) -> Result<Saved, Issue> {
    let bin = resolve_niridesk_ctl_binary().ok_or(Issue::Missing)?;
    run_controller(&bin, &path, &socket, counts).await
}

async fn run_controller(
    bin: &Path,
    path: &Path,
    socket: &Path,
    counts: bool,
) -> Result<Saved, Issue> {
    if !path.is_absolute() || !path.to_str().is_some_and(safe_text) {
        return Err(Issue::Name);
    }
    let name = path.file_name().ok_or(Issue::Name)?;
    let parent = path.parent().ok_or(Issue::Folder)?;
    let dir = Directory::open(parent, fs_safe::effective_uid()).map_err(|_| Issue::Folder)?;
    dir.require_absent(name).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            Issue::Occupied
        } else {
            Issue::Folder
        }
    })?;
    let identity = dir.identity().map_err(|_| Issue::Folder)?;
    let cmd = controller_command(bin, path, socket, identity, counts)?;
    let out = run_command_output_bounded_async(
        cmd,
        CTL_BUNDLE_TIMEOUT,
        MAX_CTL_STREAM_BYTES,
        "niridesk-ctl doctor --bundle",
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut { .. } => Issue::Timeout,
        _ => Issue::Unverified,
    })?;
    if out.status.code() == Some(2) {
        return Err(Issue::Incompatible);
    }
    if out.stdout.len() >= MAX_CTL_STREAM_BYTES {
        return Err(Issue::Unverified);
    }
    if !out.status.success() {
        return Err(receipt::failure(&out.stdout));
    }
    receipt::verified(&out.stdout, &dir, path, counts)
}

#[cfg(test)]
pub(in crate::domains::configs_audit) fn parse_doctor_bundle_json(
    raw: &str,
) -> Result<DoctorBundleSummary, String> {
    receipt::read_summary(raw.as_bytes()).map_err(|_| "invalid diagnostic receipt".to_owned())
}

pub(in crate::domains::configs_audit) fn format_doctor_bundle_success(
    summary: &DoctorBundleSummary,
    loc: UiLocale,
) -> String {
    let size = format_bytes_compact(summary.bytes);
    format!(
        "{} · {} {} · {size}",
        tr(loc, "诊断包已保存", "Support bundle saved"),
        summary.entries,
        tr(loc, "份文件", "files")
    )
}
