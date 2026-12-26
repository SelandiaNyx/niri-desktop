//! Desktop Appearance Snapshot Probing & Live Apply Helpers (`desktop_appearance::apply`).
//!
//! - **What this file owns**: Aggregating fonts, icon/cursor themes, GTK3/GTK4 `settings.ini`,
//!   `gsettings`, and `conf/input.kdl` into [`DesktopAppearanceSnapshot`], and applying UI font,
//!   mono font, icon theme, and cursor theme/size with `niri validate -c` gating.
//! - **Explicitly does NOT touch**: Never panics when `gsettings` or `niri` is absent; reports
//!   warnings cleanly and degrades gracefully.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::fs_safe::{effective_uid, lookup_effective_user_passwd};
use crate::niri::{NiriAction, NiriClient, atomic_write_kdl_validated};
use crate::polkit::SANITIZED_PKEXEC_PATH;
use crate::system_ops::{
    AppearanceConfigFile, InputSettingsKdl, SystemOpsError, command_in_path,
};

use super::GSETTINGS_TIMEOUT;
use super::discovery::{
    discover_icon_and_cursor_themes, probe_font_catalog, run_bounded_stdout, visible_icon_themes,
};
use super::gtk_and_kdl::{
    format_gtk_font_name, patch_input_kdl_cursor, read_gtk_settings_ini_at, split_gtk_font_name,
    write_gtk_settings_ini_at,
};
use super::types_and_validation::{
    DesktopAppearanceApplyOutcome, DesktopAppearanceSnapshot, default_gtk_settings_paths,
    validate_cursor_size, validate_font_family_name, validate_font_size_pt, validate_theme_id,
};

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

fn validated_dbus_addr() -> Option<OsString> {
    env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_dbus_addr(v))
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

fn build_gsettings_set_cmd_with(
    bin: &Path,
    key: &str,
    value: &str,
    xdg_runtime_dir: Option<&OsStr>,
    dbus_addr: Option<&OsStr>,
    home_dir: Option<&OsStr>,
) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["set", "org.gnome.desktop.interface", key, value])
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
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

async fn set_gnome_interface_gsetting(key: &str, value: &str) -> bool {
    let Some(bin) = resolve_bin_in_path("gsettings") else {
        return false;
    };
    let xdg_runtime_dir = validated_runtime_dir();
    let dbus_addr = validated_dbus_addr();
    let home_dir = validated_home_dir();
    let mut cmd = build_gsettings_set_cmd_with(
        &bin,
        key,
        value,
        xdg_runtime_dir.as_deref(),
        dbus_addr.as_deref(),
        home_dir.as_deref(),
    );
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    match tokio::time::timeout(GSETTINGS_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(_)) => false,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(REAP_GRACE_TIMEOUT, child.wait()).await;
            false
        }
    }
}

