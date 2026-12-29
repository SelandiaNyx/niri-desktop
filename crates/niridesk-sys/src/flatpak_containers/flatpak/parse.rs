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

pub(super) const MAX_FLATPAK_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_FLATPAK_APPS: usize = 1024;
const MAX_OVERRIDE_DISPLAY_BYTES: usize = 64 * 1024;

/// Legacy exports may omit the last four columns. They remain displayable
/// but cannot satisfy the strict live catalog or a deployment review.
pub fn parse_flatpak_list_output(raw: &str) -> Vec<FlatpakAppInfo> {
    listing(raw, false).unwrap_or_default()
}

pub(super) fn catalog(raw: &str) -> Result<Vec<FlatpakAppInfo>, super::FlatpakError> {
    listing(raw, true).ok_or(super::FlatpakError::Unsupported)
}

fn listing(raw: &str, strict: bool) -> Option<Vec<FlatpakAppInfo>> {
    if raw.len() > MAX_FLATPAK_LIST_BYTES {
        return None;
    }
    let mut apps = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        if apps.len() >= MAX_FLATPAK_APPS {
            if strict {
                return None;
            }
            break;
        }
        // Never interpret a malformed continuation of a name as another app.
        let cols: Vec<&str> = line.splitn(10, '\t').collect();
        if cols.len() < 5 || validate_flatpak_app_id(cols[0]).is_err() {
            if strict {
                return None;
            }
            continue;
        }
        let col = |n: usize| cols.get(n).copied().unwrap_or_default();
        let name = sanitize_single_line(col(1), 128);
        let app = FlatpakAppInfo {
            app_id: col(0).into(),
            name: if name.is_empty() { col(0).into() } else { name },
            version: sanitize_single_line(col(2), 64),
            branch: sanitize_single_line(col(3), if strict { 255 } else { 64 }),
            origin: sanitize_single_line(col(4), 64),
            scope: FlatpakScope::from_installation(if strict { col(5) } else { col(5).trim() }),
            size: sanitize_single_line(col(6), 64),
            arch: sanitize_single_line(col(7), 64),
            active: sanitize_single_line(col(8), 12),
        };
        if strict
            && (cols.len() != 9
                || app.branch != col(3)
                || app.arch != col(7)
                || app.active != col(8)
                || !app.valid_ref()
                || (app.scope != FlatpakScope::Unknown
                    && !seen.insert((app.scope.clone(), app.full_ref()))))
        {
            return None;
        }
        apps.push(app);
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.app_id.cmp(&b.app_id))
            .then_with(|| a.scope.cmp(&b.scope))
            .then_with(|| a.branch.cmp(&b.branch))
            .then_with(|| a.arch.cmp(&b.arch))
    });
    Some(apps)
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
    home_read_only: bool,
    host_read_only: bool,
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
            for raw_tok in super::keyfile::tokens(val)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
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
                            self.home_read_only = allow && token.ends_with(":ro");
                        } else if base.eq_ignore_ascii_case("host") {
                            self.fs_host = allow;
                            self.host_read_only = allow && token.ends_with(":ro");
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Offline layering helper. The live probe passes the already merged Flatpak
/// info result alone and keeps the on-disk override separate for display.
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
        raw_effective: sanitize_terminal_text(info_text),
        home_read_only: acc.home_read_only,
        host_read_only: acc.host_read_only,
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

/// Build literal arguments for the exact deployment. The transport resolves
/// flatpak and systemd-run independently from the trusted system search path.
pub fn build_flatpak_launch_spec(
    app: &FlatpakAppInfo,
    commit: &str,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> Result<DetachedLaunchSpec, super::FlatpakError> {
    app.check()?;
    if !super::types::is_hash(commit, 64) || !commit.starts_with(&app.active) {
        return Err(super::FlatpakError::Changed);
    }
    Ok(build_scoped_launch_spec(
        "flatpak",
        vec![
            "run".into(),
            app.scope
                .as_flag()
                .ok_or(super::FlatpakError::Unsupported)?,
            format!("--commit={commit}"),
            app.full_ref(),
        ],
        search_path,
        user_systemd_active,
    ))
}
