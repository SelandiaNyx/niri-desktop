//! Systemd unit status & user-unit control, structured `journalctl` JSON query, `/proc/mounts`
//! with `lsblk` & `UDisks2` removable drive management, symlink-safe user cache inspection/cleanup,
//! read-only Arch Linux `pacman` local DB & optional tool inventory, and container/security probes.
//!
//! - **Managed paths & protocols**: `systemctl` / `journalctl` CLI; `/proc/mounts`; `lsblk -J -b`;
//!   system D-Bus `org.freedesktop.UDisks2.Filesystem`; session D-Bus `org.freedesktop.secrets`;
//!   `$XDG_CACHE_HOME/thumbnails` and `$XDG_DATA_HOME/Trash`; `/var/lib/pacman/local/*/desc` and
//!   `/var/cache/pacman/pkg`; `/etc/ufw/ufw.conf`; `/sys/class/net/tailscale0/operstate`.
//! - **Explicitly does NOT touch**: Privilege-elevated system unit mutations (`systemd_ctrl.rs`),
//!   interactive package installation execution (only builds safe terminal `argv` with `-S --needed`
//!   or `-Rn`), or writing to `/etc` / Niri configs.
//! - **Fault-isolation & safety boundaries**: Rejects protected system mountpoints (`/`, `/boot`,
//!   `/home`, `/usr`, `/var`, `/.snapshots`) in UDisks2 unmount; strictly refuses symlinks when
//!   measuring/cleaning user caches; validates systemd unit names and pacman package identifiers
//!   against flag injection; forbids `pacman -Sy` partial upgrades and blind `-Rns` removals.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use zbus::{Connection, Proxy, Variant};

use crate::hardware::{DiskTelemetry, ThermalSensor, sample_disk_statvfs, sample_nvme_thermals_only};

use super::{SystemOpsError, command_in_path, is_safe_systemd_unit_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemdUnitAction {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl SystemdUnitAction {
    pub const fn as_cli_verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdServiceInfo {
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub description: String,
    pub user_scope: bool,
}

pub async fn systemctl_is_active(unit: &str, user_scope: bool) -> bool {
    if !command_in_path("systemctl") || !is_safe_systemd_unit_name(unit) {
        return false;
    }
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(4),
        cmd.args(["is-active", unit])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).trim() == "active"
}

/// List `systemd --user` or system `.service`/`.timer` units using JSON output (`systemctl list-units -o json`).
pub async fn list_systemd_services(
    user_scope: bool,
    keyword_filter: Option<&str>,
) -> Result<Vec<SystemdServiceInfo>, SystemOpsError> {
    if !command_in_path("systemctl") {
        return Ok(Vec::new());
    }
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let out = tokio::time::timeout(
        Duration::from_secs(8),
        cmd.args([
            "list-units",
            "--type=service,timer",
            "--all",
            "--no-pager",
            "--output=json",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output(),
    )
    .await
    .map_err(|_| SystemOpsError::CommandFailed("systemctl list-units timed out".into()))??;

    let Ok(arr) = serde_json::from_slice::<Vec<Value>>(&out.stdout) else {
        return Ok(Vec::new());
    };

    let kw = keyword_filter.unwrap_or("").trim().to_lowercase();
    let mut units = Vec::new();
    for item in arr {
        let unit = item
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if unit.is_empty() {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !kw.is_empty()
            && !unit.to_lowercase().contains(&kw)
            && !description.to_lowercase().contains(&kw)
        {
            continue;
        }
        units.push(SystemdServiceInfo {
            unit,
            load_state: item
                .get("load")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            active_state: item
                .get("active")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            sub_state: item
                .get("sub")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            description,
            user_scope,
        });
    }
    Ok(units)
}

/// Control a user-session `systemd --user` unit (`start`, `stop`, `restart`, `enable`, `disable`).
pub async fn control_systemd_user_unit(
    unit: &str,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    if !is_safe_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }
    let out = Command::new("systemctl")
        .args(["--user", action.as_cli_verb(), unit])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .await?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogFilter {
    pub user_scope: bool,
    pub unit: Option<String>,
    /// Syslog priority ceiling (`0` emerg .. `3` err, `4` warning, `6` info, `7` debug).
    pub max_priority: Option<u8>,
    pub keyword: String,
    pub limit: usize,
}

impl Default for JournalLogFilter {
    fn default() -> Self {
        Self {
            user_scope: true,
            unit: None,
            max_priority: None,
            keyword: String::new(),
            limit: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogEntry {
    pub timestamp_usec: u64,
    pub priority: u8,
    pub unit: String,
    pub pid: Option<u32>,
    pub message: String,
}

/// Strip ANSI CSI/OSC/ESC terminal color sequences and stray non-printable C0/DEL control bytes
/// from a journald message so GTK4 `TextView` renders clean human-readable log lines without
/// hex tofu boxes (`\x1b`) or dangling `[0m` / `[33m` fragments.
pub fn sanitize_journal_message(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut cleaned = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            // ESC sequence
            if i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'[' => {
                        // CSI sequence: ESC [ <params 0x30..=0x3f>* <interm 0x20..=0x2f>* <final 0x40..=0x7e>
                        i += 2;
                        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += 1;
                        }
                        continue;
                    }
                    b']' => {
                        // OSC sequence terminated by BEL (0x07) or ST (ESC \)
                        i += 2;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    _ => {
                        // 2-byte ESC sequence (e.g. ESC c, ESC =, ESC >)
                        i += 2;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }
        // Strip CR and stray non-printable control bytes (keep tab & newline).
        if b == b'\r' || (b < 0x20 && b != b'\t' && b != b'\n') || b == 0x7f {
            i += 1;
            continue;
        }
        cleaned.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&cleaned).into_owned()
}

/// Parse NDJSON lines from `journalctl -o json` and apply optional keyword filtering.
pub fn parse_journalctl_json_lines(ndjson: &str, keyword_filter: &str) -> Vec<JournalLogEntry> {
    let kw = keyword_filter.trim().to_lowercase();
    let mut entries = Vec::new();
    for line in ndjson.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let raw_message = match obj.get("MESSAGE") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(bytes)) => {
                let raw: Vec<u8> = bytes
                    .iter()
                    .filter_map(|v| v.as_u64().map(|n| n as u8))
                    .collect();
                String::from_utf8_lossy(&raw).into_owned()
            }
            _ => continue,
        };
        let message = sanitize_journal_message(&raw_message);

        let unit = obj
            .get("_SYSTEMD_USER_UNIT")
            .or_else(|| obj.get("_SYSTEMD_UNIT"))
            .or_else(|| obj.get("SYSLOG_IDENTIFIER"))
            .and_then(Value::as_str)
            .unwrap_or("system")
            .to_string();

        if !kw.is_empty()
            && !message.to_lowercase().contains(&kw)
            && !unit.to_lowercase().contains(&kw)
        {
            continue;
        }

        let timestamp_usec = obj
            .get("__REALTIME_TIMESTAMP")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let priority = obj
            .get("PRIORITY")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u8>().ok())
                    .or_else(|| v.as_u64().map(|n| n as u8))
            })
            .unwrap_or(6);
        let pid = obj
            .get("_PID")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok());

        entries.push(JournalLogEntry {
            timestamp_usec,
            priority,
            unit,
            pid,
            message,
        });
    }
    entries
}

