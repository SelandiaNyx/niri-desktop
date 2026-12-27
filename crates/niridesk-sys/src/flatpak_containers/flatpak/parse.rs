//! Pure parsers and validated CLI argument builders for Flatpak apps and sandbox permissions.
//!
//! - **Owns**: `parse_flatpak_list_output`, `ContextPermAccum`, `parse_flatpak_permissions`,
//!   `build_flatpak_override_args`, and `build_flatpak_launch_spec`.
//! - **Does NOT own**: Value types (`types.rs`) or subprocess execution (`ops.rs`).
//! - **Safety & degradation boundaries**: Rejects invalid/flag-injecting app IDs via
//!   `validate_flatpak_app_id`; ignores malformed rows and non-`[Context]` keyfile sections;
//!   sanitizes override text against terminal escape sequences.

use std::ffi::OsStr;

use crate::system_ops::SystemOpsError;

use super::super::common::{
    DetachedLaunchSpec, build_scoped_launch_spec, sanitize_single_line, sanitize_terminal_text,
    validate_flatpak_app_id,
};
use super::types::{FlatpakAppInfo, FlatpakPermission, FlatpakPermissions, FlatpakScope};

const MAX_FLATPAK_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_FLATPAK_APPS: usize = 1024;
const MAX_OVERRIDE_DISPLAY_BYTES: usize = 64 * 1024;

/// Parse `flatpak list --app --columns=application,name,version,branch,origin,installation,size`.
pub fn parse_flatpak_list_output(raw: &str) -> Vec<FlatpakAppInfo> {
    if raw.len() > MAX_FLATPAK_LIST_BYTES {
        return Vec::new();
    }
    let mut apps = Vec::new();
    for line in raw.lines() {
        if apps.len() >= MAX_FLATPAK_APPS {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let app_id = cols[0].trim();
        if validate_flatpak_app_id(app_id).is_err() {
            continue;
        }
        let raw_name = cols.get(1).map_or("", |s| s.trim());
        let clean_name = sanitize_single_line(raw_name, 128);
        let name = if clean_name.is_empty() {
            app_id.to_string()
        } else {
            clean_name
        };
        let version = cols
            .get(2)
            .map_or_else(String::new, |s| sanitize_single_line(s, 64));
        let branch = cols
            .get(3)
            .map_or_else(String::new, |s| sanitize_single_line(s, 64));
        let origin = cols
            .get(4)
            .map_or_else(String::new, |s| sanitize_single_line(s, 64));
        let scope = cols
            .get(5)
            .map_or(FlatpakScope::System, |s| FlatpakScope::from_installation(s));
        let size = cols
            .get(6)
            .map_or_else(String::new, |s| sanitize_single_line(s, 64));

        apps.push(FlatpakAppInfo {
            app_id: app_id.to_string(),
            name,
            version,
            branch,
            origin,
            scope,
            size,
        });
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.app_id.cmp(&b.app_id))
            .then_with(|| a.scope.cmp(&b.scope))
    });
    apps
}

#[derive(Default)]
struct ContextPermAccum {
    network: bool,
    ipc: bool,
    wayland: bool,
    x11: bool,
    fallback_x11: bool,
    pulseaudio: bool,
    dri_gpu: bool,
    all_devices: bool,
    bluetooth: bool,
    fs_home: bool,
    fs_host: bool,
}

