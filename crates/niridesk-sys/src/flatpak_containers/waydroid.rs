//! Waydroid Android session probing, installed app discovery, icon resolution, and detached launch.
//!
//! - **Owns**: `WaydroidSessionStatus`, `WaydroidAppInfo`, `WaydroidAppsReport`, XDG icon dir
//!   resolution, `waydroid status` / `app list` parsers, launch spec builder, and runtime probes.
//! - **Does NOT own**: Waydroid LXC cpuset pinning (`system_ops/gaming_and_affinity/`), Flatpak
//!   (`flatpak.rs`), Docker/Podman (`containers.rs`), or shared validators (`common.rs`).
//! - **Safety & degradation boundaries**: Validates Android package names before launch; missing
//!   `waydroid` binary or stopped session degrades cleanly to default/empty reports.

use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::{SystemOpsError, command_in_path};

use super::common::{
    DetachedLaunchSpec, PROBE_TIMEOUT, build_scoped_launch_spec, executable_in_search_path,
    run_cmd_captured, sanitize_single_line, sanitize_terminal_text, spawn_detached_with_reaper,
    user_systemd_is_active, validate_android_package_name,
};

const MAX_WAYDROID_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_WAYDROID_APPS: usize = 1024;
const MAX_CATEGORIES_PER_APP: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidSessionStatus {
    pub waydroid_installed: bool,
    pub session_running: bool,
    pub container_running: bool,
    pub session_state: String,
    pub container_state: String,
    pub ip_address: Option<String>,
    pub wayland_display: Option<String>,
    pub vendor_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppInfo {
    pub name: String,
    pub package_name: String,
    pub categories: Vec<String>,
    pub icon_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppsReport {
    pub waydroid_installed: bool,
    pub session_status: WaydroidSessionStatus,
    pub apps: Vec<WaydroidAppInfo>,
    pub error: Option<String>,
}

/// Resolve `$XDG_DATA_HOME/waydroid/data/icons` dynamically (or `$HOME/.local/share/...`).
pub fn default_waydroid_icons_dir() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".local/share"))
        })
        .map(|d| d.join("waydroid/data/icons"))
}

/// Parse `waydroid status` output into structured session & container states.
pub fn parse_waydroid_status_output(raw: &str, waydroid_installed: bool) -> WaydroidSessionStatus {
    let mut status = WaydroidSessionStatus {
        waydroid_installed,
        ..WaydroidSessionStatus::default()
    };
    for line in raw.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = sanitize_single_line(v, 128);
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "session" => {
                status.session_running = val.eq_ignore_ascii_case("RUNNING");
                status.session_state = val;
            }
            "container" => {
                status.container_running = val.eq_ignore_ascii_case("RUNNING");
                status.container_state = val;
            }
            "ip address" => status.ip_address = Some(val),
            "wayland display" => status.wayland_display = Some(val),
            "vendor type" => status.vendor_type = Some(val),
            _ => {}
        }
    }
    status
}

