//! Freedesktop XDG Autostart manager and safe Polkit/terminal maintenance helpers:
//! - Merged XDG autostart scanner (`/etc/xdg/autostart` + `$XDG_CONFIG_HOME/autostart`)
//!   respecting `Hidden=true`, `X-GNOME-Autostart-enabled=false`, and localized `Name[zh_CN]`
//! - Transactional per-app autostart enable/disable with strict `desktop_id` validation
//! - Dynamic Arch host firewall toggle via Polkit (`ufw` or `firewalld`)
//! - Allowlisted container/virtualization daemon control via Polkit
//! - Safe interactive terminal builders for orphan package cleanup (`pacman -Rn`) and cache pruning

use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use selandia_ipc::UiLocale;
use serde::{Deserialize, Serialize};

use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::{SystemOpsError, systemctl_is_active};

const MAX_AUTOSTART_FILE_BYTES: usize = 256 * 1024;
const SYSTEM_AUTOSTART_DIR: &str = "/etc/xdg/autostart";

/// Strictly allowlisted systemd units controllable from the Containers & Virtualization card.
pub const ALLOWED_CONTAINER_RUNTIME_UNITS: &[&str] = &[
    "docker.service",
    "podman.socket",
    "waydroid-container.service",
    "libvirtd.service",
];

/// Merged Freedesktop XDG Autostart entry across system (`/etc/xdg/autostart`) and user
/// (`$XDG_CONFIG_HOME/autostart`) directories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartEntry {
    pub desktop_id: String,
    pub name: String,
    pub comment: String,
    pub icon: Option<String>,
    pub exec: String,
    pub enabled: bool,
    pub is_system_provided: bool,
    pub user_override_path: Option<PathBuf>,
    pub source_path: PathBuf,
}

/// Installed host firewall backend detected dynamically on the Arch system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostFirewallBackend {
    Ufw,
    Firewalld,
}

impl HostFirewallBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ufw => "ufw",
            Self::Firewalld => "firewalld",
        }
    }
}

/// Return the standard system-wide XDG autostart directory (`/etc/xdg/autostart`).
pub fn default_system_autostart_dir() -> PathBuf {
    PathBuf::from(SYSTEM_AUTOSTART_DIR)
}

/// Resolve the user's XDG autostart directory (`$XDG_CONFIG_HOME/autostart` or `~/.config/autostart`).
pub fn default_user_autostart_dir() -> Result<PathBuf, SystemOpsError> {
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(cfg).join("autostart"));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join(".config/autostart"));
    }
    Err(SystemOpsError::Validation(
        "neither XDG_CONFIG_HOME nor HOME is set to resolve user autostart directory".into(),
    ))
}