/// Read structured logs via `journalctl -o json -n <limit>`.
pub async fn query_journalctl_logs(
    filter: &JournalLogFilter,
) -> Result<Vec<JournalLogEntry>, SystemOpsError> {
    if !command_in_path("journalctl") {
        return Ok(Vec::new());
    }
    let limit = filter.limit.clamp(1, 500);
    let mut cmd = Command::new("journalctl");
    if filter.user_scope {
        cmd.arg("--user");
    }
    cmd.args(["-o", "json", "--no-pager", "-n", &limit.to_string()]);
    if let Some(ref u) = filter.unit
        && is_safe_systemd_unit_name(u)
    {
        cmd.args(["-u", u]);
    }
    if let Some(prio) = filter.max_priority {
        cmd.args(["-p", &prio.min(7).to_string()]);
    }

    let out = cmd.stdin(Stdio::null()).output().await?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_journalctl_json_lines(&text, &filter.keyword))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableDriveInfo {
    pub block_device: String,
    pub label: String,
    pub fstype: String,
    pub size_bytes: u64,
    pub mountpoint: Option<String>,
    pub removable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub mounts: Vec<DiskTelemetry>,
    pub nvme_thermals: Vec<ThermalSensor>,
    pub removable_drives: Vec<RemovableDriveInfo>,
}

const PROTECTED_SYSTEM_MOUNTPOINTS: &[&str] = &[
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/usr",
    "/var",
    "/.snapshots",
];

/// Decode Linux `/proc/mounts` octal escape sequences (`\040` space, `\011` tab, `\012` newline, `\134` `\`).
pub fn unescape_proc_mounts_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            let val = ((bytes[i + 1] - b'0') << 6)
                | ((bytes[i + 2] - b'0') << 3)
                | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Probe filesystem mounts (`statvfs`), NVMe thermals, and removable USB/NVMe drives (`lsblk -J -b`) concurrently.
pub async fn probe_storage_overview() -> StorageOverview {
    let sys_fut = tokio::task::spawn_blocking(|| {
        let mut mounts = Vec::new();
        let mut seen_mps = std::collections::HashSet::new();
        if let Ok(proc_mounts) = fs::read_to_string("/proc/mounts") {
            for line in proc_mounts.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 3 {
                    continue;
                }
                let dev = unescape_proc_mounts_field(parts[0]);
                let mp = unescape_proc_mounts_field(parts[1]);
                let fstype = parts[2];
                if !dev.starts_with("/dev/")
                    || matches!(fstype, "squashfs" | "tmpfs" | "devtmpfs" | "overlay")
                {
                    continue;
                }
                let mp_path = PathBuf::from(&mp);
                if seen_mps.insert(mp_path.clone())
                    && let Ok(mut stat) = sample_disk_statvfs(&mp_path)
                {
                    stat.device = dev;
                    stat.fs_type = fstype.to_string();
                    mounts.push(stat);
                }
            }
        }
        let nvme_thermals = sample_nvme_thermals_only();
        (mounts, nvme_thermals)
    });

    let udisks_fut = probe_removable_drives_udisks2_or_sysfs();

    let (sys_res, removable_drives) = tokio::join!(sys_fut, udisks_fut);
    let (mounts, nvme_thermals) = sys_res.unwrap_or_default();

    StorageOverview {
        mounts,
        nvme_thermals,
        removable_drives,
    }
}

type UdisksManagedObjects = HashMap<
    zbus::OwnedObjectPath,
    HashMap<String, HashMap<String, zbus::OwnedVariant>>,