async fn get_gnome_interface_gsetting(key: &str) -> Option<String> {
    let raw = run_bounded_stdout(
        "gsettings",
        &["get", "org.gnome.desktop.interface", key],
        GSETTINGS_TIMEOUT,
    )
    .await?;
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(trimmed)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

/// Probe fonts, XDG icon/cursor themes, GTK3/GTK4 `settings.ini`, `gsettings`, and Niri
/// `conf/input.kdl` into a single consistent [`DesktopAppearanceSnapshot`].
pub async fn probe_desktop_appearance_snapshot(niri_dir: &Path) -> DesktopAppearanceSnapshot {
    let input_kdl_path = niri_dir.join("conf/input.kdl");
    let gtk_paths = default_gtk_settings_paths();
    let app_cfg_path = AppearanceConfigFile::default_path();

    let (fonts, (icon_themes, cursor_themes), gtk3_settings, gtk4_settings, input_kdl_opt, app_cfg) =
        tokio::join!(
            probe_font_catalog(),
            async {
                tokio::task::spawn_blocking(discover_icon_and_cursor_themes)
                    .await
                    .unwrap_or_default()
            },
            async {
                gtk_paths
                    .as_ref()
                    .map(|(g3, _)| read_gtk_settings_ini_at(g3))
                    .unwrap_or_default()
            },
            async {
                gtk_paths
                    .as_ref()
                    .map(|(_, g4)| read_gtk_settings_ini_at(g4))
                    .unwrap_or_default()
            },
            async {
                if input_kdl_path.is_file() {
                    InputSettingsKdl::load_from(&input_kdl_path).ok()
                } else {
                    None
                }
            },
            async { AppearanceConfigFile::load_from(&app_cfg_path) },
        );

    let gsettings_available = command_in_path("gsettings");
    let (gs_font, gs_mono, gs_icon, gs_cursor, gs_cursor_sz) = if gsettings_available {
        tokio::join!(
            get_gnome_interface_gsetting("font-name"),
            get_gnome_interface_gsetting("monospace-font-name"),
            get_gnome_interface_gsetting("icon-theme"),
            get_gnome_interface_gsetting("cursor-theme"),
            get_gnome_interface_gsetting("cursor-size"),
        )
    } else {
        (None, None, None, None, None)
    };

    let (gtk_ui_family, gtk_ui_size) = gtk4_settings
        .font_name
        .as_deref()
        .or(gtk3_settings.font_name.as_deref())
        .or(gs_font.as_deref())
        .map(split_gtk_font_name)
        .unwrap_or_default();

    let effective_ui_font_family = if !gtk_ui_family.is_empty() {
        gtk_ui_family
    } else if !app_cfg.font.trim().is_empty()
        && fonts.ui_fonts.iter().any(|f| f == app_cfg.font.trim())
    {
        app_cfg.font.trim().to_string()
    } else {
        fonts.ui_fonts.first().cloned().unwrap_or_default()
    };
    let effective_ui_font_size_pt = gtk_ui_size.unwrap_or(10).clamp(6, 48);

    let (gs_mono_family, gs_mono_size) = gs_mono
        .as_deref()
        .map(split_gtk_font_name)
        .unwrap_or_default();
    let effective_mono_font_family = if !gs_mono_family.is_empty() {
        gs_mono_family
    } else if !app_cfg.mono_font.trim().is_empty()
        && fonts.mono_fonts.iter().any(|f| f == app_cfg.mono_font.trim())
    {
        app_cfg.mono_font.trim().to_string()
    } else {
        fonts.mono_fonts.first().cloned().unwrap_or_default()
    };
    let effective_mono_font_size_pt = gs_mono_size
        .unwrap_or_else(|| (app_cfg.mono_size.round() as u32).clamp(6, 48))
        .clamp(6, 48);

    let visible_icons = visible_icon_themes(&icon_themes, None);
    let effective_icon_theme = gtk4_settings
        .icon_theme_name
        .as_deref()
        .or(gtk3_settings.icon_theme_name.as_deref())
        .or(gs_icon.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| visible_icons.first().map(|t| t.id.clone()))
        .unwrap_or_default();

    let effective_cursor_theme = input_kdl_opt
        .as_ref()
        .map(|k| k.xcursor_theme.trim())
        .filter(|s| !s.is_empty())
        .or(gtk4_settings.cursor_theme_name.as_deref())
        .or(gtk3_settings.cursor_theme_name.as_deref())
        .or(gs_cursor.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| cursor_themes.first().map(|t| t.id.clone()))
        .unwrap_or_default();

    let effective_cursor_size = input_kdl_opt
        .as_ref()
        .map(|k| k.xcursor_size)
        .or(gtk4_settings.cursor_theme_size)
        .or(gtk3_settings.cursor_theme_size)
        .or_else(|| gs_cursor_sz.as_deref().and_then(|s| s.parse::<u32>().ok()))
        .unwrap_or(24)
        .clamp(16, 96);

    DesktopAppearanceSnapshot {
        fonts,
        icon_themes,
        cursor_themes,
        gtk3_settings,
        gtk4_settings,
        effective_ui_font_family,
        effective_ui_font_size_pt,
        effective_mono_font_family,
        effective_mono_font_size_pt,
        effective_icon_theme,
        effective_cursor_theme,
        effective_cursor_size,
        gsettings_available,
        gsettings_monospace_font: gs_mono,
    }
}

/// Apply UI sans-serif font family & size across GTK3/GTK4 `settings.ini`, `gsettings`, and
/// `appearance.json` (`font` key only, preserving `font_size` baseline).
pub async fn apply_ui_font(
    family: &str,
    size_pt: u32,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let font_spec = format_gtk_font_name(family, size_pt)?;
    let clean_family = validate_font_family_name(family)?;
    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [("gtk-font-name", font_spec.as_str())];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    let valid_pt = validate_font_size_pt(size_pt)?;
    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.font = clean_family;
    app_cfg.font_size = f64::from(valid_pt);
    let _ = app_cfg.save_to(&app_path);

    outcome.gsettings_updated = set_gnome_interface_gsetting("font-name", &font_spec).await;
    Ok(outcome)
}

/// Apply monospace font family & size via `gsettings monospace-font-name` and `appearance.json`.
pub async fn apply_mono_font(
    family: &str,
    size_pt: u32,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let font_spec = format_gtk_font_name(family, size_pt)?;
    let clean_family = validate_font_family_name(family)?;
    let valid_pt = validate_font_size_pt(size_pt)?;

    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.mono_font = clean_family;
    app_cfg.mono_size = f64::from(valid_pt);
    app_cfg.save_to(&app_path)?;

    Ok(DesktopAppearanceApplyOutcome {
        gsettings_updated: set_gnome_interface_gsetting("monospace-font-name", &font_spec).await,
        ..Default::default()
    })
}

/// Apply XDG Icon Theme across GTK3/GTK4 `settings.ini` and best-effort `gsettings`.
pub async fn apply_icon_theme(
    theme_id: &str,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let clean_id = validate_theme_id(theme_id)?;
    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [("gtk-icon-theme-name", clean_id.as_str())];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    // Persist chosen icon theme in `appearance.json` so subsequent `write_cross_app_themes`
    // theme/polarity syncs and `niridesk-shell` boots preserve the user's icon theme instead of
    // clobbering it back to hardcoded `Papirus-Dark`/`Papirus-Light`.
    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.icon_theme = Some(clean_id.clone());
    let _ = app_cfg.save_to(&app_path);

    outcome.gsettings_updated = set_gnome_interface_gsetting("icon-theme", &clean_id).await;
    Ok(outcome)
}

/// Apply Cursor Theme & Size across GTK3/GTK4 `settings.ini`, best-effort `gsettings`, and
/// Niri `conf/input.kdl` (gated by `niri validate -c` + live `LoadConfigFile` reload).
pub async fn apply_cursor_theme_and_size(
    theme_id: &str,
    cursor_size: u32,
    niri_root_config: &Path,
    niri_client: Option<&NiriClient>,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let clean_id = validate_theme_id(theme_id)?;
    let valid_size = validate_cursor_size(cursor_size)?;
    let size_str = valid_size.to_string();

    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [
        ("gtk-cursor-theme-name", clean_id.as_str()),
        ("gtk-cursor-theme-size", size_str.as_str()),
    ];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    let gs_theme_ok = set_gnome_interface_gsetting("cursor-theme", &clean_id).await;
    let gs_size_ok = set_gnome_interface_gsetting("cursor-size", &size_str).await;
    outcome.gsettings_updated = gs_theme_ok || gs_size_ok;

    let input_kdl_path = niri_root_config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("conf/input.kdl");
    let existing_kdl =
        match crate::fs_safe::read_string_bounded_strict(&input_kdl_path, 512 * 1024, false) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
    let rendered_kdl = patch_input_kdl_cursor(existing_kdl.as_deref(), &clean_id, valid_size)?;

    if command_in_path("niri") {
        atomic_write_kdl_validated(niri_root_config, &input_kdl_path, &rendered_kdl).await?;
        outcome.niri_input_kdl_updated = true;
        if let Some(client) = niri_client {
            let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
        }
    } else {
        outcome
            .warnings
            .push("niri binary unavailable; skipped conf/input.kdl validation write".into());
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn gsettings_cmd_sanitizes_env_and_rejects_unsafe_values() {
        let bin = Path::new("/usr/bin/gsettings");
        let cmd = build_gsettings_set_cmd_with(
            bin,
            "icon-theme",
            "Papirus",
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("unix:path=/run/user/1000/bus\nEVIL=1")),
            Some(OsStr::new("/home/alice")),
        );
        let envs: BTreeMap<_, _> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string)))
            .collect();
        assert_eq!(cmd.as_std().get_program(), bin.as_os_str());
        let get_env = |k: &str| envs.get(OsStr::new(k)).and_then(|v| v.as_deref());
        assert_eq!(get_env("PATH"), Some(OsStr::new(SANITIZED_PKEXEC_PATH)));
        assert_eq!(get_env("LC_ALL"), Some(OsStr::new("C")));
        assert_eq!(get_env("NO_COLOR"), Some(OsStr::new("1")));
        assert_eq!(get_env("XDG_RUNTIME_DIR"), Some(OsStr::new("/run/user/1000")));
        assert_eq!(get_env("HOME"), Some(OsStr::new("/home/alice")));
        assert_eq!(get_env("DBUS_SESSION_BUS_ADDRESS"), None);
        assert_eq!(resolve_bin_in_path_var("a/b", Some(OsStr::new("/usr/bin"))), None);
        assert_eq!(resolve_bin_in_path_var("gsettings", Some(OsStr::new(":./bin:/usr/../bin"))), None);
    }
}
