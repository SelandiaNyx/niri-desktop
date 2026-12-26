//! Desktop Appearance Snapshot Probing & Live Apply Helpers (`desktop_appearance::apply`).
//!
//! - **What this file owns**: Aggregating fonts, icon/cursor themes, GTK3/GTK4 `settings.ini`,
//!   `gsettings`, and `conf/input.kdl` into [`DesktopAppearanceSnapshot`], and applying UI font,
//!   mono font, icon theme, and cursor theme/size with `niri validate -c` gating.
//! - **Explicitly does NOT touch**: Never panics when `gsettings` or `niri` is absent; reports
//!   warnings cleanly and degrades gracefully.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::niri::{NiriAction, NiriClient, atomic_write_kdl_validated};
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
    sanitize_appearance_text, validate_cursor_size, validate_font_family_name,
    validate_font_size_pt, validate_theme_id,
};

const REAP_GRACE_TIMEOUT: Duration = Duration::from_millis(200);

fn configure_gsettings_set_cmd(cmd: &mut Command, key: &str, value: &str) {
    cmd.args(["set", "org.gnome.desktop.interface", key, value])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}

fn build_gsettings_set_cmd(key: &str, value: &str) -> Option<Command> {
    let mut cmd = sanitized_tokio_command("gsettings", SessionEnvScope::UserBus).ok()?;
    configure_gsettings_set_cmd(&mut cmd, key, value);
    Some(cmd)
}

async fn set_gnome_interface_gsetting(key: &str, value: &str) -> bool {
    let Some(mut cmd) = build_gsettings_set_cmd(key, value) else {
        return false;
    };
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
        SessionEnvScope::UserBus,
        GSETTINGS_TIMEOUT,
    )
    .await?;
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(trimmed);
    let clean = sanitize_appearance_text(unquoted);
    (!clean.is_empty()).then_some(clean)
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
    let fallback_mono_pt = if app_cfg.mono_size.is_finite() {
        (app_cfg.mono_size.round() as u32).clamp(6, 48)
    } else {
        10
    };
    let effective_mono_font_size_pt = gs_mono_size.unwrap_or(fallback_mono_pt).clamp(6, 48);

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
        .map(|k| sanitize_appearance_text(&k.xcursor_theme))
        .filter(|s| !s.is_empty())
        .or_else(|| gtk4_settings.cursor_theme_name.clone())
        .or_else(|| gtk3_settings.cursor_theme_name.clone())
        .or_else(|| gs_cursor.clone())
        .map(|s| sanitize_appearance_text(&s))
        .filter(|s| !s.is_empty())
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
    use std::ffi::OsStr;

    use crate::cmd_env::{SAFE_SYSTEM_PATH, resolve_abs_bin_in_path};

    #[test]
    fn gsettings_cmd_sanitizes_env_and_rejects_unsafe_values() {
        let mut cmd = sanitized_tokio_command("sh", SessionEnvScope::UserBus).unwrap();
        configure_gsettings_set_cmd(&mut cmd, "icon-theme", "Papirus");
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(
            args,
            vec![
                OsStr::new("set"),
                OsStr::new("org.gnome.desktop.interface"),
                OsStr::new("icon-theme"),
                OsStr::new("Papirus"),
            ]
        );
        let envs: BTreeMap<_, _> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string)))
            .collect();
        assert!(Path::new(cmd.as_std().get_program()).is_absolute());
        let get_env = |k: &str| envs.get(OsStr::new(k)).and_then(|v| v.as_deref());
        assert_eq!(get_env("PATH"), Some(OsStr::new(SAFE_SYSTEM_PATH)));
        assert_eq!(get_env("LC_ALL"), Some(OsStr::new("C")));
        assert_eq!(get_env("NO_COLOR"), Some(OsStr::new("1")));
        for k in envs.keys() {
            assert!(
                matches!(
                    k.to_str(),
                    Some(
                        "PATH"
                            | "LC_ALL"
                            | "NO_COLOR"
                            | "HOME"
                            | "XDG_RUNTIME_DIR"
                            | "DBUS_SESSION_BUS_ADDRESS"
                    )
                ),
                "unexpected env key {k:?}"
            );
        }
        assert_eq!(resolve_abs_bin_in_path("a/b"), None);
        assert_eq!(resolve_abs_bin_in_path("../gsettings"), None);
        assert_eq!(resolve_abs_bin_in_path("gsettings\0evil"), None);
    }
}
