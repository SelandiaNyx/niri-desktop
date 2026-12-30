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
//!   - All writes go through symlink-rejecting atomic rename (`managed_file::replace`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use niridesk_ipc::UiLocale;

pub(super) use super::conditions::login_restriction;
use super::evidence::{
    AutostartCreation, Launcher, Receipt, Review, Source, confirm_launcher, conflict,
};
use super::ini_codec::{
    checked_fields, fields_enabled_state, parse_desktop_entry_fields,
    render_new_autostart_desktop_file, resolve_localized_field, upsert_desktop_autostart_flags,
};
use super::io_and_paths::{
    collect_autostart_desktop_ids, default_system_autostart_dir, default_user_autostart_dir,
    sanitize_desktop_value,
};
use super::transaction::{Expected, Target};
use super::{AutostartEntry, AutostartRestriction, transaction};
use crate::apps_and_store::{DesktopAppEntry, xdg_application_dirs};
use crate::system_ops::SystemOpsError;

/// Scan and merge XDG autostart entries across `system_dir` and `user_dir` using the active
/// POSIX environment locale (`LC_ALL` -> `LC_MESSAGES` -> `LANG`).
pub fn scan_autostart_entries_in(system_dir: &Path, user_dir: &Path) -> Vec<AutostartEntry> {
    scan_autostart_entries_for_locale_in(system_dir, user_dir, UiLocale::from_env().as_code())
}

fn system_dirs() -> Vec<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_DIRS").unwrap_or_default();
    let dirs: Vec<_> = std::env::split_paths(&config)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("autostart"))
        .collect();
    if dirs.is_empty() {
        vec![default_system_autostart_dir()]
    } else {
        dirs
    }
}

pub fn scan_autostart_entries() -> Vec<AutostartEntry> {
    scan_autostart_entries_for_locale(UiLocale::from_env().as_code())
}

pub fn scan_autostart_entries_for_locale(locale: &str) -> Vec<AutostartEntry> {
    let user = default_user_autostart_dir().unwrap_or_default();
    scan(&system_dirs(), &user, locale)
}

pub fn scan_autostart_entries_for_locale_in(
    system_dir: &Path,
    user_dir: &Path,
    locale: &str,
) -> Vec<AutostartEntry> {
    scan(&[system_dir.to_path_buf()], user_dir, locale)
}