>;

fn decode_cstr_bytes(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Extract removable/hotplug filesystems from `org.freedesktop.UDisks2` `GetManagedObjects`.
pub fn collect_udisks2_removable(objects: &UdisksManagedObjects) -> Vec<RemovableDriveInfo> {
    let mut out = Vec::new();
    for ifaces in objects.values() {
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block") else {
            continue;
        };
        if !ifaces.contains_key("org.freedesktop.UDisks2.Filesystem") {
            continue;
        }
        let fstype = block
            .get("IdType")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        if fstype.is_empty() || fstype == "swap" {
            continue;
        }
        let dev_path = block
            .get("Device")
            .and_then(|v| Vec::<u8>::try_from(v.clone()).ok())
            .map(|b| decode_cstr_bytes(&b))
            .unwrap_or_default();
        if dev_path.is_empty() {
            continue;
        }
        let mountpoint = ifaces
            .get("org.freedesktop.UDisks2.Filesystem")
            .and_then(|fs_i| fs_i.get("MountPoints"))
            .and_then(|v| Vec::<Vec<u8>>::try_from(v.clone()).ok())
            .and_then(|mps| mps.into_iter().next())
            .map(|b| decode_cstr_bytes(&b))
            .filter(|s| !s.is_empty());
        if let Some(ref m) = mountpoint
            && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&m.as_str())
        {
            continue;
        }

        let is_removable = block
            .get("Drive")
            .and_then(|v| zbus::OwnedObjectPath::try_from(v.clone()).ok())
            .and_then(|drive_path| objects.get(&drive_path))
            .and_then(|d_ifaces| d_ifaces.get("org.freedesktop.UDisks2.Drive"))
            .is_some_and(|drv| {
                let rm = drv
                    .get("Removable")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false);
                let media_rm = drv
                    .get("MediaRemovable")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false);
                let bus = drv
                    .get("ConnectionBus")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default();
                rm || media_rm || bus.eq_ignore_ascii_case("usb")
            });

        if !is_removable && mountpoint.as_deref().is_none_or(|m| !m.starts_with("/run/media/")) {
            continue;
        }
        let label = block
            .get("IdLabel")
            .and_then(|v| String::try_from(v.clone()).ok())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dev_path.clone());
        let size_bytes = block
            .get("Size")
            .and_then(|v| u64::try_from(v.clone()).ok())
            .unwrap_or(0);
        out.push(RemovableDriveInfo {
            block_device: dev_path,
            label,
            fstype,
            size_bytes,
            mountpoint,
            removable: is_removable,
        });
    }
    out.sort_by(|a, b| a.block_device.cmp(&b.block_device));
    out
}

async fn probe_removable_drives_udisks2_or_sysfs() -> Vec<RemovableDriveInfo> {
    let udisks_res = tokio::time::timeout(Duration::from_secs(3), async {
        let conn = Connection::system().await?;
        let om = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            "/org/freedesktop/UDisks2",
            "org.freedesktop.DBus.ObjectManager",
        )
        .await?;
        let objects: UdisksManagedObjects = om.call("GetManagedObjects", &()).await?;
        Ok::<Vec<RemovableDriveInfo>, zbus::Error>(collect_udisks2_removable(&objects))
    })
    .await;

    if let Ok(Ok(drives)) = udisks_res {
        return drives;
    }

    // Pure-Rust fallback when UDisks2 is unavailable: inspect `/sys/block/*` + `/proc/mounts`.
    tokio::task::spawn_blocking(probe_removable_drives_sysfs_fallback)
        .await
        .unwrap_or_default()
}

fn probe_removable_drives_sysfs_fallback() -> Vec<RemovableDriveInfo> {
    let mut mounts: HashMap<String, (String, String)> = HashMap::new();
    if let Ok(raw) = fs::read_to_string("/proc/mounts") {
        for line in raw.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                let dev = unescape_proc_mounts_field(parts[0]);
                let mp = unescape_proc_mounts_field(parts[1]);
                mounts.insert(dev, (mp, parts[2].to_string()));
            }
        }
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("loop") || name.starts_with("zram") || name.starts_with("ram") {
            continue;
        }
        let bdir = entry.path();
        let rm = fs::read_to_string(bdir.join("removable"))
            .ok()
            .is_some_and(|v| v.trim() == "1");
        let is_usb = fs::canonicalize(bdir.join("device"))
            .ok()
            .is_some_and(|p| p.to_string_lossy().to_ascii_lowercase().contains("/usb"));
        if !rm && !is_usb {
            continue;
        }
        let dev_path = format!("/dev/{name}");
        let (mountpoint, fstype) = match mounts.get(&dev_path) {
            Some((mp, ft)) => {
                if PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp.as_str()) {
                    continue;
                }
                (Some(mp.clone()), ft.clone())
            }
            None => (None, String::new()),
        };
        let size_bytes = fs::read_to_string(bdir.join("size"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(512);
        out.push(RemovableDriveInfo {
            block_device: dev_path.clone(),
            label: dev_path,
            fstype,
            size_bytes,
            mountpoint,
            removable: rm || is_usb,
        });
    }
    out
}

