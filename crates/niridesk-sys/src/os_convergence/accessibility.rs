//! Global Accessibility Hub coordinating high-contrast, cursor size, text scaling, and reduced
//! motion across Studio state, GTK3/GTK4 `settings.ini`, Niri KDL (`input.kdl` &
//! `desktop-settings.kdl`), and optional `gsettings` portal keys.
//!
//! - **What this file owns**:
//!   - `AccessibilityPreset` (`Standard`, `VisionComfort`, `HighContrastLarge`, `MotionSafe`).
//!   - `AccessibilityState` persisted with one-click baseline rollback in
//!     `$XDG_STATE_HOME/niridesk/accessibility.json` (`0o600`, `O_NOFOLLOW`).
//!   - Lossless patching of GTK3/GTK4 `settings.ini`, `conf/input.kdl` (`xcursor-size`),
//!     `conf/desktop-settings.kdl` (`animations_enabled`), and bounded best-effort `gsettings`.
//! - **Does NOT own**: Theme presets/palettes (`niridesk-design`), font/icon theme catalogs
//!   (`desktop_appearance.rs`), or GTK UI widgets (`niridesk-studio`).
//! - **Safety invariants**: Zero hardcoded paths or usernames, zero `sudo`/`pkexec`, missing
//!   `gsettings` or KDL files degrade cleanly; original state is saved before first override.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use crate::desktop_appearance::{
    default_gtk_settings_paths, patch_input_kdl_cursor, write_gtk_settings_ini_at,
};
use crate::fs_safe;
use crate::system_ops::{DesktopSettingsKdl, InputSettingsKdl, SystemOpsError};

const GSETTINGS_TIMEOUT: Duration = Duration::from_secs(2);

/// Quick accessibility presets spanning standard, comfort, high-contrast large, and motion-safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessibilityPreset {
    Standard,
    VisionComfort,
    HighContrastLarge,
    MotionSafe,
}

impl AccessibilityPreset {
    pub const ALL: [Self; 4] = [
        Self::Standard,
        Self::VisionComfort,
        Self::HighContrastLarge,
        Self::MotionSafe,
    ];

    pub const fn to_state(self) -> AccessibilityState {
        match self {
            Self::Standard => AccessibilityState {
                high_contrast: false,
                cursor_size: 24,
                reduced_motion: false,
                text_scale_percent: 100,
                gtk_animations_disabled: false,
                niri_animations_disabled: false,
                has_baseline: false,
            },
            Self::VisionComfort => AccessibilityState {
                high_contrast: false,
                cursor_size: 32,
                reduced_motion: false,
                text_scale_percent: 115,
                gtk_animations_disabled: false,
                niri_animations_disabled: false,
                has_baseline: false,
            },
            Self::HighContrastLarge => AccessibilityState {
                high_contrast: true,
                cursor_size: 48,
                reduced_motion: true,
                text_scale_percent: 125,
                gtk_animations_disabled: true,
                niri_animations_disabled: true,
                has_baseline: false,
            },
            Self::MotionSafe => AccessibilityState {
                high_contrast: false,
                cursor_size: 24,
                reduced_motion: true,
                text_scale_percent: 100,
                gtk_animations_disabled: true,
                niri_animations_disabled: true,
                has_baseline: false,
            },
        }
    }
}

/// Synchronized cross-toolkit accessibility configuration snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilityState {
    pub high_contrast: bool,
    pub cursor_size: u32,
    pub reduced_motion: bool,
    pub text_scale_percent: u16,
    pub gtk_animations_disabled: bool,
    pub niri_animations_disabled: bool,
    #[serde(default)]
    pub has_baseline: bool,
}

impl Default for AccessibilityState {
    fn default() -> Self {
        AccessibilityPreset::Standard.to_state()
    }
}