/// Strictly validate an XDG desktop entry filename (`<name>.desktop`, no path separators or `..`).
pub fn validate_desktop_id(desktop_id: &str) -> Result<(), SystemOpsError> {
    if desktop_id.is_empty() || desktop_id.trim() != desktop_id {
        return Err(SystemOpsError::Validation(
            "desktop_id must be non-empty without leading or trailing whitespace".into(),
        ));
    }
    if !desktop_id.ends_with(".desktop") || desktop_id == ".desktop" {
        return Err(SystemOpsError::Validation(format!(
            "desktop_id must end with .desktop and have a non-empty stem: {desktop_id}"
        )));
    }
    if desktop_id.contains('/')
        || desktop_id.contains('\\')
        || desktop_id.contains("..")
        || desktop_id.contains('\0')
        || desktop_id.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "desktop_id contains forbidden path or control characters: {desktop_id}"
        )));
    }
    Ok(())
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let ts_ms = current_unix_ms();
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("autostart.desktop");

    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{base_name}.selandia-tmp-{pid}-{ts_ms}-{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp, target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary file for atomic autostart write",
    ))
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn read_bounded_desktop_file(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_AUTOSTART_FILE_BYTES as u64 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_AUTOSTART_FILE_BYTES));
    file.take((MAX_AUTOSTART_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_AUTOSTART_FILE_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn parse_desktop_entry_fields(content: &str) -> Option<HashMap<String, String>> {
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut fields = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_desktop_entry {
                break;
            }
            if line == "[Desktop Entry]" {
                in_desktop_entry = true;
                saw_desktop_entry = true;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            fields.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    saw_desktop_entry.then_some(fields)
}

fn collect_autostart_desktop_ids(dir: &Path, ids: &mut BTreeSet<String>) {
    if !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Some(fname) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if validate_desktop_id(&fname).is_ok() {
            ids.insert(fname);
        }
    }
}

fn resolve_localized_field(
    fields: &HashMap<String, String>,
    base_key: &str,
    prefer_zh: bool,
) -> Option<String> {
    let keys: &[&str] = if prefer_zh {
        match base_key {
            "Name" => &[
                "Name[zh_CN]",
                "Name[zh_CN.UTF-8]",
                "Name[zh_SG]",
                "Name[zh_Hans]",
                "Name[zh]",
                "Name",
            ],
            "Comment" => &[
                "Comment[zh_CN]",
                "Comment[zh_CN.UTF-8]",
                "Comment[zh_SG]",
                "Comment[zh_Hans]",
                "Comment[zh]",
                "Comment",
                "GenericName[zh_CN]",
                "GenericName",
            ],
            _ => &[base_key],
        }
    } else {
        match base_key {
            "Name" => &["Name", "Name[en_US]", "Name[zh_CN]"],
            "Comment" => &["Comment", "GenericName", "Comment[zh_CN]"],
            _ => &[base_key],
        }
    };
    for k in keys {
        if let Some(val) = fields.get(*k) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn fields_enabled_state(fields: &HashMap<String, String>) -> bool {
    let hidden = fields
        .get("Hidden")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let gnome_enabled = fields
        .get("X-GNOME-Autostart-enabled")
        .is_none_or(|v| !v.trim().eq_ignore_ascii_case("false"));
    !hidden && gnome_enabled
}

fn sanitize_desktop_value(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

fn render_new_autostart_desktop_file(app: &DesktopAppEntry) -> Result<String, SystemOpsError> {
    let name_en = sanitize_desktop_value(&app.name_en);
    let exec_raw = sanitize_desktop_value(&app.exec_raw);
    if name_en.is_empty() || exec_raw.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "cannot generate autostart entry for {} without Name and Exec",
            app.desktop_id
        )));
    }

    let mut lines = vec![
        "[Desktop Entry]".to_string(),
        "Type=Application".to_string(),
        format!("Name={name_en}"),
    ];
    if let Some(ref zh) = app.name_zh {
        let clean_zh = sanitize_desktop_value(zh);
        if !clean_zh.is_empty() {
            lines.push(format!("Name[zh_CN]={clean_zh}"));
        }
    }
    if let Some(ref comment) = app.comment_en {
        let clean_c = sanitize_desktop_value(comment);
        if !clean_c.is_empty() {
            lines.push(format!("Comment={clean_c}"));
        }
    }
    if let Some(ref comment_zh) = app.comment_zh {
        let clean_cz = sanitize_desktop_value(comment_zh);
        if !clean_cz.is_empty() {
            lines.push(format!("Comment[zh_CN]={clean_cz}"));
        }
    }
    lines.push(format!("Exec={exec_raw}"));
    if let Some(ref icon) = app.icon {
        let clean_icon = sanitize_desktop_value(icon);
        if !clean_icon.is_empty() {
            lines.push(format!("Icon={clean_icon}"));
        }
    }
    if let Some(ref cwd) = app.working_dir {
        let clean_cwd = sanitize_desktop_value(&cwd.to_string_lossy());
        if !clean_cwd.is_empty() {
            lines.push(format!("Path={clean_cwd}"));
        }
    }
    if app.terminal {
        lines.push("Terminal=true".to_string());
    }
    lines.push("Hidden=false".to_string());
    lines.push("X-GNOME-Autostart-enabled=true".to_string());

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn upsert_desktop_autostart_flags(content: &str, hidden: bool, gnome_enabled: bool) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut flags_written = false;

    let hidden_line = format!("Hidden={hidden}");
    let gnome_line = format!("X-GNOME-Autostart-enabled={gnome_enabled}");

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_desktop_entry && !flags_written {
                out_lines.push(hidden_line.clone());
                out_lines.push(gnome_line.clone());
                flags_written = true;
            }
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            out_lines.push(raw_line.to_string());
            continue;
        }
        if in_desktop_entry
            && let Some((key, _)) = trimmed.split_once('=')
        {
            let k = key.trim();
            if k == "Hidden" || k == "X-GNOME-Autostart-enabled" {
                continue;
            }
        }
        out_lines.push(raw_line.to_string());
    }

    if !saw_desktop_entry {
        let mut fallback = vec![
            "[Desktop Entry]".to_string(),
            "Type=Application".to_string(),
            hidden_line,
            gnome_line,
        ];
        fallback.extend(out_lines);
        let mut out = fallback.join("\n");
        out.push('\n');
        return out;
    }

    if in_desktop_entry && !flags_written {
        out_lines.push(hidden_line);
        out_lines.push(gnome_line);
    }

    let mut out = out_lines.join("\n");
    out.push('\n');
    out
}