#[allow(dead_code)]
fn collect_lsblk_removable(nodes: &[Value], out: &mut Vec<RemovableDriveInfo>) {
    for node in nodes {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            collect_lsblk_removable(children, out);
        }
        let dev_type = node.get("type").and_then(Value::as_str).unwrap_or("");
        let fstype = node
            .get("fstype")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if fstype.is_empty()
            || fstype == "swap"
            || (dev_type == "disk" && node.get("children").is_some())
        {
            continue;
        }
        let rm = node.get("rm").and_then(Value::as_bool).unwrap_or(false)
            || node.get("hotplug").and_then(Value::as_bool).unwrap_or(false);
        let mp = node
            .get("mountpoint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref m) = mp
            && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&m.as_str())
        {
            continue;
        }
        if !rm && mp.as_deref().is_none_or(|m| !m.starts_with("/run/media/")) {
            continue;
        }
        let Some(path) = node.get("path").and_then(Value::as_str) else {
            continue;
        };
        let label = node
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
            .to_string();
        let size_bytes = node
            .get("size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);

        out.push(RemovableDriveInfo {
            block_device: path.to_string(),
            label,
            fstype,
            size_bytes,
            mountpoint: mp,
            removable: true,
        });
    }
}

fn validate_removable_block_dev(block_dev: &str) -> Result<&str, SystemOpsError> {
    let Some(name) = block_dev.strip_prefix("/dev/") else {
        return Err(SystemOpsError::Validation(
            "block device must start with /dev/".into(),
        ));
    };
    if name.is_empty()
        || name.contains('/')
        || name.contains("..")
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid block device name for UDisks2 object path: {block_dev}"
        )));
    }
    Ok(name)
}

/// Mount a removable drive via `org.freedesktop.UDisks2.Filesystem.Mount` (`zbus 6.6` system bus).
pub async fn udisks2_mount_removable(block_dev: &str) -> Result<String, SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    let conn = Connection::system().await?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.UDisks2",
        obj_path.as_str(),
        "org.freedesktop.UDisks2.Filesystem",
    )
    .await?;
    let opts: HashMap<&str, Variant<'_>> = HashMap::new();
    let mount_path: String = proxy.call("Mount", &(opts,)).await?;
    Ok(mount_path)
}

/// Unmount a removable drive via `org.freedesktop.UDisks2.Filesystem.Unmount` (`zbus 6.6` system bus),
/// refusing protected OS partitions (`/`, `/boot`, `/home`, `/usr`, `/var`).
pub async fn udisks2_unmount_removable(block_dev: &str) -> Result<(), SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    let target_canon = fs::canonicalize(block_dev).ok();
    if let Ok(mounts) = tokio::fs::read_to_string("/proc/mounts").await {
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            let dev = unescape_proc_mounts_field(parts.next().unwrap_or(""));
            let mp = unescape_proc_mounts_field(parts.next().unwrap_or(""));
            let matches_dev = dev == block_dev
                || (target_canon.is_some() && fs::canonicalize(&dev).ok() == target_canon);
            if matches_dev && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp.as_str()) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing to unmount protected system partition {mp}"
                )));
            }
        }
    }

    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    let conn = Connection::system().await?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.UDisks2",
        obj_path.as_str(),
        "org.freedesktop.UDisks2.Filesystem",
    )
    .await?;
    let opts: HashMap<&str, Variant<'_>> = HashMap::new();
    proxy.call::<_, _, ()>("Unmount", &(opts,)).await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeCacheTarget {
    Thumbnails,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCacheInspection {
    pub thumbnails_path: PathBuf,
    pub thumbnails_bytes: u64,
    pub thumbnails_files: usize,
    pub trash_path: PathBuf,
    pub trash_bytes: u64,
    pub trash_files: usize,
}

fn user_thumbnails_dir() -> Result<PathBuf, SystemOpsError> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_CACHE_HOME", ".cache")
        .map(|p| p.join("thumbnails"))
        .map_err(|e| {
            SystemOpsError::PermissionDenied(format!(
                "refusing cache access without trusted HOME/XDG_CACHE_HOME: {e}"
            ))
        })
}

fn user_trash_dir() -> Result<PathBuf, SystemOpsError> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .map(|p| p.join("Trash"))
        .map_err(|e| {
            SystemOpsError::PermissionDenied(format!(
                "refusing trash access without trusted HOME/XDG_DATA_HOME: {e}"
            ))
        })
}

/// Measure byte size and file count of `~/.cache/thumbnails` and `~/.local/share/Trash` (never following symlinks).
pub fn inspect_user_caches() -> UserCacheInspection {
    let thumb_dir = user_thumbnails_dir().unwrap_or_default();
    let trash_dir = user_trash_dir().unwrap_or_default();
    let (thumbnails_bytes, thumbnails_files) = if thumb_dir.as_os_str().is_empty() {
        (0, 0)
    } else {
        measure_dir_non_symlink(&thumb_dir)
    };
    let (trash_bytes, trash_files) = if trash_dir.as_os_str().is_empty() {
        (0, 0)
    } else {
        measure_dir_non_symlink(&trash_dir)
    };
    UserCacheInspection {
        thumbnails_path: thumb_dir,
        thumbnails_bytes,
        thumbnails_files,
        trash_path: trash_dir,
        trash_bytes,
        trash_files,
    }
}

fn measure_dir_non_symlink(dir: &Path) -> (u64, usize) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }
    let mut bytes = 0_u64;
    let mut files = 0_usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    bytes = bytes.saturating_add(m.len());
                    files += 1;
                }
            } else if ft.is_dir() {
                let (b, f) = measure_dir_non_symlink(&entry.path());
                bytes = bytes.saturating_add(b);
                files += f;
            }
        }
    }
    (bytes, files)
}

