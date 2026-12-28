//! Dynamic multi-vendor GPU offload, `AppLaunchProfile` wrapper composition, CPU affinity
//! pinning, and `systemd-run --user --scope` detached `.desktop` application launcher.
//!
//! - **What this file owns**: `GpuLaunchMode`, `AppLaunchSpec`, dynamic DRM GPU offload env
//!   resolution (`resolve_gpu_env_overrides`, `format_mesa_vk_device_select`), `AppLaunchProfile`
//!   wrapping (`gamemoderun`, `mangohud`, Wayland hints, validated `custom_env`), terminal wrapping,
//!   and scope argv. Actual execution and rereading of launcher identity
//!   belong to launch.rs. The desktop_launch module owns child lifetimes.
//! - Missing optional tools, unavailable GPUs and invalid recipes affect
//!   only that part of the request. Keep these adjustments visible to callers.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

use crate::device_tree::{
    AppLaunchProfile, MAX_CUSTOM_ENV_OVERRIDES, validate_env_var_name, validate_env_var_value,
};
use crate::hardware::{GpuDeviceInfo, GpuKind, classify_gpu_kind, format_dri_prime_pci_tag};

use super::{AppsStoreError, DesktopAppEntry, executable_in_path, is_executable_regular_file};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuLaunchMode {
    #[default]
    Auto,
    Igpu,
    Dgpu,
}

