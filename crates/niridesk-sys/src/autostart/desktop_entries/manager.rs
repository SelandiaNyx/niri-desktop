//! Merged Freedesktop XDG Autostart scanner and transactional per-app enable/disable logic.
//!
//! - **What this file owns**: `scan_autostart_entries`, `scan_autostart_entries_in`,
//!   `scan_autostart_entries_for_locale`, `scan_autostart_entries_for_locale_in`,
//!   `set_app_autostart`, and `set_app_autostart_in`.
//! - **Explicitly does NOT own**: Low-level path/IO/sanitization helpers (`io_and_paths.rs`) or
//!   INI parsing/rendering (`ini_codec.rs`).
//! - **Fault-isolation invariants**:
//!   - User overrides shadow system keys without mutating `/etc/xdg/autostart`.
//!   - Every returned `name`, `comment`, `icon`, and `exec` is sanitized against control, NUL,
//!     and Unicode Bidi characters; entries whose `Exec` is empty after sanitization are skipped.
//!   - All writes go through symlink-rejecting atomic rename (`io_and_paths::atomic_write_file`).

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use niridesk_ipc::UiLocale;

use super::AutostartEntry;
use super::ini_codec::{
    fields_enabled_state, parse_desktop_entry_fields, render_new_autostart_desktop_file,
    resolve_localized_field, upsert_desktop_autostart_flags,
};
use super::io_and_paths::{
    atomic_write_file, collect_autostart_desktop_ids, default_system_autostart_dir,
    default_user_autostart_dir, read_bounded_desktop_file, sanitize_desktop_value,
    validate_desktop_id,
};
use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::SystemOpsError;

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

        let sys_fields =
            read_bounded_desktop_file(&sys_path).and_then(|c| parse_desktop_entry_fields(&c));
        let user_fields = if !user_dir.as_os_str().is_empty() {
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
            .map(|s| sanitize_desktop_value(s))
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
            .map(|s| sanitize_desktop_value(s))
            .filter(|s| !s.is_empty());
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

    let sys_raw = read_bounded_desktop_file(&sys_path);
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
                    .is_some_and(|e| !sanitize_desktop_value(e).is_empty());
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
                .is_some_and(|e| !sanitize_desktop_value(e).is_empty())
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
    } else if fs::symlink_metadata(&user_path).is_ok() {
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