/// Safely empty `~/.cache/thumbnails` or `~/.local/share/Trash` (`files` + `info`), strictly refusing symlinks.
pub fn clean_user_cache(target: SafeCacheTarget) -> Result<u64, SystemOpsError> {
    let root = match target {
        SafeCacheTarget::Thumbnails => user_thumbnails_dir()?,
        SafeCacheTarget::Trash => user_trash_dir()?,
    };
    clean_specific_cache_dir(&root)
}

pub fn clean_specific_cache_dir(root: &Path) -> Result<u64, SystemOpsError> {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return Ok(0);
    };
    if meta.file_type().is_symlink() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlinked cache directory: {}",
            root.display()
        )));
    }
    let (freed_bytes, _) = measure_dir_non_symlink(root);
    clear_children_preserve_root(root)?;
    Ok(freed_bytes)
}

fn clear_children_preserve_root(dir: &Path) -> std::io::Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() || ft.is_file() {
            fs::remove_file(&path)?;
        } else if ft.is_dir() {
            clear_children_preserve_root(&path)?;
            fs::remove_dir(&path)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionalToolInfo {
    pub package_name: String,
    pub binary_or_asset: String,
    pub installed: bool,
    pub is_aur: bool,
    pub label_zh: String,
    pub label_en: String,
}

impl OptionalToolInfo {
    pub fn label(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.label_zh
        } else {
            &self.label_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed_size_bytes: u64,
    pub explicit: bool,
    pub foreign: bool,
    pub orphan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPackageReport {
    pub installed_count: usize,
    pub orphan_packages: Vec<String>,
    pub pacman_cache_bytes: u64,
    pub pending_repo_updates: Vec<String>,
    pub aur_helper: Option<String>,
    pub optional_tools: Vec<OptionalToolInfo>,
    #[serde(default)]
    pub installed_packages: Vec<InstalledPackageInfo>,
}

/// Parse a single `/var/lib/pacman/local/<pkg>/desc` file cleanly without spawning `pacman`.
pub fn parse_pacman_desc_entry(
    raw: &str,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Option<InstalledPackageInfo> {
    let mut name = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut installed_size_bytes = 0_u64;
    let mut explicit = true;

    let mut current_section: Option<&str> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current_section = None;
            continue;
        }
        if trimmed.starts_with('%') && trimmed.ends_with('%') {
            current_section = Some(trimmed);
            continue;
        }
        match current_section {
            Some("%NAME%") if name.is_empty() => name = trimmed.to_string(),
            Some("%VERSION%") if version.is_empty() => version = trimmed.to_string(),
            Some("%DESC%") if description.is_empty() => description = trimmed.to_string(),
            Some("%SIZE%") => {
                if let Ok(sz) = trimmed.parse::<u64>() {
                    installed_size_bytes = sz;
                }
            }
            Some("%REASON%") if trimmed == "1" => {
                explicit = false;
            }
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    let is_foreign = foreign.contains(&name);
    let is_orphan = orphans.contains(&name);
    Some(InstalledPackageInfo {
        name,
        version,
        description,
        installed_size_bytes,
        explicit,
        foreign: is_foreign,
        orphan: is_orphan,
    })
}

fn scan_installed_pacman_packages(
    local_db_root: &Path,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Vec<InstalledPackageInfo> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(1400);
    for item in entries.flatten() {
        if !item.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let desc_path = item.path().join("desc");
        if let Ok(raw) = fs::read_to_string(&desc_path)
            && let Some(pkg) = parse_pacman_desc_entry(&raw, foreign, orphans)
        {
            out.push(pkg);
        }
    }
    out.sort_unstable_by(|a, b| {
        b.explicit
            .cmp(&a.explicit)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Detect optional desktop tools (`btop`, `nvtop`, `yazi`, `zed`, `lazygit`, `doggo`, `scx-scheds`,
/// `ffmpeg`, `tesseract`, `tesseract-data-chi_sim`) read-only without modifying system state.
pub fn detect_optional_tools() -> Vec<OptionalToolInfo> {
    let has_chi_sim = Path::new("/usr/share/tessdata/chi_sim.traineddata").is_file();
    let has_scx = command_in_path("scx_lavd")
        || command_in_path("scx_bpfland")
        || Path::new("/var/lib/pacman/local").is_dir()
            && fs::read_dir("/var/lib/pacman/local")
                .ok()
                .is_some_and(|mut it| {
                    it.any(|e| {
                        e.ok()
                            .is_some_and(|d| d.file_name().to_string_lossy().starts_with("scx-scheds-"))
                    })
                });

    vec![
        OptionalToolInfo {
            package_name: "yazi".to_string(),
            binary_or_asset: "yazi".to_string(),
            installed: command_in_path("yazi"),
            is_aur: false,
            label_zh: "极速终端文件管理器".to_string(),
            label_en: "Fast Terminal File Manager".to_string(),
        },
        OptionalToolInfo {
            package_name: "zed".to_string(),
            binary_or_asset: "zeditor".to_string(),
            installed: command_in_path("zeditor") || command_in_path("zed"),
            is_aur: false,
            label_zh: "GPU 加速原生代码编辑器".to_string(),
            label_en: "GPU-Accelerated Code Editor".to_string(),
        },
        OptionalToolInfo {
            package_name: "btop".to_string(),
            binary_or_asset: "btop".to_string(),
            installed: command_in_path("btop"),
            is_aur: false,
            label_zh: "终端硬件资源监视器".to_string(),
            label_en: "Terminal Hardware Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "nvtop".to_string(),
            binary_or_asset: "nvtop".to_string(),
            installed: command_in_path("nvtop"),
            is_aur: false,
            label_zh: "统一显卡进程与显存监控".to_string(),
            label_en: "Unified GPU Process Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "lazygit".to_string(),
            binary_or_asset: "lazygit".to_string(),
            installed: command_in_path("lazygit"),
            is_aur: false,
            label_zh: "终端交互式代码仓库工作台".to_string(),
            label_en: "Interactive Terminal Git UI".to_string(),
        },
        OptionalToolInfo {
            package_name: "scx-scheds".to_string(),
            binary_or_asset: "scx_lavd".to_string(),
            installed: has_scx,
            is_aur: false,
            label_zh: "内核 sched_ext 低延迟调度套件".to_string(),
            label_en: "Kernel sched_ext Low-Latency Schedulers".to_string(),
        },
        OptionalToolInfo {
            package_name: "ffmpeg".to_string(),
            binary_or_asset: "ffmpeg".to_string(),
            installed: command_in_path("ffmpeg"),
            is_aur: false,
            label_zh: "硬件录屏与媒体编码引擎".to_string(),
            label_en: "Hardware Recording & Media Encoder".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract".to_string(),
            binary_or_asset: "tesseract".to_string(),
            installed: command_in_path("tesseract"),
            is_aur: false,
            label_zh: "本地离线屏幕文字识别引擎".to_string(),
            label_en: "Offline Screen OCR Engine".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract-data-chi_sim".to_string(),
            binary_or_asset: "/usr/share/tessdata/chi_sim.traineddata".to_string(),
            installed: has_chi_sim,
            is_aur: false,
            label_zh: "简体中文离线识字语言包".to_string(),
            label_en: "Simplified Chinese OCR Language Data".to_string(),
        },
        OptionalToolInfo {
            package_name: "doggo".to_string(),
            binary_or_asset: "doggo".to_string(),
            installed: command_in_path("doggo"),
            is_aur: false,
            label_zh: "现代彩色 DNS 诊断客户端".to_string(),
            label_en: "Modern DNS Lookup Client".to_string(),
        },
    ]
}

fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {p}"
            )));
        }
        if !clean_pkgs.contains(&p.to_string()) {
            clean_pkgs.push(p.to_string());
        }
    }
    if clean_pkgs.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package must be specified".into(),
        ));
    }
    Ok(clean_pkgs)
}