impl GpuLaunchMode {
    pub fn from_legacy_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "igpu" | "integrated" => Self::Igpu,
            "dgpu" | "discrete" | "arc" | "xe" => Self::Dgpu,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AppLaunchSpec {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) env_overrides: Vec<(&'static str, String)>,
    pub(super) custom_env_overrides: Vec<(String, String)>,
    pub(super) env_removals: Vec<&'static str>,
    pub(super) use_systemd_scope: bool,
    pub(super) adjustments: Vec<super::launch::LaunchAdjustment>,
}

pub use super::launch::{
    launch_desktop_app, launch_desktop_app_with_affinity, launch_desktop_app_with_profile,
};

const MAX_EXEC_ARGS: usize = 1024;
const MAX_EXEC_ARG_BYTES: usize = 131_072; // Linux MAX_ARG_STRLEN (128 KiB)
const MAX_EXEC_TOTAL_BYTES: usize = 262_144;

pub(super) fn resolve_launch_program(program: &str) -> Option<PathBuf> {
    if program.is_empty() || program.chars().any(char::is_control) {
        return None;
    }
    if !program.contains('/') {
        return crate::cmd_env::resolve_abs_bin_in_path(program);
    }
    let path = Path::new(program);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    is_executable_regular_file(path).then(|| path.to_path_buf())
}

fn is_safe_custom_env_override(key: &str, value: &str) -> bool {
    validate_env_var_name(key).is_ok() && validate_env_var_value(value).is_ok()
}

pub(super) fn validate_exec_argv(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    if argv.len() > MAX_EXEC_ARGS
        || first.trim().is_empty()
        || first.starts_with('-')
        || first.bytes().any(|b| b.is_ascii_control())
    {
        return false;
    }
    let mut total_bytes = 0_usize;
    for arg in argv {
        if arg.contains('\0') || arg.len() > MAX_EXEC_ARG_BYTES {
            return false;
        }
        total_bytes = total_bytes.saturating_add(arg.len());
        if total_bytes > MAX_EXEC_TOTAL_BYTES {
            return false;
        }
    }
    true
}

fn normalize_pci_id_4hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) && trimmed != "0000" {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn format_mesa_vk_device_select(
    target: &GpuDeviceInfo,
    all_gpus: &[GpuDeviceInfo],
) -> Option<String> {
    let vendor = normalize_pci_id_4hex(&target.vendor_id)?;
    let device = normalize_pci_id_4hex(&target.device_id)?;
    // Only set `MESA_VK_DEVICE_SELECT=vendor:device` when the pair uniquely identifies the target;
    // identical multi-GPU setups rely on `DRI_PRIME=pci-...` instead.
    let match_count = all_gpus
        .iter()
        .filter(|g| {
            normalize_pci_id_4hex(&g.vendor_id).as_deref() == Some(vendor.as_str())
                && normalize_pci_id_4hex(&g.device_id).as_deref() == Some(device.as_str())
        })
        .count();
    if match_count == 1 {
        Some(format!("{vendor}:{device}"))
    } else {
        None
    }
}

/// Resolve vendor-accurate PRIME / Vulkan device-selection environment overrides from discovered
/// DRM GPUs, degrading to no-op on `Auto`, single-GPU, or unmatched topologies.
fn resolve_gpu_env_overrides(
    effective_gpu: GpuLaunchMode,
    gpus: &[GpuDeviceInfo],
) -> (Vec<(&'static str, String)>, Vec<&'static str>) {
    if effective_gpu == GpuLaunchMode::Auto || gpus.len() <= 1 {
        return (Vec::new(), Vec::new());
    }

    let target_kind = match effective_gpu {
        GpuLaunchMode::Dgpu => GpuKind::Discrete,
        GpuLaunchMode::Igpu => GpuKind::Integrated,
        GpuLaunchMode::Auto => return (Vec::new(), Vec::new()),
    };

    let Some(target) = gpus
        .iter()
        .find(|gpu| classify_gpu_kind(gpu) == target_kind)
    else {
        return (Vec::new(), Vec::new());
    };

    if target.driver.trim().eq_ignore_ascii_case("nvidia") {
        let overrides = vec![
            ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
            ("DRI_PRIME", "1".to_string()),
        ];
        let removals = vec!["MESA_VK_DEVICE_SELECT"];
        return (overrides, removals);
    }

    let mut overrides = Vec::new();
    if let Some(pci_tag) = format_dri_prime_pci_tag(&target.pci_bdf) {
        overrides.push(("DRI_PRIME", pci_tag));
    } else if effective_gpu == GpuLaunchMode::Dgpu {
        overrides.push(("DRI_PRIME", "1".to_string()));
    }
    if let Some(vk_select) = format_mesa_vk_device_select(target, gpus) {
        overrides.push(("MESA_VK_DEVICE_SELECT", vk_select));
    }
    // Clear inherited NVIDIA offload vars so Mesa iGPU/dGPU selection isn't hijacked by parent env.
    let removals = vec![
        "__NV_PRIME_RENDER_OFFLOAD",
        "__GLX_VENDOR_LIBRARY_NAME",
        "__VK_LAYER_NV_optimus",
    ];
    (overrides, removals)
}

#[cfg(test)]
pub(super) fn build_app_launch_spec(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> Result<AppLaunchSpec, AppsStoreError> {
    let gpus = crate::hardware::discover_gpus();
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        &gpus,
        &AppLaunchProfile::default(),
    )
}

#[cfg(test)]
pub(super) fn build_app_launch_spec_with_gpus(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    gpus: &[GpuDeviceInfo],
) -> Result<AppLaunchSpec, AppsStoreError> {
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        gpus,
        &AppLaunchProfile::default(),
    )
}

fn exec_basename_eq(token: &str, expected: &str) -> bool {
    Path::new(token)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name == expected)
}