/// Scan and merge XDG autostart entries across `system_dir` and `user_dir` using the active
/// POSIX environment locale (`LC_ALL` -> `LC_MESSAGES` -> `LANG`).
pub fn scan_autostart_entries_in(system_dir: &Path, user_dir: &Path) -> Vec<AutostartEntry> {
    scan_autostart_entries_for_locale_in(system_dir, user_dir, UiLocale::from_env().as_code())
}

/// Scan and merge `/etc/xdg/autostart/*.desktop` and `$XDG_CONFIG_HOME/autostart/*.desktop`.
pub fn scan_autostart_entries() -> Vec<AutostartEntry> {
    scan_autostart_entries_for_locale(UiLocale::from_env().as_code())
}

/// Scan and merge `/etc/xdg/autostart/*.desktop` and `$XDG_CONFIG_HOME/autostart/*.desktop`
/// resolving `Name[zh_CN]` / `Comment[zh_CN]` according to `locale` (`"zh_CN"` vs `"en_US"`).
pub fn scan_autostart_entries_for_locale(locale: &str) -> Vec<AutostartEntry> {
    let sys_dir = default_system_autostart_dir();
    let user_dir = default_user_autostart_dir().unwrap_or_default();
    scan_autostart_entries_for_locale_in(&sys_dir, &user_dir, locale)
}

/// Scan and merge XDG autostart entries across explicit directories for a specific `locale`.
pub fn scan_autostart_entries_for_locale_in(
    system_dir: &Path,
    user_dir: &Path,
    locale: &str,
) -> Vec<AutostartEntry> {
    let prefer_zh = locale.trim().to_ascii_lowercase().starts_with("zh");
    let mut desktop_ids = BTreeSet::new();
    collect_autostart_desktop_ids(system_dir, &mut desktop_ids);
    collect_autostart_desktop_ids(user_dir, &mut desktop_ids);

    let mut out = Vec::new();
    for desktop_id in desktop_ids {
        let sys_path = system_dir.join(&desktop_id);
        let user_path = user_dir.join(&desktop_id);

        let sys_fields = if sys_path.is_file() {
            read_bounded_desktop_file(&sys_path).and_then(|c| parse_desktop_entry_fields(&c))
        } else {
            None
        };
        let user_fields = if !user_dir.as_os_str().is_empty() && user_path.is_file() {
            read_bounded_desktop_file(&user_path).and_then(|c| parse_desktop_entry_fields(&c))
        } else {
            None
        };

        let is_system_provided = sys_fields.is_some();
        let has_user_override = user_fields.is_some();
        if !is_system_provided && !has_user_override {
            continue;
        }

        let mut merged: HashMap<String, String> = sys_fields.unwrap_or_default();
        if let Some(uf) = user_fields {
            for (k, v) in uf {
                merged.insert(k, v);
            }
        }

        if let Some(entry_type) = merged.get("Type")
            && entry_type.trim() != "Application"
        {
            continue;
        }

        let exec = merged
            .get("Exec")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if exec.is_empty() {
            continue;
        }

        let stem = desktop_id.strip_suffix(".desktop").unwrap_or(&desktop_id);
        let name = resolve_localized_field(&merged, "Name", prefer_zh)
            .unwrap_or_else(|| stem.to_string());
        let comment = resolve_localized_field(&merged, "Comment", prefer_zh).unwrap_or_default();
        let icon = merged
            .get("Icon")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let enabled = fields_enabled_state(&merged);

        let (source_path, user_override_path) = if is_system_provided {
            (sys_path, has_user_override.then_some(user_path))
        } else {
            (user_path, None)
        };

        out.push(AutostartEntry {
            desktop_id,
            name,
            comment,
            icon,
            exec,
            enabled,
            is_system_provided,
            user_override_path,
            source_path,
        });
    }

    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.desktop_id.cmp(&b.desktop_id))
    });
    out
}