/// Parse `waydroid app list` output into validated [`WaydroidAppInfo`] entries, checking `icons_dir`
/// for matching `<package_name>.png` icons when provided.
pub fn parse_waydroid_app_list_output(
    raw: &str,
    icons_dir: Option<&Path>,
) -> Vec<WaydroidAppInfo> {
    if raw.len() > MAX_WAYDROID_LIST_BYTES {
        return Vec::new();
    }
    let mut apps = Vec::new();
    let mut seen_pkgs = HashSet::new();

    let mut cur_name: Option<String> = None;
    let mut cur_pkg: Option<String> = None;
    let mut cur_cats: Vec<String> = Vec::new();
    let mut reading_cats = false;

    let mut flush = |name_opt: &mut Option<String>,
                     pkg_opt: &mut Option<String>,
                     cats: &mut Vec<String>,
                     out: &mut Vec<WaydroidAppInfo>| {
        if let Some(pkg) = pkg_opt.take()
            && out.len() < MAX_WAYDROID_APPS
            && validate_android_package_name(&pkg).is_ok()
            && seen_pkgs.insert(pkg.clone())
        {
            let name = name_opt
                .take()
                .map(|n| sanitize_single_line(&n, 128))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| pkg.clone());
            let icon_path = icons_dir
                .map(|dir| dir.join(format!("{pkg}.png")))
                .filter(|p| p.is_file());
            out.push(WaydroidAppInfo {
                name,
                package_name: pkg,
                categories: std::mem::take(cats),
                icon_path,
            });
        } else {
            *name_opt = None;
            *pkg_opt = None;
            cats.clear();
        }
    };

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Name:") {
            flush(&mut cur_name, &mut cur_pkg, &mut cur_cats, &mut apps);
            cur_name = Some(rest.trim().to_string());
            reading_cats = false;
        } else if let Some(rest) = trimmed.strip_prefix("packageName:") {
            cur_pkg = Some(rest.trim().to_string());
            reading_cats = false;
        } else if trimmed.trim_start().starts_with("categories:") {
            reading_cats = true;
        } else if reading_cats && (trimmed.starts_with('\t') || trimmed.starts_with(' ')) {
            if cur_cats.len() < MAX_CATEGORIES_PER_APP {
                let cat = sanitize_single_line(trimmed, 128);
                if !cat.is_empty() {
                    cur_cats.push(cat);
                }
            }
        } else {
            reading_cats = false;
        }
    }
    flush(&mut cur_name, &mut cur_pkg, &mut cur_cats, &mut apps);

    apps.sort_by(|a, b| {
        let a_launch = a
            .categories
            .iter()
            .any(|c| c == "android.intent.category.LAUNCHER");
        let b_launch = b
            .categories
            .iter()
            .any(|c| c == "android.intent.category.LAUNCHER");
        b_launch
            .cmp(&a_launch)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.package_name.cmp(&b.package_name))
    });
    apps
}

/// Build the detached launch spec for a Waydroid Android app.
pub fn build_waydroid_launch_spec(
    package_name: &str,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> Result<DetachedLaunchSpec, SystemOpsError> {
    let clean_pkg = validate_android_package_name(package_name)?;
    Ok(build_scoped_launch_spec(
        "waydroid",
        vec![
            "app".to_string(),
            "launch".to_string(),
            clean_pkg.to_string(),
        ],
        search_path,
        user_systemd_active,
    ))
}

/// Probe live Waydroid session & container runtime status (`waydroid status`).
pub async fn probe_waydroid_session_status() -> WaydroidSessionStatus {
    if !command_in_path("waydroid") {
        return WaydroidSessionStatus::default();
    }
    let args = vec!["status".to_string()];
    match run_cmd_captured("waydroid", &args, PROBE_TIMEOUT, "waydroid status").await {
        Ok(out) => {
            let combined = if out.stdout.trim().is_empty() {
                out.stderr
            } else {
                out.stdout
            };
            parse_waydroid_status_output(&combined, true)
        }
        Err(_) => WaydroidSessionStatus {
            waydroid_installed: true,
            ..WaydroidSessionStatus::default()
        },
    }
}

/// Probe installed Waydroid Android apps (`waydroid app list`) when the Waydroid session is active.
pub async fn probe_waydroid_apps() -> WaydroidAppsReport {
    let session_status = probe_waydroid_session_status().await;
    if !session_status.waydroid_installed {
        return WaydroidAppsReport::default();
    }
    if !session_status.session_running {
        return WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: Vec::new(),
            error: None,
        };
    }

    let args = vec!["app".to_string(), "list".to_string()];
    let icons_dir = default_waydroid_icons_dir();
    match run_cmd_captured("waydroid", &args, PROBE_TIMEOUT, "waydroid app list").await {
        Ok(out) if out.success => WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: parse_waydroid_app_list_output(&out.stdout, icons_dir.as_deref()),
            error: None,
        },
        Ok(out) => {
            let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
            WaydroidAppsReport {
                waydroid_installed: true,
                session_status,
                apps: Vec::new(),
                error: Some(if detail.is_empty() {
                    format!("waydroid app list exited with status {}", out.code)
                } else {
                    detail
                }),
            }
        }
        Err(err) => WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Launch an installed Waydroid Android application detached inside `app.slice`.
pub fn launch_waydroid_app(package_name: &str) -> Result<u32, SystemOpsError> {
    let env_path = env::var_os("PATH");
    if !executable_in_search_path("waydroid", env_path.as_deref()) {
        return Err(SystemOpsError::CommandFailed(
            "waydroid binary is not installed".into(),
        ));
    }
    let spec =
        build_waydroid_launch_spec(package_name, env_path.as_deref(), user_systemd_is_active())?;
    spawn_detached_with_reaper(&spec)
}
