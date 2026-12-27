//! GTK 3/4 `settings.ini` synchronization, `org.gnome.desktop.interface` portal mapping,
//! and bounded live `gsettings` sync (strict absolute-`PATH` lookup + sanitized env allowlist)
//! guarded by `PORTAL_SYNC_LOCK`.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::contrast::Rgb;
use crate::gtk_css::GtkVersion;
use crate::tokens::ResolvedTheme;

use super::super::atomic_io::{live_user_config_home, sanitize_ini_unquoted};

const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin";
static PORTAL_SYNC_LOCK: Mutex<()> = Mutex::new(());

fn is_safe_abs_path(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    bytes.starts_with(b"/")
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn is_safe_dbus_addr(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    if bytes.is_empty() || bytes.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Some(s) = val.to_str() else {
        return false;
    };
    !s.chars().all(char::is_whitespace)
        && !s.chars().any(|c| {
            c.is_control() || is_bidi_or_invisible(c) || (!c.is_ascii() && c.is_whitespace())
        })
}

/// Allowlist strictly the three standard GSettings backends so sanitized `gsettings`
/// calls honor isolated test harnesses (`GSETTINGS_BACKEND=memory`) without passing
/// arbitrary GIO extension names, paths, whitespace, control bytes, NUL, or Bidi controls.
pub(super) fn is_safe_gsettings_backend(val: &OsStr) -> bool {
    matches!(val.as_bytes(), b"memory" | b"keyfile" | b"dconf")
}

fn resolve_strict_bin_in_path(bin: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if bin.is_empty()
        || bin == "."
        || bin == ".."
        || bin.starts_with('-')
        || bin.contains(['/', '\0'])
    {
        return None;
    }
    let path_var = path_var?;
    std::env::split_paths(path_var).find_map(|dir| {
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

/// Apply the sanitized environment allowlist to a `gsettings` child command using
/// explicit values so tests can verify propagation without mutating process env.
pub(super) fn apply_gsettings_env_with(
    cmd: &mut std::process::Command,
    home: Option<&OsStr>,
    runtime_dir: Option<&OsStr>,
    dbus_addr: Option<&OsStr>,
    gsettings_backend: Option<&OsStr>,
) {
    cmd.env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Some(home) = home.filter(|v| is_safe_abs_path(v)) {
        cmd.env("HOME", home);
    }
    if let Some(dir) = runtime_dir.filter(|v| is_safe_abs_path(v)) {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    if let Some(addr) = dbus_addr.filter(|v| is_safe_dbus_addr(v)) {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
    }
    if let Some(backend) = gsettings_backend.filter(|v| is_safe_gsettings_backend(v)) {
        cmd.env("GSETTINGS_BACKEND", backend);
    }
}

fn apply_gsettings_env(cmd: &mut std::process::Command) {
    apply_gsettings_env_with(
        cmd,
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        std::env::var_os("GSETTINGS_BACKEND").as_deref(),
    );
}

/// Canonical `org.gnome.desktop.interface` values synchronized with `xdg-desktop-portal`
/// (`org.freedesktop.appearance` `color-scheme` / `accent-color`) so Wayland browsers
/// (Chrome, Chromium, Firefox), Electron apps, Zed, Nautilus, and GTK3/GTK4 follow global
/// Dark/Light polarity and preset accent changes immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GnomePortalSettings {
    pub color_scheme: &'static str,
    pub gtk_theme: &'static str,
    pub icon_theme: String,
    pub accent_color: &'static str,
    pub enable_animations: bool,
}

/// Map an arbitrary theme accent color to the closest GNOME 47+ / XDG Desktop Portal
/// `org.gnome.desktop.interface accent-color` enum token.
pub fn map_accent_to_gnome_portal_name(accent: Rgb) -> &'static str {
    let max_c = accent.r.max(accent.g).max(accent.b);
    let min_c = accent.r.min(accent.g).min(accent.b);
    let chroma = max_c.saturating_sub(min_c);
    if chroma <= 28 {
        return "slate";
    }

    // GNOME 47 Adwaita canonical accent palette (sRGB).
    const GNOME_ACCENTS: [(&str, Rgb); 9] = [
        ("blue", Rgb::new(0x35, 0x84, 0xe4)),
        ("teal", Rgb::new(0x21, 0x90, 0xa4)),
        ("green", Rgb::new(0x3a, 0x94, 0x4a)),
        ("yellow", Rgb::new(0xc8, 0x88, 0x00)),
        ("orange", Rgb::new(0xed, 0x5b, 0x00)),
        ("red", Rgb::new(0xe6, 0x2d, 0x42)),
        ("pink", Rgb::new(0xd5, 0x61, 0x99)),
        ("purple", Rgb::new(0x91, 0x41, 0xac)),
        ("slate", Rgb::new(0x6f, 0x83, 0x96)),
    ];

    let mut best_name = "blue";
    let mut best_dist = f64::INFINITY;
    for (name, ref_rgb) in GNOME_ACCENTS {
        // Redmean perceptual sRGB distance weights green/red sensitivity accurately without
        // requiring external color crates.
        let r_mean = (f64::from(accent.r) + f64::from(ref_rgb.r)) * 0.5;
        let dr = f64::from(accent.r) - f64::from(ref_rgb.r);
        let dg = f64::from(accent.g) - f64::from(ref_rgb.g);
        let db = f64::from(accent.b) - f64::from(ref_rgb.b);
        let dist = ((2.0 + r_mean / 256.0) * dr * dr)
            + (4.0 * dg * dg)
            + ((2.0 + (255.0 - r_mean) / 256.0) * db * db);
        if dist < best_dist {
            best_dist = dist;
            best_name = name;
        }
    }
    best_name
}

/// Resolve the `org.gnome.desktop.interface` settings corresponding to `theme`.
///
/// Uses the generated switchable GTK themes `NiriDesk-Dark` / `NiriDesk-Light` (backed by
/// `$XDG_DATA_HOME/themes/NiriDesk-{Dark,Light}/gtk-{3,4}.0/gtk.css`) so running GTK3 apps
/// and Chromium's `GtkUi` receive `notify::gtk-theme-name` and immediately reload Dark/Light
/// colors from disk without needing a browser restart.
pub fn resolve_gnome_portal_settings(theme: &ResolvedTheme) -> GnomePortalSettings {
    let dark = theme.mode.is_dark();
    GnomePortalSettings {
        color_scheme: if dark { "prefer-dark" } else { "prefer-light" },
        gtk_theme: if dark {
            "NiriDesk-Dark"
        } else {
            "NiriDesk-Light"
        },
        icon_theme: sanitize_ini_unquoted(theme.effective_icon_theme()),
        accent_color: map_accent_to_gnome_portal_name(theme.roles.accent),
        enable_animations: !theme.reduced_motion,
    }
}

/// Non-destructively update `gtk-3.0/settings.ini` or `gtk-4.0/settings.ini` `[Settings]`
/// keys for live-switchable NiriDesk GTK themes and Papirus icons while preserving all custom
/// user entries.
///
/// Deliberately strips `gtk-application-prefer-dark-theme` from `settings.ini` because GTK3/GTK4
/// pins that key permanently at startup (never reloading `settings.ini` on disk changes), which
/// would otherwise block running apps like Chrome from switching back to Light mode.
pub fn sync_gtk_settings_ini(
    existing: Option<&str>,
    theme: &ResolvedTheme,
    version: GtkVersion,
) -> String {
    let portal = resolve_gnome_portal_settings(theme);

    let mut managed: Vec<(&str, &str)> = vec![("gtk-icon-theme-name", portal.icon_theme.as_str())];
    if version == GtkVersion::Gtk3 {
        managed.push(("gtk-theme-name", portal.gtk_theme));
    }

    let Some(src) = existing else {
        let mut out = String::from("[Settings]\n");
        for (k, v) in managed {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        return out;
    };

    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut seen_settings_section = false;
    let mut emitted = vec![false; managed.len()];

    let flush_missing = |out: &mut Vec<String>, emitted: &mut [bool]| {
        for (idx, (k, v)) in managed.iter().enumerate() {
            if !emitted[idx] {
                out.push(format!("{k}={v}"));
                emitted[idx] = true;
            }
        }
    };

    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_settings {
                flush_missing(&mut out, &mut emitted);
            }
            in_settings = trimmed.eq_ignore_ascii_case("[Settings]");
            if in_settings {
                seen_settings_section = true;
            }
            out.push(line.to_string());
            continue;
        }

        if in_settings
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with(';')
            && let Some((raw_k, raw_v)) = line.split_once('=')
        {
            let key = raw_k.trim();
            if key == "gtk-application-prefer-dark-theme" {
                continue;
            }
            if let Some(pos) = managed.iter().position(|(mk, _)| *mk == key) {
                if !emitted[pos] {
                    out.push(format!("{}={}", managed[pos].0, managed[pos].1));
                    emitted[pos] = true;
                }
                continue;
            }
            // Strip stale Breeze/Adwaita/NiriDesk theme pins from GTK4 `settings.ini` so
            // GTK4/Libadwaita follows `org.freedesktop.appearance.color-scheme` cleanly.
            if version == GtkVersion::Gtk4 && key == "gtk-theme-name" {
                let lower = raw_v.trim().to_ascii_lowercase();
                if lower.starts_with("breeze")
                    || lower.starts_with("adwaita")
                    || lower.starts_with("niridesk")
                {
                    continue;
                }
            }
        }

        out.push(line.to_string());
    }

    if in_settings {
        flush_missing(&mut out, &mut emitted);
    } else if !seen_settings_section {
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push("[Settings]".to_string());
        flush_missing(&mut out, &mut emitted);
    }

    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Synchronize live `org.gnome.desktop.interface` GSettings keys so `xdg-desktop-portal-gnome` /
/// `xdg-desktop-portal-gtk` immediately emit `org.freedesktop.portal.Settings::SettingChanged`
/// (`color-scheme`, `accent-color`) and GTK3/GTK4/Chrome/Firefox/Electron follow Dark/Light live.
///
/// Serialized by a process-wide mutex and never fails if `gsettings` or an optional key is absent.
pub fn sync_gnome_desktop_portal_settings(theme: &ResolvedTheme) {
    let Some(gsettings_bin) =
        resolve_strict_bin_in_path("gsettings", std::env::var_os("PATH").as_deref())
    else {
        return;
    };
    let settings = resolve_gnome_portal_settings(theme);
    let anim = if settings.enable_animations {
        "true"
    } else {
        "false"
    };
    let _guard = PORTAL_SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (key, val) in [
        ("color-scheme", settings.color_scheme),
        ("gtk-theme", settings.gtk_theme),
        ("icon-theme", settings.icon_theme.as_str()),
        ("accent-color", settings.accent_color),
        ("enable-animations", anim),
    ] {
        let mut cmd = std::process::Command::new(&gsettings_bin);
        cmd.args(["set", "org.gnome.desktop.interface", key, val]);
        apply_gsettings_env(&mut cmd);
        match super::super::atomic_io::run_command_status_bounded(
            &mut cmd,
            std::time::Duration::from_millis(1500),
        ) {
            super::super::atomic_io::BoundedCommandOutcome::NotFound
            | super::super::atomic_io::BoundedCommandOutcome::TimedOut => break,
            super::super::atomic_io::BoundedCommandOutcome::Exited(_)
            | super::super::atomic_io::BoundedCommandOutcome::IoError => {}
        }
    }
}

/// Guard ensuring sandboxed writes and unit tests never mutate the live user GSettings database.
pub(crate) fn is_live_gtk4_settings_target(gtk4_settings_path: &Path) -> bool {
    if cfg!(test) {
        return false;
    }
    let Some(cfg_dir) = live_user_config_home() else {
        return false;
    };
    gtk4_settings_path == cfg_dir.join("gtk-4.0/settings.ini")
}