/// Enable or disable XDG autostart for `desktop_id` within explicit system & user autostart dirs.
///
/// Returns the resulting autostart enabled state (`Ok(true)` when enabled, `Ok(false)` when disabled).
pub fn set_app_autostart_in(
    desktop_id: &str,
    enabled: bool,
    app_entry: Option<&DesktopAppEntry>,
    system_autostart_dir: &Path,
    user_autostart_dir: &Path,
) -> Result<bool, SystemOpsError> {
    validate_desktop_id(desktop_id)?;

    let sys_path = system_autostart_dir.join(desktop_id);
    let user_path = user_autostart_dir.join(desktop_id);

    let sys_raw = if sys_path.is_file() {
        read_bounded_desktop_file(&sys_path)
    } else {
        None
    };
    let sys_fields = sys_raw.as_deref().and_then(parse_desktop_entry_fields);
    let sys_exists = sys_fields.is_some();

    if enabled {
        if let Some(sf) = sys_fields {
            let sys_default_enabled = fields_enabled_state(&sf);
            if user_path.is_file() {
                let user_raw = read_bounded_desktop_file(&user_path).unwrap_or_default();
                let user_fields = parse_desktop_entry_fields(&user_raw).unwrap_or_default();
                let user_has_custom_exec = user_fields
                    .get("Exec")
                    .is_some_and(|e| !e.trim().is_empty());
                if sys_default_enabled && !user_has_custom_exec {
                    fs::remove_file(&user_path)?;
                    return Ok(true);
                }
                let updated = upsert_desktop_autostart_flags(&user_raw, false, true);
                atomic_write_file(&user_path, updated.as_bytes(), 0o644)?;
                return Ok(true);
            }
            if sys_default_enabled {
                return Ok(true);
            }
            let base_raw = sys_raw.unwrap_or_default();
            let updated = upsert_desktop_autostart_flags(&base_raw, false, true);
            atomic_write_file(&user_path, updated.as_bytes(), 0o644)?;
            return Ok(true);
        }

        if user_path.is_file() {
            let user_raw = read_bounded_desktop_file(&user_path).unwrap_or_default();
            let user_fields = parse_desktop_entry_fields(&user_raw).unwrap_or_default();
            if user_fields
                .get("Exec")
                .is_some_and(|e| !e.trim().is_empty())
            {
                let updated = upsert_desktop_autostart_flags(&user_raw, false, true);
                atomic_write_file(&user_path, updated.as_bytes(), 0o644)?;
                return Ok(true);
            }
        }

        let Some(app) = app_entry else {
            return Err(SystemOpsError::Validation(format!(
                "cannot enable autostart for {desktop_id}: no existing autostart or DesktopAppEntry provided"
            )));
        };
        let rendered = render_new_autostart_desktop_file(app)?;
        atomic_write_file(&user_path, rendered.as_bytes(), 0o644)?;
        return Ok(true);
    }

    // Disabling autostart
    if sys_exists {
        let mask_override = "[Desktop Entry]\nType=Application\nHidden=true\nX-GNOME-Autostart-enabled=false\n";
        atomic_write_file(&user_path, mask_override.as_bytes(), 0o644)?;
    } else if user_path.exists() {
        fs::remove_file(&user_path)?;
    }
    Ok(false)
}

/// Enable or disable XDG autostart for `desktop_id` in `/etc/xdg/autostart` + `$XDG_CONFIG_HOME/autostart`.
///
/// Returns the resulting autostart enabled state (`Ok(true)` when enabled, `Ok(false)` when disabled).
pub fn set_app_autostart(
    desktop_id: &str,
    enabled: bool,
    app_entry: Option<&DesktopAppEntry>,
) -> Result<bool, SystemOpsError> {
    let sys_dir = default_system_autostart_dir();
    let user_dir = default_user_autostart_dir()?;
    set_app_autostart_in(desktop_id, enabled, app_entry, &sys_dir, &user_dir)
}

fn systemd_unit_active_sync(unit: &str) -> bool {
    if !command_in_path("systemctl") {
        return false;
    }
    Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Detect which host firewall backend (`ufw` or `firewalld`) is installed on the Arch system.
pub fn detect_installed_host_firewall() -> Option<HostFirewallBackend> {
    let has_ufw = command_in_path("ufw");
    let has_firewalld = command_in_path("firewalld")
        || command_in_path("firewall-cmd")
        || Path::new("/usr/lib/systemd/system/firewalld.service").is_file();

    if has_firewalld && systemd_unit_active_sync("firewalld.service") {
        return Some(HostFirewallBackend::Firewalld);
    }
    if has_ufw && systemd_unit_active_sync("ufw.service") {
        return Some(HostFirewallBackend::Ufw);
    }
    if has_ufw {
        Some(HostFirewallBackend::Ufw)
    } else if has_firewalld && command_in_path("systemctl") {
        Some(HostFirewallBackend::Firewalld)
    } else {
        None
    }
}

/// Build the exact `pkexec` argv for toggling `backend` (`ufw` or `firewalld`).
pub fn build_host_firewall_toggle_command(
    backend: HostFirewallBackend,
    enable: bool,
) -> Vec<String> {
    match (backend, enable) {
        (HostFirewallBackend::Ufw, true) => vec![
            "pkexec".into(),
            "ufw".into(),
            "--force".into(),
            "enable".into(),
        ],
        (HostFirewallBackend::Ufw, false) => {
            vec!["pkexec".into(), "ufw".into(), "disable".into()]
        }
        (HostFirewallBackend::Firewalld, true) => vec![
            "pkexec".into(),
            "systemctl".into(),
            "enable".into(),
            "--now".into(),
            "firewalld.service".into(),
        ],
        (HostFirewallBackend::Firewalld, false) => vec![
            "pkexec".into(),
            "systemctl".into(),
            "disable".into(),
            "--now".into(),
            "firewalld.service".into(),
        ],
    }
}

fn run_pkexec_command(program: &str, args: &[&str]) -> Result<(), SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged system operations".into(),
        ));
    }
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled".into(),
            ));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pkexec exited with status {code}")
        } else {
            stderr
        }));
    }
    Ok(())
}

