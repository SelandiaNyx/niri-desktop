//! Merged Freedesktop XDG Autostart scanner and transactional per-app toggle logic.
//!
//! - **What this file owns**: `AutostartEntry`, `default_{system,user}_autostart_dir`,
//!   `validate_desktop_id`, bounded `.desktop` parsing/localization/rendering,
//!   `scan_autostart_entries*`, and `set_app_autostart*`.
//! - **Explicitly does NOT own**: Host firewall, container service Polkit controls, or terminal
//!   maintenance commands (`system_controls.rs`).

use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use niridesk_ipc::UiLocale;
use serde::{Deserialize, Serialize};

use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::SystemOpsError;

const MAX_AUTOSTART_FILE_BYTES: usize = 256 * 1024;
const SYSTEM_AUTOSTART_DIR: &str = "/etc/xdg/autostart";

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

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, true)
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
        let mask_override =
            "[Desktop Entry]\nType=Application\nHidden=true\nX-GNOME-Autostart-enabled=false\n";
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