pub fn build_terminal_install_command(
    packages: &[&str],
    use_aur_helper: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = super::resolve_installed_terminal_exec_argv()?;
    if use_aur_helper {
        let helper = if command_in_path("paru") {
            "paru"
        } else if command_in_path("yay") {
            "yay"
        } else {
            return Err(SystemOpsError::CommandFailed(
                "no AUR helper (paru or yay) is installed".into(),
            ));
        };
        argv.extend([
            helper.to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    } else {
        argv.extend([
            "sudo".to_string(),
            "pacman".to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    }
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Build an interactive user-terminal uninstallation argv (`<term> sudo pacman -Rn -- ...`).
/// Strictly uses `-Rn` (never blind `-Rns`) and always requires interactive user confirmation in terminal.
pub fn build_terminal_uninstall_command(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = super::resolve_installed_terminal_exec_argv()?;
    argv.extend([
        "sudo".to_string(),
        "pacman".to_string(),
        "-Rn".to_string(),
        "--".to_string(),
    ]);
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Read-only Arch Linux package inventory (`/var/lib/pacman/local/*/desc`, `pacman -Qmq`, `pacman -Qtdq`,
/// `checkupdates`) executed concurrently with bounded timeouts.
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let orphan_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qtdq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };

    let foreign_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qmq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<std::collections::HashSet<_>>()
        } else {
            std::collections::HashSet::new()
        }
    };

    let updates_fut = async {
        if run_checkupdates
            && command_in_path("checkupdates")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new("checkupdates")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        } else {
            Vec::new()
        }
    };

    let (orphan_packages, foreign_set, pending_repo_updates) =
        tokio::join!(orphan_fut, foreign_fut, updates_fut);

    let orphan_set: std::collections::HashSet<String> = orphan_packages.iter().cloned().collect();
    let local_res = tokio::task::spawn_blocking(move || {
        let installed_packages = scan_installed_pacman_packages(
            Path::new("/var/lib/pacman/local"),
            &foreign_set,
            &orphan_set,
        );
        let installed_count = installed_packages.len();
        let (pacman_cache_bytes, _) = measure_dir_non_symlink(Path::new("/var/cache/pacman/pkg"));
        let aur_helper = if command_in_path("paru") {
            Some("paru".to_string())
        } else if command_in_path("yay") {
            Some("yay".to_string())
        } else {
            None
        };
        let optional_tools = detect_optional_tools();
        (
            installed_count,
            pacman_cache_bytes,
            aur_helper,
            optional_tools,
            installed_packages,
        )
    })
    .await;

    let (installed_count, pacman_cache_bytes, aur_helper, optional_tools, installed_packages) =
        local_res.unwrap_or_default();

    ArchPackageReport {
        installed_count,
        orphan_packages,
        pacman_cache_bytes,
        pending_repo_updates,
        aur_helper,
        optional_tools,
        installed_packages,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerVirtReport {
    pub docker_installed: bool,
    pub docker_active: bool,
    pub podman_installed: bool,
    pub waydroid_installed: bool,
    pub waydroid_active: bool,
    pub libvirt_installed: bool,
    pub libvirt_active: bool,
}

pub async fn probe_containers_and_virt() -> ContainerVirtReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");
    let waydroid_installed = command_in_path("waydroid");
    let libvirt_installed = command_in_path("virsh") || command_in_path("virt-manager");

    let (docker_active, waydroid_active, libvirt_active) = tokio::join!(
        systemctl_is_active("docker.service", false),
        systemctl_is_active("waydroid-container.service", false),
        systemctl_is_active("libvirtd.service", false),
    );

    ContainerVirtReport {
        docker_installed,
        docker_active,
        podman_installed,
        waydroid_installed,
        waydroid_active,
        libvirt_installed,
        libvirt_active,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSecurityReport {
    pub tailscale_installed: bool,
    pub tailscale_active: bool,
    pub sshd_active: bool,
    pub ssh_agent_socket_present: bool,
    pub ufw_service_active: bool,
    pub ufw_conf_enabled: Option<bool>,
    pub firewalld_active: bool,
    pub keyring_active: bool,
    #[serde(default)]
    pub keyring_audit: super::keyring_audit::KeyringAuditReport,
}

pub fn parse_ufw_conf_enabled(conf_path: &Path) -> Option<bool> {
    let text = fs::read_to_string(conf_path).ok()?;
    let mut found = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("ENABLED")
        {
            let clean = v.trim().trim_matches(['"', '\'']);
            if clean.eq_ignore_ascii_case("yes") {
                found = Some(true);
            } else if clean.eq_ignore_ascii_case("no") {
                found = Some(false);
            }
        }
    }
    found
}

pub async fn probe_remote_and_security() -> RemoteSecurityReport {
    let tailscale_installed = command_in_path("tailscale");
    let tailscale_iface_up = fs::read_to_string("/sys/class/net/tailscale0/operstate")
        .is_ok_and(|s| s.trim() != "down");
    let (ts_svc, sshd_active, ufw_service_active, firewalld_active) = tokio::join!(
        systemctl_is_active("tailscaled.service", false),
        systemctl_is_active("sshd.service", false),
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );

    let ssh_agent_socket_present = env::var_os("SSH_AUTH_SOCK")
        .is_some_and(|p| !p.is_empty() && Path::new(&p).exists());
    let ufw_conf_enabled = parse_ufw_conf_enabled(Path::new("/etc/ufw/ufw.conf"));

    let keyring_audit = super::keyring_audit::probe_keyring_audit().await;
    let keyring_active = keyring_audit.state == super::keyring_audit::KeyringUnlockState::Unlocked;

    RemoteSecurityReport {
        tailscale_installed,
        tailscale_active: tailscale_iface_up || ts_svc,
        sshd_active,
        ssh_agent_socket_present,
        ufw_service_active,
        ufw_conf_enabled,
        firewalld_active,
        keyring_active,
        keyring_audit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::current_unix_ms;

    #[test]
    fn terminal_pacman_cmd_desc_parser_and_safe_cache_cleaner_enforce_guards() {
        // Pacman terminal install/uninstall commands use `-S --needed` and `-Rn` (NEVER `-Sy` / `-Rns`)
        let cmd = build_terminal_install_command(&["yazi", "tesseract"], false).unwrap();
        assert!(cmd.contains(&"pacman".to_string()));
        assert!(cmd.contains(&"-S".to_string()));
        assert!(cmd.contains(&"--needed".to_string()));
        assert!(!cmd.iter().any(|a| a.contains("-Sy")));

        let rm_cmd = build_terminal_uninstall_command(&["yazi"]).unwrap();
        assert!(rm_cmd.contains(&"-Rn".to_string()));
        assert!(!rm_cmd.iter().any(|a| a.contains("-Rns")));
        assert!(build_terminal_uninstall_command(&["--noconfirm"]).is_err());

        // Pacman local desc parser
        let sample_desc = "%NAME%\nyazi\n\n%VERSION%\n26.9.1-2\n\n%DESC%\nBlazing fast terminal file manager\n\n%SIZE%\n35798210\n";
        let foreign = std::collections::HashSet::from(["google-chrome".to_string()]);
        let orphans = std::collections::HashSet::new();
        let parsed = parse_pacman_desc_entry(sample_desc, &foreign, &orphans).unwrap();
        assert_eq!(parsed.name, "yazi");
        assert_eq!(parsed.version, "26.9.1-2");
        assert!(parsed.explicit);
        assert!(!parsed.foreign);
        assert_eq!(parsed.installed_size_bytes, 35_798_210);

        // Flag injection rejected
        assert!(build_terminal_install_command(&["--noconfirm"], false).is_err());

        // Safe cache cleaner
        let tmp_cache = env::temp_dir().join(format!(
            "niridesk-cache-clean-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(tmp_cache.join("large")).unwrap();
        fs::write(tmp_cache.join("large/thumb1.png"), vec![0_u8; 2048]).unwrap();
        let freed = clean_specific_cache_dir(&tmp_cache).unwrap();
        assert_eq!(freed, 2048);
        assert!(tmp_cache.is_dir(), "root cache dir itself is preserved");
        assert_eq!(fs::read_dir(&tmp_cache).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&tmp_cache);
    }

    #[test]
    fn proc_mounts_octal_unescape_decodes_spaces_tabs_and_backslashes() {
        assert_eq!(
            unescape_proc_mounts_field("/run/media/niridesk/My\\040USB\\011Drive"),
            "/run/media/niridesk/My USB\tDrive"
        );
        assert_eq!(
            unescape_proc_mounts_field("/mnt/back\\134slash"),
            "/mnt/back\\slash"
        );
    }

    #[test]
    fn journal_sanitizer_and_json_parser_strip_ansi_csi_osc_and_control_bytes() {
        // Real niri journald line emits ANSI dim + reset + yellow color escapes.
        let raw = "\x1b[2m2026-12-20T20:52:43.123Z\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2mniri::backend\x1b[0m\x1b[2m:\x1b[0m 检测到\x1b]0;win\x07状态\x07正常\r\n";
        let clean = sanitize_journal_message(raw);
        assert_eq!(clean, "2026-12-20T20:52:43.123Z  WARN niri::backend: 检测到状态正常\n");
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains("[0m"));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\x07'));

        // OSC ST-terminated hyperlink + 2-byte ESC + DEL stripped cleanly while keeping tabs.
        let osc_st = "\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\\t\x1b=ok\x7f";
        assert_eq!(sanitize_journal_message(osc_st), "link\tok");

        // Real `journalctl -o json` encodes messages containing ESC as JSON byte arrays.
        let msg_bytes: Vec<u8> = b"\x1b[2m20:52:43\x1b[0m \x1b[33mWARN\x1b[0m niri: pageflip".to_vec();
        let json_line = serde_json::json!({
            "__REALTIME_TIMESTAMP": "1797799963000000",
            "PRIORITY": "4",
            "_SYSTEMD_USER_UNIT": "niri.service",
            "_PID": "4242",
            "MESSAGE": msg_bytes,
        })
        .to_string();
        let entries = parse_journalctl_json_lines(&json_line, "warn niri");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].unit, "niri.service");
        assert_eq!(entries[0].priority, 4);
        assert_eq!(entries[0].pid, Some(4242));
        assert_eq!(entries[0].message, "20:52:43 WARN niri: pageflip");
    }

    #[test]
    fn collects_udisks2_removable_filesystems_and_skips_protected_root() {
        let mut objects: UdisksManagedObjects = HashMap::new();
        let drive_path =
            zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/drives/USB_TEST").unwrap();
        let mut drive_props = HashMap::new();
        drive_props.insert("Removable".to_string(), Variant::from(true).try_to_owned().unwrap());
        drive_props.insert("ConnectionBus".to_string(), Variant::from("usb").try_to_owned().unwrap());
        let mut drive_ifaces = HashMap::new();
        drive_ifaces.insert("org.freedesktop.UDisks2.Drive".to_string(), drive_props);
        objects.insert(drive_path.clone(), drive_ifaces);

        // Removable USB partition -> included
        let usb_path =
            zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/sdb1").unwrap();
        let mut usb_block = HashMap::new();
        usb_block.insert("Device".to_string(), Variant::from(b"/dev/sdb1\0".to_vec()).try_to_owned().unwrap());
        usb_block.insert("IdType".to_string(), Variant::from("exfat").try_to_owned().unwrap());
        usb_block.insert("IdLabel".to_string(), Variant::from("USBKEY").try_to_owned().unwrap());
        usb_block.insert("Size".to_string(), Variant::from(64_000_u64).try_to_owned().unwrap());
        usb_block.insert("Drive".to_string(), Variant::from(drive_path.clone()).try_to_owned().unwrap());
        let mut usb_fs = HashMap::new();
        usb_fs.insert(
            "MountPoints".to_string(),
            Variant::from(vec![b"/run/media/test/USBKEY\0".to_vec()])
                .try_to_owned()
                .unwrap(),
        );
        let mut usb_ifaces = HashMap::new();
        usb_ifaces.insert("org.freedesktop.UDisks2.Block".to_string(), usb_block);
        usb_ifaces.insert("org.freedesktop.UDisks2.Filesystem".to_string(), usb_fs);
        objects.insert(usb_path, usb_ifaces);

        // Protected `/` root partition -> excluded even if marked removable
        let root_path =
            zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/sda1").unwrap();
        let mut root_block = HashMap::new();
        root_block.insert("Device".to_string(), Variant::from(b"/dev/sda1\0".to_vec()).try_to_owned().unwrap());
        root_block.insert("IdType".to_string(), Variant::from("btrfs").try_to_owned().unwrap());
        root_block.insert("Drive".to_string(), Variant::from(drive_path).try_to_owned().unwrap());
        let mut root_fs = HashMap::new();
        root_fs.insert(
            "MountPoints".to_string(),
            Variant::from(vec![b"/\0".to_vec()]).try_to_owned().unwrap(),
        );
        let mut root_ifaces = HashMap::new();
        root_ifaces.insert("org.freedesktop.UDisks2.Block".to_string(), root_block);
        root_ifaces.insert("org.freedesktop.UDisks2.Filesystem".to_string(), root_fs);
        objects.insert(root_path, root_ifaces);

        let drives = collect_udisks2_removable(&objects);
        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].block_device, "/dev/sdb1");
        assert_eq!(drives[0].label, "USBKEY");
        assert_eq!(drives[0].fstype, "exfat");
        assert_eq!(drives[0].mountpoint.as_deref(), Some("/run/media/test/USBKEY"));
        assert!(drives[0].removable);
    }
}