impl AccessibilityState {
    /// Normalize cursor size (`24 | 32 | 48`) and text scale (`100..=135`).
    pub fn sanitized(&self) -> Self {
        let cursor_size = match self.cursor_size {
            0..=28 => 24,
            29..=40 => 32,
            _ => 48,
        };
        let text_scale_percent = self.text_scale_percent.clamp(100, 135);
        Self {
            high_contrast: self.high_contrast,
            cursor_size,
            reduced_motion: self.reduced_motion,
            text_scale_percent,
            gtk_animations_disabled: self.gtk_animations_disabled,
            niri_animations_disabled: self.niri_animations_disabled,
            has_baseline: self.has_baseline,
        }
    }

    /// Return the matching preset if all fields match one of the four canonical profiles.
    pub fn matching_preset(&self) -> Option<AccessibilityPreset> {
        let s = self.sanitized();
        AccessibilityPreset::ALL.into_iter().find(|p| {
            let t = p.to_state();
            t.high_contrast == s.high_contrast
                && t.cursor_size == s.cursor_size
                && t.reduced_motion == s.reduced_motion
                && t.text_scale_percent == s.text_scale_percent
                && t.gtk_animations_disabled == s.gtk_animations_disabled
                && t.niri_animations_disabled == s.niri_animations_disabled
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccessibilityStateFile {
    current: AccessibilityState,
    baseline: Option<AccessibilityState>,
}

fn default_state_path() -> Result<PathBuf, SystemOpsError> {
    let state = fs_safe::resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?;
    Ok(state.join("niridesk/accessibility.json"))
}

const MAX_ACCESSIBILITY_STATE_BYTES: usize = 64 * 1024;
const MAX_GTK_INI_BYTES: usize = 256 * 1024;

fn load_state_file(path: &Path) -> AccessibilityStateFile {
    fs_safe::read_string_bounded_strict(path, MAX_ACCESSIBILITY_STATE_BYTES, true)
        .ok()
        .and_then(|raw| serde_json::from_str::<AccessibilityStateFile>(&raw).ok())
        .unwrap_or_default()
}

fn save_state_file(path: &Path, data: &AccessibilityStateFile) -> Result<(), SystemOpsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(data)?;
    fs_safe::atomic_write_bytes_strict(path, &bytes, 0o600, true)?;
    Ok(())
}

fn gtk_animations_disabled_from_ini(path: &Path) -> Option<bool> {
    let raw = fs_safe::read_string_bounded_strict(path, MAX_GTK_INI_BYTES, false).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((k, rhs)) = trimmed.split_once('=')
            && k.trim() == "gtk-enable-animations"
        {
            let v = rhs.trim().to_ascii_lowercase();
            return Some(matches!(v.as_str(), "0" | "false" | "no"));
        }
    }
    None
}

/// Probe current accessibility state from `state_path`, `niri_dir`, and optional GTK4 `settings.ini`.
pub fn probe_accessibility_state_in(
    state_path: &Path,
    niri_dir: &Path,
    gtk4_ini: Option<&Path>,
) -> AccessibilityState {
    let file = load_state_file(state_path);
    let mut state = file.current.sanitized();
    state.has_baseline = file.baseline.is_some();

    let input_kdl = niri_dir.join("conf/input.kdl");
    if let Ok(input) = InputSettingsKdl::load_from(&input_kdl)
        && input.xcursor_size > 0
        && !state_path.is_file()
    {
        state.cursor_size = input.xcursor_size;
    }
    if let Some(ini) = gtk4_ini
        && let Some(disabled) = gtk_animations_disabled_from_ini(ini)
        && !state_path.is_file()
    {
        state.gtk_animations_disabled = disabled;
    }
    state.sanitized()
}

/// Probe live host accessibility state using XDG defaults.
pub fn probe_accessibility_state(niri_dir: &Path) -> AccessibilityState {
    let state_path = match default_state_path() {
        Ok(p) => p,
        Err(_) => return AccessibilityState::default(),
    };
    let gtk4 = default_gtk_settings_paths().map(|(_, g4)| g4);
    probe_accessibility_state_in(&state_path, niri_dir, gtk4.as_deref())
}

fn run_gsettings_best_effort(schema: &str, key: &str, value: &str) {
    let Ok(mut cmd) = sanitized_std_command("gsettings", SessionEnvScope::UserBus) else {
        return;
    };
    let Ok(mut child) = cmd
        .args(["set", schema, key, value])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + GSETTINGS_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

fn write_kdl_file_safe(path: &Path, content: &str, validate_root: Option<&Path>) -> Result<(), SystemOpsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(root) = validate_root
        && root.join("config.kdl").is_file()
        && let Ok(mut cmd) = sanitized_std_command("niri", SessionEnvScope::Minimal)
    {
        let prev = match fs_safe::read_string_bounded_strict(path, 512 * 1024, false) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        fs_safe::atomic_write_bytes_strict(path, content.as_bytes(), 0o644, true)?;
        let cfg_str = root.join("config.kdl");
        cmd.args(["validate", "-c"]).arg(&cfg_str);
        let ok = crate::polkit::run_command_output_bounded_sync(
            cmd,
            Duration::from_secs(5),
            4096,
            "niri",
        )
        .is_ok_and(|out| out.status.success());
        if !ok {
            if let Some(old) = prev {
                let _ = fs_safe::atomic_write_bytes_strict(path, old.as_bytes(), 0o644, true);
            } else {
                let _ = fs::remove_file(path);
            }
            return Err(SystemOpsError::Validation(format!(
                "niri validate rejected updated {}",
                path.display()
            )));
        }
        return Ok(());
    }
    fs_safe::atomic_write_bytes_strict(path, content.as_bytes(), 0o644, true)?;
    Ok(())
}

/// Apply `desired` accessibility settings across state file, GTK3/4 `settings.ini`, Niri KDL, and
/// optional `gsettings`, saving the prior state as `baseline` if none is stored yet.
pub fn apply_accessibility_state_in(
    state_path: &Path,
    niri_dir: &Path,
    gtk3_ini: Option<&Path>,
    gtk4_ini: Option<&Path>,
    desired: &AccessibilityState,
    run_gsettings: bool,
) -> Result<AccessibilityState, SystemOpsError> {
    let mut stored = load_state_file(state_path);
    if stored.baseline.is_none() {
        let mut prior = probe_accessibility_state_in(state_path, niri_dir, gtk4_ini);
        prior.has_baseline = false;
        stored.baseline = Some(prior);
    }

    let mut clean = desired.sanitized();
    let disable_gtk_anim = clean.reduced_motion || clean.gtk_animations_disabled;
    let disable_niri_anim = clean.reduced_motion || clean.niri_animations_disabled;
    let anim_ini = if disable_gtk_anim { "0" } else { "1" };
    let cursor_str = clean.cursor_size.to_string();

    for ini in [gtk3_ini, gtk4_ini].into_iter().flatten() {
        write_gtk_settings_ini_at(
            ini,
            &[
                ("gtk-enable-animations", anim_ini),
                ("gtk-cursor-theme-size", &cursor_str),
            ],
        )?;
    }

    let input_kdl_path = niri_dir.join("conf/input.kdl");
    let existing_input = match fs_safe::read_string_bounded_strict(&input_kdl_path, 512 * 1024, false)
    {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let cursor_theme = InputSettingsKdl::load_from(&input_kdl_path)
        .ok()
        .map(|i| i.xcursor_theme)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Adwaita".to_string());
    let patched_input =
        patch_input_kdl_cursor(existing_input.as_deref(), &cursor_theme, clean.cursor_size)?;
    write_kdl_file_safe(&input_kdl_path, &patched_input, Some(niri_dir))?;

    let desktop_kdl_path = niri_dir.join("conf/desktop-settings.kdl");
    if desktop_kdl_path.is_file() || niri_dir.join("config.kdl").is_file() {
        let mut desk = DesktopSettingsKdl::load_from(&desktop_kdl_path).unwrap_or_default();
        desk.animations_enabled = !disable_niri_anim;
        let rendered = desk.render_kdl()?;
        write_kdl_file_safe(&desktop_kdl_path, &rendered, Some(niri_dir))?;
    }

    if run_gsettings {
        let hc = if clean.high_contrast { "true" } else { "false" };
        let anim = if disable_gtk_anim { "false" } else { "true" };
        let scale = format!("{:.2}", f64::from(clean.text_scale_percent) / 100.0);
        run_gsettings_best_effort("org.gnome.desktop.a11y.interface", "high-contrast", hc);
        run_gsettings_best_effort("org.gnome.desktop.interface", "enable-animations", anim);
        run_gsettings_best_effort("org.gnome.desktop.interface", "cursor-size", &cursor_str);
        run_gsettings_best_effort("org.gnome.desktop.interface", "text-scaling-factor", &scale);
    }

    clean.has_baseline = stored.baseline.is_some();
    stored.current = clean.clone();
    save_state_file(state_path, &stored)?;
    Ok(clean)
}

/// Apply `desired` accessibility settings using host XDG defaults.
pub fn apply_accessibility_state(
    niri_dir: &Path,
    desired: &AccessibilityState,
) -> Result<AccessibilityState, SystemOpsError> {
    let state_path = default_state_path()?;
    let (gtk3, gtk4) = match default_gtk_settings_paths() {
        Some((g3, g4)) => (Some(g3), Some(g4)),
        None => (None, None),
    };
    apply_accessibility_state_in(
        &state_path,
        niri_dir,
        gtk3.as_deref(),
        gtk4.as_deref(),
        desired,
        true,
    )
}

/// Restore the saved pre-accessibility baseline and clear the baseline record.
pub fn restore_accessibility_baseline(
    niri_dir: &Path,
) -> Result<Option<AccessibilityState>, SystemOpsError> {
    let state_path = default_state_path()?;
    let stored = load_state_file(&state_path);
    let Some(base) = stored.baseline else {
        return Ok(None);
    };
    let (gtk3, gtk4) = match default_gtk_settings_paths() {
        Some((g3, g4)) => (Some(g3), Some(g4)),
        None => (None, None),
    };
    let applied = apply_accessibility_state_in(
        &state_path,
        niri_dir,
        gtk3.as_deref(),
        gtk4.as_deref(),
        &base,
        true,
    )?;
    let cleared = AccessibilityStateFile {
        current: AccessibilityState {
            has_baseline: false,
            ..applied.clone()
        },
        baseline: None,
    };
    save_state_file(&state_path, &cleared)?;
    Ok(Some(cleared.current))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn accessibility_state_loader_rejects_symlink_and_oversized_file() {
        let base = fs_safe::private_runtime_or_temp_dir("accessibility-safe-read").unwrap();
        let real = base.join("real.json");
        let link = base.join("accessibility.json");
        let huge = base.join("huge.json");
        let _ = fs::remove_file(&link);

        let payload = serde_json::to_vec(&AccessibilityStateFile {
            current: AccessibilityState {
                cursor_size: 48,
                high_contrast: true,
                ..AccessibilityState::default()
            },
            baseline: None,
        })
        .unwrap();
        fs::write(&real, &payload).unwrap();
        symlink(&real, &link).unwrap();
        fs::write(&huge, vec![b' '; MAX_ACCESSIBILITY_STATE_BYTES + 128]).unwrap();

        assert!(!load_state_file(&link).current.high_contrast);
        assert_eq!(load_state_file(&huge).current.cursor_size, 24);
        assert!(load_state_file(&real).current.high_contrast);

        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&real);
        let _ = fs::remove_file(&huge);
        let _ = fs::remove_dir_all(&base);
    }
}