/// Enable or disable the host firewall via Polkit (`ufw` or `firewalld`), dynamically choosing
/// whichever firewall backend is installed on the target Arch system.
pub fn toggle_host_firewall_via_polkit(enable: bool) -> Result<String, SystemOpsError> {
    let backend = detect_installed_host_firewall().ok_or_else(|| {
        SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )
    })?;

    match backend {
        HostFirewallBackend::Ufw => {
            if enable && !systemd_unit_active_sync("ufw.service") && command_in_path("systemctl") {
                // Ensure both UFW rules AND `ufw.service` become active/enabled in a single Polkit prompt.
                run_pkexec_command(
                    "pkexec",
                    &[
                        "/usr/bin/sh",
                        "-ec",
                        "ufw --force enable && systemctl enable --now ufw.service",
                    ],
                )?;
            } else {
                let argv = build_host_firewall_toggle_command(HostFirewallBackend::Ufw, enable);
                let arg_refs: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                run_pkexec_command(&argv[0], &arg_refs)?;
            }
            Ok(format!(
                "ufw {}",
                if enable { "enabled" } else { "disabled" }
            ))
        }
        HostFirewallBackend::Firewalld => {
            if !command_in_path("systemctl") {
                return Err(SystemOpsError::CommandFailed(
                    "systemctl is unavailable to control firewalld.service".into(),
                ));
            }
            let argv = build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, enable);
            let arg_refs: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
            run_pkexec_command(&argv[0], &arg_refs)?;
            Ok(format!(
                "firewalld {}",
                if enable { "enabled" } else { "disabled" }
            ))
        }
    }
}

/// Start or stop a strictly allowlisted container/virtualization systemd unit via Polkit (`pkexec`).
pub fn control_container_runtime_via_polkit(
    runtime_unit: &str,
    start: bool,
) -> Result<(), SystemOpsError> {
    if !ALLOWED_CONTAINER_RUNTIME_UNITS.contains(&runtime_unit) {
        return Err(SystemOpsError::Validation(format!(
            "container runtime unit '{runtime_unit}' is not in the allowlist"
        )));
    }
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable to control system services".into(),
        ));
    }
    let verb = if start { "start" } else { "stop" };
    run_pkexec_command("pkexec", &["systemctl", verb, runtime_unit])
}

/// Probe whether `podman.socket` is currently active without privilege escalation.
pub async fn probe_podman_socket_active() -> bool {
    systemctl_is_active("podman.socket", false).await
}

