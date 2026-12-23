//! Flatpak application enumeration, Flatseal-style `[Context]` sandbox permission parsing,
//! per-user override mutations, detached `app.slice` launch, update-all, and scoped removal.
//!
//! - **Owns**: `FlatpakScope`, `FlatpakAppInfo`, `FlatpakAppsReport`, `FlatpakPermission`,
//!   `FlatpakPermissions`, list/permission parsers, override builders, and async runtime operations.
//! - **Does NOT own**: Docker/Podman containers (`containers.rs`), Waydroid (`waydroid.rs`), or
//!   shared validators/subprocess helpers (`common.rs`).
//! - **Safety & degradation boundaries**: All IDs pass `validate_flatpak_app_id`; missing `flatpak`
//!   binary degrades cleanly to `flatpak_installed: false` on probe or typed error on mutation.

use std::env;
use std::ffi::OsStr;

use serde::{Deserialize, Serialize};

use crate::system_ops::{SystemOpsError, command_in_path};

use super::common::{
    DetachedLaunchSpec, FLATPAK_MUTATE_TIMEOUT, OVERRIDE_TIMEOUT, PROBE_TIMEOUT,
    build_scoped_launch_spec, executable_in_search_path, is_polkit_auth_denial, run_cmd_captured,
    sanitize_terminal_text, spawn_detached_with_reaper, user_systemd_is_active,
    validate_flatpak_app_id,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FlatpakScope {
    User,
    System,
}

impl FlatpakScope {
    pub fn as_flag(self) -> &'static str {
        match self {
            Self::User => "--user",
            Self::System => "--system",
        }
    }

    pub fn from_installation(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "user" || lower.starts_with("user ") || lower.starts_with("per-user") {
            Self::User
        } else {
            Self::System
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppInfo {
    pub app_id: String,
    pub name: String,
    pub version: String,
    pub branch: String,
    pub origin: String,
    pub scope: FlatpakScope,
    pub size: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppsReport {
    pub flatpak_installed: bool,
    pub apps: Vec<FlatpakAppInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlatpakPermission {
    Network,
    Ipc,
    Wayland,
    X11,
    PulseAudio,
    DriGpu,
    AllDevices,
    Bluetooth,
    FsHome,
    FsHost,
}

impl FlatpakPermission {
    pub const ALL: [Self; 10] = [
        Self::Network,
        Self::Ipc,
        Self::Wayland,
        Self::X11,
        Self::PulseAudio,
        Self::DriGpu,
        Self::AllDevices,
        Self::Bluetooth,
        Self::FsHome,
        Self::FsHost,
    ];
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakPermissions {
    pub app_id: String,
    pub network: bool,
    pub ipc: bool,
    pub wayland: bool,
    pub x11: bool,
    pub pulseaudio: bool,
    pub dri_gpu: bool,
    pub all_devices: bool,
    pub bluetooth: bool,
    pub fs_home: bool,
    pub fs_host: bool,
    pub has_user_overrides: bool,
    pub raw_overrides: String,
}

/// Parse `flatpak list --app --columns=application,name,version,branch,origin,installation,size`.
pub fn parse_flatpak_list_output(raw: &str) -> Vec<FlatpakAppInfo> {
    let mut apps = Vec::new();
    for line in raw.lines() {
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
        let name = if raw_name.is_empty() {
            app_id.to_string()
        } else {
            raw_name.to_string()
        };
        let version = cols.get(2).map_or("", |s| s.trim()).to_string();
        let branch = cols.get(3).map_or("", |s| s.trim()).to_string();
        let origin = cols.get(4).map_or("", |s| s.trim()).to_string();
        let scope = cols
            .get(5)
            .map_or(FlatpakScope::System, |s| FlatpakScope::from_installation(s));
        let size = cols.get(6).map_or("", |s| s.trim()).to_string();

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
            if line.starts_with('[') && line.ends_with(']') {
                in_context = line.eq_ignore_ascii_case("[Context]");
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

    let sanitized_override = sanitize_terminal_text(override_text).trim().to_string();
    let has_user_overrides = sanitized_override.lines().any(|raw| {
        let t = raw.trim();
        !t.is_empty() && !t.starts_with('#') && !t.starts_with('[') && t.contains('=')
    });

    FlatpakPermissions {
        app_id: app_id.to_string(),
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

/// Probe all installed user & system Flatpak applications.
/// Returns `flatpak_installed: false` cleanly when `flatpak` is not present.
pub async fn probe_flatpak_apps() -> FlatpakAppsReport {
    if !command_in_path("flatpak") {
        return FlatpakAppsReport::default();
    }

    let args = vec![
        "list".to_string(),
        "--app".to_string(),
        "--columns=application,name,version,branch,origin,installation,size".to_string(),
    ];
    match run_cmd_captured("flatpak", &args, PROBE_TIMEOUT, "flatpak list").await {
        Ok(out) if out.success => FlatpakAppsReport {
            flatpak_installed: true,
            apps: parse_flatpak_list_output(&out.stdout),
            error: None,
        },
        Ok(out) => {
            let err = sanitize_terminal_text(&out.stderr).trim().to_string();
            FlatpakAppsReport {
                flatpak_installed: true,
                apps: Vec::new(),
                error: Some(if err.is_empty() {
                    format!("flatpak list exited with status {}", out.code)
                } else {
                    err
                }),
            }
        }
        Err(err) => FlatpakAppsReport {
            flatpak_installed: true,
            apps: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Probe structured sandbox permissions and per-user overrides for an installed Flatpak app.
pub async fn probe_flatpak_permissions(app_id: &str) -> Result<FlatpakPermissions, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?.to_string();
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let info_args = vec![
        "info".to_string(),
        "--show-permissions".to_string(),
        clean_id.clone(),
    ];
    let ovr_args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--show".to_string(),
        clean_id.clone(),
    ];

    let (info_res, ovr_res) = tokio::join!(
        run_cmd_captured("flatpak", &info_args, PROBE_TIMEOUT, "flatpak info"),
        run_cmd_captured("flatpak", &ovr_args, PROBE_TIMEOUT, "flatpak override --show"),
    );

    let info_out = info_res?;
    if !info_out.success {
        let detail = sanitize_terminal_text(&info_out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak info --show-permissions failed for {clean_id}")
        } else {
            detail
        }));
    }

    let ovr_text = match ovr_res {
        Ok(o) if o.success => o.stdout,
        _ => String::new(),
    };

    Ok(parse_flatpak_permissions(&clean_id, &info_out.stdout, &ovr_text))
}

/// Apply a single per-user Flatpak sandbox override (`flatpak override --user ...`, no sudo).
pub async fn set_flatpak_permission(
    app_id: &str,
    perm: FlatpakPermission,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let args = build_flatpak_override_args(app_id, perm, allow)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let out = run_cmd_captured("flatpak", &args, OVERRIDE_TIMEOUT, "flatpak override").await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak override exited with status {}", out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Reset all per-user sandbox overrides for `app_id` (`flatpak override --user --reset <app_id>`).
pub async fn reset_flatpak_overrides(app_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--reset".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        OVERRIDE_TIMEOUT,
        "flatpak override --reset",
    )
    .await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak override --reset exited with status {}", out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Launch a Flatpak application detached inside `app.slice` (with direct `flatpak run` fallback).
pub fn launch_flatpak_app(app_id: &str) -> Result<u32, SystemOpsError> {
    let env_path = env::var_os("PATH");
    if !executable_in_search_path("flatpak", env_path.as_deref()) {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let spec = build_flatpak_launch_spec(app_id, env_path.as_deref(), user_systemd_is_active())?;
    spawn_detached_with_reaper(&spec)
}

/// Update all installed Flatpak apps and runtimes (`flatpak update -y --noninteractive`).
pub async fn update_all_flatpaks() -> Result<String, SystemOpsError> {
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let args = vec![
        "update".to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak update",
    )
    .await?;
    if !out.success {
        let err = sanitize_terminal_text(&out.stderr).trim().to_string();
        if is_polkit_auth_denial(out.code, &err) {
            return Err(SystemOpsError::PermissionDenied(
                "Flatpak system authorization cancelled or denied".into(),
            ));
        }
        return Err(SystemOpsError::CommandFailed(if err.is_empty() {
            format!("flatpak update exited with status {}", out.code)
        } else {
            err
        }));
    }
    let summary = sanitize_terminal_text(&out.stdout)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| "Nothing to do.".to_string());
    Ok(summary)
}

/// Uninstall an installed Flatpak application in its owning scope (`--user` or `--system`).
pub async fn uninstall_flatpak_app(
    app_id: &str,
    scope: FlatpakScope,
) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let args = vec![
        "uninstall".to_string(),
        scope.as_flag().to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak uninstall",
    )
    .await?;
    if !out.success {
        let err = sanitize_terminal_text(&out.stderr).trim().to_string();
        if is_polkit_auth_denial(out.code, &err) {
            return Err(SystemOpsError::PermissionDenied(
                "Flatpak system authorization cancelled or denied".into(),
            ));
        }
        return Err(SystemOpsError::CommandFailed(if err.is_empty() {
            format!("flatpak uninstall exited with status {}", out.code)
        } else {
            err
        }));
    }
    Ok(())
}