pub(super) fn scan(dirs: &[PathBuf], user_dir: &Path, locale: &str) -> Vec<AutostartEntry> {
    let prefer_zh = locale.trim().to_ascii_lowercase().starts_with("zh");
    let mut ids = BTreeSet::new();
    for dir in dirs {
        collect_autostart_desktop_ids(dir, &mut ids);
    }
    collect_autostart_desktop_ids(user_dir, &mut ids);
    let desktop = super::conditions::desktop();

    let mut out = Vec::new();
    for desktop_id in ids {
        let system = Source::system(dirs, &desktop_id);
        let provider = system.as_ref().ok().and_then(Option::as_ref);
        let sys_fields = provider.and_then(|s| parse_desktop_entry_fields(&s.text));
        let user_path = user_dir.join(&desktop_id);
        let user = if user_dir.as_os_str().is_empty() {
            None
        } else {
            match Source::read(user_path.clone()) {
                Ok(user) => user,
                Err(_) => continue,
            }
        };
        let linked = user.as_ref().is_some_and(|s| s.linked);
        let user_fields = user
            .as_ref()
            .and_then(|s| parse_desktop_entry_fields(&s.text));
        if user.is_some() && user_fields.is_none() {
            continue;
        }
        let Some(active) = user_fields.as_ref().or(sys_fields.as_ref()) else {
            continue;
        };
        if active.get("Type").is_some_and(|t| t != "Application") {
            continue;
        }

        // A mask doesn't carry a command. Borrow *display* metadata only to make the
        // disabled system row recognizable. Never inherit Hidden, Exec or localized names
        // for a real override. The systemd generator reads just the first matching file.
        let enabled = fields_enabled_state(active);
        let fields = if !enabled && !active.contains_key("Exec") {
            let Some(sys) = sys_fields.as_ref() else {
                continue;
            };
            sys
        } else {
            active
        };
        let exec = fields
            .get("Exec")
            .map(|s| sanitize_desktop_value(&s.replace('\t', " ")))
            .unwrap_or_default();
        if exec.is_empty() {
            continue;
        }
        let stem = desktop_id.strip_suffix(".desktop").unwrap_or(&desktop_id);
        let name =
            resolve_localized_field(fields, "Name", prefer_zh).unwrap_or_else(|| stem.to_string());
        let comment = resolve_localized_field(fields, "Comment", prefer_zh).unwrap_or_default();
        let icon = fields
            .get("Icon")
            .map(|s| sanitize_desktop_value(s))
            .filter(|s| !s.is_empty());
        let is_system_provided = sys_fields.is_some();
        let user_override_path =
            (is_system_provided && user_fields.is_some()).then(|| user_path.clone());
        let source_path = provider
            .filter(|_| is_system_provided)
            .map_or_else(|| user_path.clone(), |s| s.path.clone());
        let image = user.as_ref().and_then(Source::user_image);
        // Display even untrusted or malformed rows, but never grant a command match or
        // an undo capability based on lossy display fields.
        let mut review = if !user_dir.is_absolute() || (user.is_some() && image.is_none()) {
            None
        } else {
            Review::capture(&user_path, image.as_ref(), provider)
                .ok()
                .flatten()
        };
        if let Some(review) = &mut review {
            review.undo = transaction::undo_key(user_dir, &desktop_id, &image, &system);
        }
        let restriction = if linked {
            Some(AutostartRestriction::LinkedFile)
        } else {
            login_restriction(fields, &desktop)
        };
        out.push(AutostartEntry {
            can_undo: review.as_ref().is_some_and(|r| r.undo.is_some()),
            review,
            restriction,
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
    out.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.desktop_id.clone()));
    out
}

const MASK: &str =
    "[Desktop Entry]\nType=Application\nHidden=true\nX-GNOME-Autostart-enabled=false\n";

/// Only remove a minimal mask. A file containing custom keys, comments or extra sections
/// is not disposable, even when the user did not give it an Exec key.
pub(super) fn is_mask(raw: &str) -> bool {
    let mut fields = raw.lines().map(str::trim).filter(|s| !s.is_empty());
    fields.clone().any(|s| s == "Hidden=true")
        && fields.all(|s| {
            matches!(
                s,
                "[Desktop Entry]"
                    | "Type=Application"
                    | "Hidden=true"
                    | "X-GNOME-Autostart-enabled=false"
            )
        })
}

pub(super) fn plan_update(
    current: Option<&str>,
    system: Option<&str>,
    enabled: bool,
    app: Option<(&DesktopAppEntry, &Launcher)>,
) -> Result<Option<String>, SystemOpsError> {
    let invalid = || SystemOpsError::Validation("autostart entry has no usable command".into());
    if let Some(raw) = current {
        let fields = checked_fields(raw)?;
        if fields.contains_key("Exec") {
            if fields_enabled_state(&fields) == enabled && (!enabled || fields.contains_key("Type"))
            {
                return Ok(Some(raw.to_owned()));
            }
            return Ok(Some(upsert_desktop_autostart_flags(raw, !enabled, enabled)));
        }
        if !is_mask(raw) {
            return Err(invalid());
        }
        if !enabled {
            return Ok(Some(raw.to_owned()));
        }
    }
    if let Some(sys) = system {
        let fields = checked_fields(sys)?;
        if !fields.contains_key("Exec") {
            return Err(invalid());
        }
        if fields_enabled_state(&fields) == enabled && (!enabled || fields.contains_key("Type")) {
            return Ok(None);
        }
        if enabled {
            return Ok(Some(upsert_desktop_autostart_flags(sys, false, true)));
        }
        return Ok(Some(MASK.to_owned()));
    }
    if !enabled {
        return Ok(None);
    }
    if current.is_some() {
        return Err(invalid());
    }
    let (app, launcher) = app.ok_or_else(invalid)?;
    let mut text = render_new_autostart_desktop_file(app)?;
    text.push_str(launcher.checks()?);
    checked_fields(&text)?;
    Ok(Some(text))
}

fn set_in_dirs(
    id: &str,
    enabled: bool,
    app: Option<&DesktopAppEntry>,
    dirs: &[PathBuf],
    user: &Path,
    launchers: &[PathBuf],
) -> Result<bool, SystemOpsError> {
    Target {
        id,
        dirs,
        user,
        app,
        launchers,
        expected: Expected::Latest,
    }
    .set(enabled)?;
    Ok(enabled)
}

pub fn set_app_autostart_in(
    desktop_id: &str,
    enabled: bool,
    app_entry: Option<&DesktopAppEntry>,
    system_autostart_dir: &Path,
    user_autostart_dir: &Path,
) -> Result<bool, SystemOpsError> {
    // Isolated caller supplies its own trees. Never consult the session's global
    // launcher roots from the explicit-directory variant.
    let launchers: Vec<_> = app_entry
        .and_then(|app| app.desktop_path.parent())
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    set_in_dirs(
        desktop_id,
        enabled,
        app_entry,
        &[system_autostart_dir.to_path_buf()],
        user_autostart_dir,
        &launchers,
    )
}

pub fn set_app_autostart(
    desktop_id: &str,
    enabled: bool,
    app_entry: Option<&DesktopAppEntry>,
) -> Result<bool, SystemOpsError> {
    set_in_dirs(
        desktop_id,
        enabled,
        app_entry,
        &system_dirs(),
        &default_user_autostart_dir()?,
        &xdg_application_dirs(),
    )
}

/// Restore the exact prior user file (or absence) only if the last write is still current.
pub fn undo_app_autostart_in(
    desktop_id: &str,
    system_dir: &Path,
    user_dir: &Path,
) -> Result<(), SystemOpsError> {
    Target {
        id: desktop_id,
        dirs: &[system_dir.to_path_buf()],
        user: user_dir,
        app: None,
        launchers: &[],
        expected: Expected::Latest,
    }
    .undo()
    .map(|_| ())
}

pub fn undo_app_autostart(desktop_id: &str) -> Result<(), SystemOpsError> {
    Target {
        id: desktop_id,
        dirs: &system_dirs(),
        user: &default_user_autostart_dir()?,
        app: None,
        launchers: &[],
        expected: Expected::Latest,
    }
    .undo()
    .map(|_| ())
}

impl AutostartCreation {
    /// Worker-only. Check the actual winning launcher and absence of any
    /// login rule, including a malformed file that the list cannot display.
    pub fn inspect(app: &DesktopAppEntry) -> Result<Self, SystemOpsError> {
        let id = &app.desktop_id;
        super::validate_desktop_id(id)?;
        let user = default_user_autostart_dir()?.join(id);
        if Source::read(user.clone())?.is_some() || Source::system(&system_dirs(), id)?.is_some() {
            return Err(conflict());
        }
        confirm_launcher(id, &user, app, &xdg_application_dirs())?.preview()
    }

    /// Bind the click to the exact file reviewed by the application sheet.
    /// Conditions live outside DesktopAppEntry and can change even when its
    /// public name, argv and path are byte-for-byte identical.
    pub fn create_for(&self, app: &DesktopAppEntry) -> Result<Receipt, SystemOpsError> {
        Target {
            id: &app.desktop_id,
            dirs: &system_dirs(),
            user: &default_user_autostart_dir()?,
            app: Some(app),
            launchers: &xdg_application_dirs(),
            expected: Expected::Creation(self),
        }
        .set(true)
    }
}

impl AutostartEntry {
    /// Both views pass the row that was actually displayed. A stale scan must never
    /// apply its switch to another command that appeared under the same filename.
    pub fn set_reviewed(
        &self,
        enabled: bool,
        app: Option<&DesktopAppEntry>,
    ) -> Result<Receipt, SystemOpsError> {
        Target {
            id: &self.desktop_id,
            dirs: &system_dirs(),
            user: &default_user_autostart_dir()?,
            app,
            launchers: &xdg_application_dirs(),
            expected: Expected::Seen(self.review.as_ref().ok_or_else(conflict)?),
        }
        .set(enabled)
    }

    pub fn undo_reviewed(&self, app: Option<&DesktopAppEntry>) -> Result<Receipt, SystemOpsError> {
        Target {
            id: &self.desktop_id,
            dirs: &system_dirs(),
            user: &default_user_autostart_dir()?,
            app,
            launchers: &xdg_application_dirs(),
            expected: Expected::Seen(self.review.as_ref().ok_or_else(conflict)?),
        }
        .undo()
    }

    pub fn create_for(app: &DesktopAppEntry) -> Result<Receipt, SystemOpsError> {
        Target {
            id: &app.desktop_id,
            dirs: &system_dirs(),
            user: &default_user_autostart_dir()?,
            app: Some(app),
            launchers: &xdg_application_dirs(),
            expected: Expected::Absent,
        }
        .set(true)
    }
}