impl ContextPermAccum {
    fn apply_keyfile_text(&mut self, text: &str) {
        let mut in_context = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                if let Some((section, after)) = rest.split_once(']') {
                    let after_trimmed = after.trim();
                    if after_trimmed.is_empty() || after_trimmed.starts_with('#') {
                        in_context = section.eq_ignore_ascii_case("Context");
                        continue;
                    }
                }
                // Malformed or trailing-garbage header exits `[Context]` instead of leaking keys.
                in_context = false;
                continue;
            }
            if !in_context {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            for raw_tok in val.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                let (allow, token) = match raw_tok.strip_prefix('!') {
                    Some(rest) => (false, rest.trim()),
                    None => (true, raw_tok),
                };
                if token.is_empty() {
                    continue;
                }
                match key.as_str() {
                    "shared" => match token.to_ascii_lowercase().as_str() {
                        "network" => self.network = allow,
                        "ipc" => self.ipc = allow,
                        _ => {}
                    },
                    "sockets" => match token.to_ascii_lowercase().as_str() {
                        "wayland" => self.wayland = allow,
                        "x11" => self.x11 = allow,
                        "fallback-x11" => self.fallback_x11 = allow,
                        "pulseaudio" => self.pulseaudio = allow,
                        _ => {}
                    },
                    "devices" => match token.to_ascii_lowercase().as_str() {
                        "dri" => self.dri_gpu = allow,
                        "all" => self.all_devices = allow,
                        _ => {}
                    },
                    "features" => {
                        if token.eq_ignore_ascii_case("bluetooth") {
                            self.bluetooth = allow;
                        }
                    }
                    "filesystems" => {
                        // Strip access mode suffixes like `:ro`, `:rw`, `:create`, `:reset`.
                        let base = token.split(':').next().unwrap_or(token).trim();
                        if base.eq_ignore_ascii_case("home") {
                            self.fs_home = allow;
                        } else if base.eq_ignore_ascii_case("host") {
                            self.fs_host = allow;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Parse `flatpak info --show-permissions <app_id>` layered with `flatpak override --user --show <app_id>`.
///
/// Applying `override_text` on top of `info_text` is idempotent across Flatpak versions whether
/// `--show-permissions` reflects base app metadata or already incorporates active user overrides.
pub fn parse_flatpak_permissions(
    app_id: &str,
    info_text: &str,
    override_text: &str,
) -> FlatpakPermissions {
    let mut acc = ContextPermAccum::default();
    acc.apply_keyfile_text(info_text);
    acc.apply_keyfile_text(override_text);

    let mut sanitized_override = sanitize_terminal_text(override_text).trim().to_string();
    if sanitized_override.len() > MAX_OVERRIDE_DISPLAY_BYTES {
        let mut end = MAX_OVERRIDE_DISPLAY_BYTES;
        while end > 0 && !sanitized_override.is_char_boundary(end) {
            end -= 1;
        }
        sanitized_override.truncate(end);
    }
    let has_user_overrides = sanitized_override.lines().any(|raw| {
        let t = raw.trim();
        !t.is_empty() && !t.starts_with('#') && !t.starts_with('[') && t.contains('=')
    });

    FlatpakPermissions {
        app_id: sanitize_single_line(app_id, 255),
        network: acc.network,
        ipc: acc.ipc,
        wayland: acc.wayland,
        x11: acc.x11 || acc.fallback_x11,
        pulseaudio: acc.pulseaudio,
        dri_gpu: acc.dri_gpu,
        all_devices: acc.all_devices,
        bluetooth: acc.bluetooth,
        fs_home: acc.fs_home,
        fs_host: acc.fs_host,
        has_user_overrides,
        raw_overrides: if has_user_overrides {
            sanitized_override
        } else {
            String::new()
        },
    }
}

/// Build validated `flatpak override --user ... <app_id>` CLI arguments.
pub fn build_flatpak_override_args(
    app_id: &str,
    perm: FlatpakPermission,
    allow: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    let mut args = vec!["override".to_string(), "--user".to_string()];
    match (perm, allow) {
        (FlatpakPermission::Network, true) => args.push("--share=network".into()),
        (FlatpakPermission::Network, false) => args.push("--unshare=network".into()),
        (FlatpakPermission::Ipc, true) => args.push("--share=ipc".into()),
        (FlatpakPermission::Ipc, false) => args.push("--unshare=ipc".into()),
        (FlatpakPermission::Wayland, true) => args.push("--socket=wayland".into()),
        (FlatpakPermission::Wayland, false) => args.push("--nosocket=wayland".into()),
        (FlatpakPermission::X11, true) => args.push("--socket=x11".into()),
        (FlatpakPermission::X11, false) => {
            // Negate both `x11` and `fallback-x11` so apps declaring `fallback-x11` truly lose X11 access.
            args.push("--nosocket=x11".into());
            args.push("--nosocket=fallback-x11".into());
        }
        (FlatpakPermission::PulseAudio, true) => args.push("--socket=pulseaudio".into()),
        (FlatpakPermission::PulseAudio, false) => args.push("--nosocket=pulseaudio".into()),
        (FlatpakPermission::DriGpu, true) => args.push("--device=dri".into()),
        (FlatpakPermission::DriGpu, false) => args.push("--nodevice=dri".into()),
        (FlatpakPermission::AllDevices, true) => args.push("--device=all".into()),
        (FlatpakPermission::AllDevices, false) => args.push("--nodevice=all".into()),
        (FlatpakPermission::Bluetooth, true) => args.push("--allow=bluetooth".into()),
        (FlatpakPermission::Bluetooth, false) => args.push("--disallow=bluetooth".into()),
        (FlatpakPermission::FsHome, true) => args.push("--filesystem=home".into()),
        (FlatpakPermission::FsHome, false) => args.push("--nofilesystem=home".into()),
        (FlatpakPermission::FsHost, true) => args.push("--filesystem=host".into()),
        (FlatpakPermission::FsHost, false) => args.push("--nofilesystem=host".into()),
    }
    args.push(clean_id.to_string());
    Ok(args)
}

/// Build the launch command spec for a Flatpak app (`systemd-run --user --scope --slice=app.slice`
/// when user systemd is active, with direct `flatpak run <app_id>` fallback).
pub fn build_flatpak_launch_spec(
    app_id: &str,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> Result<DetachedLaunchSpec, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    Ok(build_scoped_launch_spec(
        "flatpak",
        vec!["run".to_string(), clean_id.to_string()],
        search_path,
        user_systemd_active,
    ))
}