fn validate_arch_package_names(packages: &[String]) -> Result<Vec<String>, SystemOpsError> {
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
        if !clean_pkgs.iter().any(|existing| existing == p) {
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

fn resolve_terminal_exec_prefix() -> Vec<String> {
    if command_in_path("alacritty") {
        vec!["alacritty".into(), "-e".into()]
    } else if command_in_path("kitty") {
        vec!["kitty".into(), "--".into()]
    } else if command_in_path("foot") {
        vec!["foot".into(), "--".into()]
    } else if command_in_path("wezterm") {
        vec!["wezterm".into(), "start".into(), "--".into()]
    } else if command_in_path("ghostty") {
        vec!["ghostty".into(), "-e".into()]
    } else if command_in_path("konsole") {
        vec!["konsole".into(), "-e".into()]
    } else {
        vec!["alacritty".into(), "-e".into()]
    }
}

/// Build an interactive terminal command (`<term> sudo pacman -Rn -- <orphans...>`) for removing
/// an explicit list of orphan packages (strictly uses `-Rn`, never `-Rns`).
pub fn build_terminal_orphan_cleanup_command(
    orphans: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_names(orphans)?;
    let mut argv = resolve_terminal_exec_prefix();
    argv.extend([
        "sudo".into(),
        "pacman".into(),
        "-Rn".into(),
        "--".into(),
    ]);
    argv.extend(clean_pkgs);
    Ok(argv)
}

fn build_terminal_cache_clean_command_with(
    term_prefix: Vec<String>,
    has_paccache: bool,
) -> Result<Vec<String>, SystemOpsError> {
    if term_prefix.is_empty() {
        return Err(SystemOpsError::Validation(
            "terminal command prefix cannot be empty".into(),
        ));
    }
    let mut argv = term_prefix;
    if has_paccache {
        argv.extend(["sudo".into(), "paccache".into(), "-rk2".into()]);
    } else {
        argv.extend(["sudo".into(), "pacman".into(), "-Sc".into()]);
    }
    Ok(argv)
}

/// Build an interactive terminal command for safely pruning old pacman package cache entries
/// (`sudo paccache -rk2` when `paccache` is installed, otherwise `sudo pacman -Sc`).
pub fn build_terminal_cache_clean_command() -> Result<Vec<String>, SystemOpsError> {
    build_terminal_cache_clean_command_with(
        resolve_terminal_exec_prefix(),
        command_in_path("paccache"),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct TempAutostartDirs {
        root: PathBuf,
        system_dir: PathBuf,
        user_dir: PathBuf,
    }

    impl TempAutostartDirs {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = env::temp_dir().join(format!(
                "selandia-autostart-test-{label}-{}-{}-{seq}",
                std::process::id(),
                current_unix_ms()
            ));
            let system_dir = root.join("etc/xdg/autostart");
            let user_dir = root.join("home/.config/autostart");
            fs::create_dir_all(&system_dir).unwrap();
            fs::create_dir_all(&user_dir).unwrap();
            Self {
                root,
                system_dir,
                user_dir,
            }
        }
    }

    impl Drop for TempAutostartDirs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn sample_app(desktop_id: &str) -> DesktopAppEntry {
        DesktopAppEntry {
            desktop_id: desktop_id.into(),
            desktop_path: PathBuf::from(format!("/usr/share/applications/{desktop_id}")),
            name_en: "Alacritty".into(),
            name_zh: Some("Alacritty 终端".into()),
            generic_name: Some("Terminal".into()),
            comment_en: Some("GPU accelerated terminal".into()),
            comment_zh: Some("GPU 加速终端".into()),
            icon: Some("Alacritty".into()),
            exec_raw: "alacritty".into(),
            exec_argv: vec!["alacritty".into()],
            working_dir: None,
            terminal: false,
            categories: vec!["System".into()],
            keywords: vec![],
            startup_wm_class: Some("Alacritty".into()),
            prefers_dgpu: false,
        }
    }

    #[test]
    fn desktop_id_validation_rejects_traversal_and_invalid_names() {
        assert!(validate_desktop_id("org.fcitx.Fcitx5.desktop").is_ok());
        assert!(validate_desktop_id("Alacritty.desktop").is_ok());

        for bad in [
            "",
            " ",
            ".desktop",
            "../evil.desktop",
            "sub/evil.desktop",
            "sub\\evil.desktop",
            "foo.txt",
            "foo.desktop ",
            " foo.desktop",
            "evil\n.desktop",
            "evil\0.desktop",
        ] {
            assert!(
                validate_desktop_id(bad).is_err(),
                "expected invalid desktop_id to fail: {bad:?}"
            );
        }
    }

    #[test]
    fn autostart_merge_localization_masking_and_user_lifecycle_work_in_isolated_dirs() {
        let dirs = TempAutostartDirs::new("merge");

        let sys_fcitx = "\
[Desktop Entry]
Type=Application
Name=Fcitx 5
Name[zh_CN]=Fcitx 5 输入法
Comment=Input Method
Comment[zh_CN]=中文输入法守护进程
Icon=org.fcitx.Fcitx5
Exec=/usr/bin/fcitx5
NoDisplay=true

[Desktop Action Config]
Name=Configure
Exec=/usr/bin/fcitx5-configtool
";
        fs::write(dirs.system_dir.join("org.fcitx.Fcitx5.desktop"), sys_fcitx).unwrap();

        let sys_disabled = "\
[Desktop Entry]
Type=Application
Name=Disabled Tool
Exec=/usr/bin/disabled-tool
X-GNOME-Autostart-enabled=false
";
        fs::write(dirs.system_dir.join("disabled.desktop"), sys_disabled).unwrap();

        // User-only entry initially disabled via X-GNOME-Autostart-enabled=false
        let user_custom = "\
[Desktop Entry]
Type=Application
Name=Custom Tray
Name[zh_CN]=自定义托盘
Exec=/usr/bin/custom-tray --minimized
Icon=custom-tray
X-GNOME-Autostart-enabled=false
";
        fs::write(dirs.user_dir.join("custom-tray.desktop"), user_custom).unwrap();

        // Dangling user-only Hidden=true stub without Exec must be ignored gracefully
        fs::write(
            dirs.user_dir.join("removed-pkg.desktop"),
            "[Desktop Entry]\nType=Application\nHidden=true\n",
        )
        .unwrap();

        // 1. Localized scan (zh_CN vs en_US)
        let zh_entries = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "zh_CN",
        );
        assert_eq!(zh_entries.len(), 3);
        let fcitx_zh = zh_entries
            .iter()
            .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
            .unwrap();
        assert_eq!(fcitx_zh.name, "Fcitx 5 输入法");
        assert_eq!(fcitx_zh.comment, "中文输入法守护进程");
        assert_eq!(fcitx_zh.icon.as_deref(), Some("org.fcitx.Fcitx5"));
        assert_eq!(fcitx_zh.exec, "/usr/bin/fcitx5");
        assert!(fcitx_zh.enabled);
        assert!(fcitx_zh.is_system_provided);
        assert_eq!(fcitx_zh.user_override_path, None);

        let en_entries = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "en_US",
        );
        let fcitx_en = en_entries
            .iter()
            .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
            .unwrap();
        assert_eq!(fcitx_en.name, "Fcitx 5");
        assert_eq!(fcitx_en.comment, "Input Method");

        let sys_dis = zh_entries
            .iter()
            .find(|e| e.desktop_id == "disabled.desktop")
            .unwrap();
        assert!(!sys_dis.enabled);

        // 2. Disable system-provided entry -> writes Hidden=true + X-GNOME-Autostart-enabled=false override
        let res = set_app_autostart_in(
            "org.fcitx.Fcitx5.desktop",
            false,
            None,
            &dirs.system_dir,
            &dirs.user_dir,
        )
        .unwrap();
        assert!(!res);
        let user_override = dirs.user_dir.join("org.fcitx.Fcitx5.desktop");
        assert!(user_override.is_file());
        let override_txt = fs::read_to_string(&user_override).unwrap();
        assert!(override_txt.contains("Hidden=true"));
        assert!(override_txt.contains("X-GNOME-Autostart-enabled=false"));

        let after_disable = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "zh_CN",
        );
        let fcitx_masked = after_disable
            .iter()
            .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
            .unwrap();
        assert!(!fcitx_masked.enabled);
        assert!(fcitx_masked.is_system_provided);
        assert_eq!(fcitx_masked.name, "Fcitx 5 输入法");
        assert_eq!(fcitx_masked.user_override_path.as_deref(), Some(user_override.as_path()));

        // 3. Re-enable system-provided entry -> removes masking override cleanly
        let res = set_app_autostart_in(
            "org.fcitx.Fcitx5.desktop",
            true,
            None,
            &dirs.system_dir,
            &dirs.user_dir,
        )
        .unwrap();
        assert!(res);
        assert!(!user_override.exists());
        let after_reenable = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "zh_CN",
        );
        assert!(
            after_reenable
                .iter()
                .find(|e| e.desktop_id == "org.fcitx.Fcitx5.desktop")
                .unwrap()
                .enabled
        );

        // 4. Enable system-provided entry that was disabled by default -> creates complete user override
        assert!(
            set_app_autostart_in(
                "disabled.desktop",
                true,
                None,
                &dirs.system_dir,
                &dirs.user_dir
            )
            .unwrap()
        );
        let after_sys_override = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "en_US",
        );
        let dis_enabled = after_sys_override
            .iter()
            .find(|e| e.desktop_id == "disabled.desktop")
            .unwrap();
        assert!(dis_enabled.enabled);
        assert!(dis_enabled.user_override_path.is_some());
        let sys_ov_txt = fs::read_to_string(dirs.user_dir.join("disabled.desktop")).unwrap();
        assert!(sys_ov_txt.contains("Exec=/usr/bin/disabled-tool"));
        assert!(sys_ov_txt.contains("Hidden=false"));
        assert!(sys_ov_txt.contains("X-GNOME-Autostart-enabled=true"));

        // 5. Re-enable existing user-only entry preserves Name/Exec/Icon
        assert!(
            set_app_autostart_in(
                "custom-tray.desktop",
                true,
                None,
                &dirs.system_dir,
                &dirs.user_dir
            )
            .unwrap()
        );
        let custom_txt = fs::read_to_string(dirs.user_dir.join("custom-tray.desktop")).unwrap();
        assert!(custom_txt.contains("Exec=/usr/bin/custom-tray --minimized"));
        assert!(custom_txt.contains("X-GNOME-Autostart-enabled=true"));

        // 6. Enable new DesktopAppEntry & then disable user-only entry (deletes user file)
        let alacritty = sample_app("Alacritty.desktop");
        assert!(
            set_app_autostart_in(
                "Alacritty.desktop",
                true,
                Some(&alacritty),
                &dirs.system_dir,
                &dirs.user_dir
            )
            .unwrap()
        );
        let after_add = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "zh_CN",
        );
        let ala_entry = after_add
            .iter()
            .find(|e| e.desktop_id == "Alacritty.desktop")
            .unwrap();
        assert!(ala_entry.enabled);
        assert!(!ala_entry.is_system_provided);
        assert_eq!(ala_entry.name, "Alacritty 终端");
        assert_eq!(ala_entry.icon.as_deref(), Some("Alacritty"));

        assert!(
            !set_app_autostart_in(
                "Alacritty.desktop",
                false,
                None,
                &dirs.system_dir,
                &dirs.user_dir
            )
            .unwrap()
        );
        assert!(!dirs.user_dir.join("Alacritty.desktop").exists());
        let after_del = scan_autostart_entries_for_locale_in(
            &dirs.system_dir,
            &dirs.user_dir,
            "zh_CN",
        );
        assert!(after_del.iter().all(|e| e.desktop_id != "Alacritty.desktop"));
    }

    #[test]
    fn firewall_container_allowlist_and_maintenance_commands_enforce_safety() {
        assert_eq!(
            build_host_firewall_toggle_command(HostFirewallBackend::Ufw, true),
            vec!["pkexec", "ufw", "--force", "enable"]
        );
        assert_eq!(
            build_host_firewall_toggle_command(HostFirewallBackend::Ufw, false),
            vec!["pkexec", "ufw", "disable"]
        );
        assert_eq!(
            build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, true),
            vec!["pkexec", "systemctl", "enable", "--now", "firewalld.service"]
        );
        assert_eq!(
            build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, false),
            vec!["pkexec", "systemctl", "disable", "--now", "firewalld.service"]
        );

        // Container unit allowlist rejects arbitrary units before ever touching pkexec
        assert!(control_container_runtime_via_polkit("sshd.service", true).is_err());
        assert!(control_container_runtime_via_polkit("../docker.service", true).is_err());
        assert!(control_container_runtime_via_polkit("docker.service;rm", false).is_err());

        // Orphan cleanup command uses `-Rn --` (NEVER `-Rns`) and rejects flag injection
        assert!(build_terminal_orphan_cleanup_command(&[]).is_err());
        assert!(
            build_terminal_orphan_cleanup_command(&["--noconfirm".to_string()]).is_err()
        );
        assert!(
            build_terminal_orphan_cleanup_command(&["foo;rm -rf /".to_string()]).is_err()
        );
        let orphan_cmd = build_terminal_orphan_cleanup_command(&[
            "libfoo".to_string(),
            "libbar".to_string(),
            "libfoo".to_string(),
        ])
        .unwrap();
        assert!(orphan_cmd.contains(&"pacman".to_string()));
        assert!(orphan_cmd.contains(&"-Rn".to_string()));
        assert!(!orphan_cmd.iter().any(|a| a.contains("-Rns")));
        assert_eq!(
            orphan_cmd.iter().filter(|a| a.as_str() == "libfoo").count(),
            1
        );

        let paccache_cmd = build_terminal_cache_clean_command_with(
            vec!["alacritty".into(), "-e".into()],
            true,
        )
        .unwrap();
        assert_eq!(
            paccache_cmd,
            vec!["alacritty", "-e", "sudo", "paccache", "-rk2"]
        );

        let pacman_sc_cmd = build_terminal_cache_clean_command_with(
            vec!["kitty".into(), "--".into()],
            false,
        )
        .unwrap();
        assert_eq!(
            pacman_sc_cmd,
            vec!["kitty", "--", "sudo", "pacman", "-Sc"]
        );
        assert!(build_terminal_cache_clean_command().is_ok());
    }
}