pub(super) fn build_app_launch_spec_with_gpus_and_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    gpus: &[GpuDeviceInfo],
    profile: &AppLaunchProfile,
) -> Result<AppLaunchSpec, AppsStoreError> {
    if !validate_exec_argv(&app.exec_argv) {
        return Err(AppsStoreError::InvalidExec(app.desktop_id.clone()));
    }

    use super::launch::LaunchAdjustment;
    let mut adjustments = Vec::new();
    let mut cmd_chain = app.exec_argv.clone();
    let already_wrapped_mangohud = exec_basename_eq(&cmd_chain[0], "mangohud")
        || (exec_basename_eq(&cmd_chain[0], "gamemoderun")
            && cmd_chain
                .get(1)
                .is_some_and(|tok| exec_basename_eq(tok, "mangohud")));
    // Do not double-wrap an existing GameMode launcher. When MangoHud
    // is added it belongs immediately inside that launcher.
    let wrapped_game = exec_basename_eq(&cmd_chain[0], "gamemoderun");
    if profile.mangohud && !already_wrapped_mangohud {
        if executable_in_path("mangohud", search_path) {
            cmd_chain.insert(usize::from(wrapped_game), "mangohud".to_string());
        } else {
            adjustments.push(LaunchAdjustment::MangoHud);
        }
    }
    if profile.gamemode && !wrapped_game {
        if executable_in_path("gamemoderun", search_path) {
            cmd_chain.insert(0, "gamemoderun".to_string());
        } else {
            adjustments.push(LaunchAdjustment::GameMode);
        }
    }

    let (target_prog, target_args): (String, Vec<String>) = if app.terminal {
        let (term_bin, term_flags) = detect_terminal_emulator_in(search_path);
        let mut wrapped: Vec<String> = term_flags.iter().map(|f| (*f).to_string()).collect();
        wrapped.extend(cmd_chain);
        (term_bin.to_string(), wrapped)
    } else {
        (cmd_chain[0].clone(), cmd_chain[1..].to_vec())
    };

    let effective_gpu = match gpu_override {
        GpuLaunchMode::Auto if app.prefers_dgpu => GpuLaunchMode::Dgpu,
        other => other,
    };
    let (mut env_overrides, env_removals) = resolve_gpu_env_overrides(effective_gpu, gpus);
    if gpu_override != GpuLaunchMode::Auto
        && env_overrides.is_empty()
        && !gpus.iter().any(|gpu| {
            matches!(
                (classify_gpu_kind(gpu), gpu_override),
                (GpuKind::Discrete, GpuLaunchMode::Dgpu)
                    | (GpuKind::Integrated, GpuLaunchMode::Igpu)
            )
        })
    {
        adjustments.push(LaunchAdjustment::Gpu);
    }
    if profile.force_wayland {
        env_overrides.push(("PROTON_ENABLE_WAYLAND", "1".to_string()));
        env_overrides.push(("SDL_VIDEODRIVER", "wayland".to_string()));
        env_overrides.push(("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()));
    }

    let mut custom_env_overrides =
        Vec::with_capacity(profile.custom_env.len().min(MAX_CUSTOM_ENV_OVERRIDES));
    for (k, v) in &profile.custom_env {
        if custom_env_overrides.len() >= MAX_CUSTOM_ENV_OVERRIDES {
            break;
        }
        if is_safe_custom_env_override(k, v) {
            custom_env_overrides.push((k.clone(), v.clone()));
        }
    }

    if custom_env_overrides.len() != profile.custom_env.len() {
        adjustments.push(LaunchAdjustment::Recipe);
    }
    let use_systemd_scope = user_systemd_active && executable_in_path("systemd-run", search_path);
    let (program, args) = if use_systemd_scope {
        // Launch inside a transient `app.slice` user scope so spawned desktop apps do not inherit
        // `niridesk-shell.service`'s cgroup memory accounting or get killed on shell restart.
        let s_args = crate::desktop_launch::scope_args(target_prog, target_args);
        ("systemd-run".to_string(), s_args)
    } else {
        (target_prog, target_args)
    };

    Ok(AppLaunchSpec {
        adjustments,
        program,
        args,
        env_overrides,
        custom_env_overrides,
        env_removals,
        use_systemd_scope,
    })
}

fn detect_terminal_emulator_in(
    search_path: Option<&str>,
) -> (&'static str, &'static [&'static str]) {
    for (bin, exec_flags) in [
        ("alacritty", &["-e"][..]),
        ("kitty", &["--"][..]),
        ("foot", &["--"][..]),
        ("ghostty", &["-e"][..]),
        ("wezterm", &["start", "--"][..]),
        ("konsole", &["-e"][..]),
    ] {
        if executable_in_path(bin, search_path) {
            return (bin, exec_flags);
        }
    }
    ("alacritty", &["-e"])
}
