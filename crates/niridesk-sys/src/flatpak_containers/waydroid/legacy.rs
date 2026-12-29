//! Compatibility parsers for saved command output and old command-plan tests.
//! These functions never invoke Waydroid. Parsed text cannot authorize a launch.
//! In particular, listing Android packages via the CLI may thaw a frozen guest.

use super::super::common::{
    DetachedLaunchSpec, build_scoped_launch_spec, sanitize_single_line,
    validate_android_package_name,
};
use super::{WaydroidAppInfo, WaydroidSessionStatus};
use crate::system_ops::SystemOpsError;
use std::{collections::HashSet, ffi::OsStr, path::Path};

const MAX_WAYDROID_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_WAYDROID_APPS: usize = 1024;
const MAX_CATEGORIES_PER_APP: usize = 32;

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
pub fn parse_waydroid_app_list_output(raw: &str, icons_dir: Option<&Path>) -> Vec<WaydroidAppInfo> {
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

/// Compatibility plan only. Interactive launch requires a reviewed desktop identity.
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
