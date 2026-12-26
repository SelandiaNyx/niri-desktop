//! Dynamic multi-vendor GPU offload, `AppLaunchProfile` wrapper composition, CPU affinity
//! pinning, and `systemd-run --user --scope` detached `.desktop` application launcher.
//!
//! - **What this file owns**: `GpuLaunchMode`, `AppLaunchSpec`, dynamic DRM GPU offload env
//!   resolution (`resolve_gpu_env_overrides`, `format_mesa_vk_device_select`), `AppLaunchProfile`
//!   wrapping (`gamemoderun`, `mangohud`, Wayland hints, validated `custom_env`), terminal wrapping,
//!   and `launch_desktop_app*`.
//! - **Explicitly does NOT own**: DRM/sysfs GPU topology probing (`hardware.rs`), per-app affinity
//!   persistence (`system_ops`), or `AppLaunchProfile` persistence (`device_tree.rs`).
//! - **Safety & degradation invariants**: Gracefully treats `Auto`, single-GPU, or unmatched
//!   topologies as no-ops; filters invalid `custom_env` keys/values; validates resolved executable
//!   paths; strips `LD_AUDIT`/`BASH_ENV`/`ENV`/`CDPATH` (preserving `LD_PRELOAD` for Steam/GameMode/
//!   MangoHud); wraps `std::process::Command` with async-signal-safe `setsid()` +
//!   `sched_setaffinity()` inside `pre_exec` so callers on the GTK4 main loop never panic.

use std::env;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::device_tree::{
    AppLaunchProfile, load_app_launch_profiles, validate_env_var_name, validate_env_var_value,
};
use crate::hardware::{
    GpuDeviceInfo, GpuKind, classify_gpu_kind, discover_gpus, format_dri_prime_pci_tag,
};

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
}

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

const MAX_EXEC_ARGS: usize = 1024;
const MAX_EXEC_ARG_BYTES: usize = 131_072; // Linux MAX_ARG_STRLEN (128 KiB)
const MAX_EXEC_TOTAL_BYTES: usize = 262_144;
const MAX_CUSTOM_ENV_OVERRIDES: usize = 128;
/// Hazardous linker/shell-startup vars stripped from GUI launches while preserving the full
/// desktop/GPU/game env (intentionally keeps `LD_PRELOAD` for Steam/GameMode/MangoHud hooks).
const HAZARDOUS_LAUNCH_ENV_REMOVALS: &[&str] = &["LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

fn resolve_launch_program(program: &str) -> Option<PathBuf> {
    if program.is_empty() || program.contains('\\') || program.chars().any(char::is_control) {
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
    !matches!(key, "SHELLOPTS" | "BASHOPTS" | "PS4")
        && validate_env_var_name(key).is_ok()
        && validate_env_var_value(value).is_ok()
        && !value.bytes().any(|b| b.is_ascii_control())
}

fn validate_exec_argv(argv: &[String]) -> bool {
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
    if trimmed.len() == 4
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        && trimmed != "0000"
    {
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
    let gpus = discover_gpus();
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        &gpus,
        &AppLaunchProfile::default(),
    )
}

fn build_app_launch_spec_with_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    profile: &AppLaunchProfile,
) -> Result<AppLaunchSpec, AppsStoreError> {
    let gpus = discover_gpus();
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        &gpus,
        profile,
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

    let mut cmd_chain = app.exec_argv.clone();
    let already_wrapped_mangohud = exec_basename_eq(&cmd_chain[0], "mangohud")
        || (exec_basename_eq(&cmd_chain[0], "gamemoderun")
            && cmd_chain
                .get(1)
                .is_some_and(|tok| exec_basename_eq(tok, "mangohud")));
    if profile.mangohud
        && !already_wrapped_mangohud
        && executable_in_path("mangohud", search_path)
    {
        cmd_chain.insert(0, "mangohud".to_string());
    }
    if profile.gamemode
        && !exec_basename_eq(&cmd_chain[0], "gamemoderun")
        && executable_in_path("gamemoderun", search_path)
    {
        cmd_chain.insert(0, "gamemoderun".to_string());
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

    let use_systemd_scope =
        user_systemd_active && executable_in_path("systemd-run", search_path);
    let (program, args) = if use_systemd_scope {
        // Launch inside a transient `app.slice` user scope so spawned desktop apps do not inherit
        // `niridesk-shell.service`'s cgroup memory accounting or get killed on shell restart.
        let mut s_args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            target_prog,
        ];
        s_args.extend(target_args);
        ("systemd-run".to_string(), s_args)
    } else {
        (target_prog, target_args)
    };

    Ok(AppLaunchSpec {
        program,
        args,
        env_overrides,
        custom_env_overrides,
        env_removals,
        use_systemd_scope,
    })
}

/// Spawn a `.desktop` application isolated from `niridesk-shell.service`'s cgroup (`systemd-run
/// --user --scope --slice=app.slice` when user systemd is active, with `setsid` fallback),
/// wrapping `Terminal=true` apps in the user's installed terminal emulator, applying iGPU/dGPU
/// routing, and honoring any per-app CPU core binding (`cpu_affinity_prefs.json`) and launch
/// recipe (`app_launch_profiles.json`).
pub fn launch_desktop_app(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
) -> Result<u32, AppsStoreError> {
    let state_dir = state_root_dir();
    let effective_gpu = if gpu_override == GpuLaunchMode::Auto {
        crate::system_ops::load_gpu_app_routing_prefs(&state_dir)
            .get(&app.desktop_id)
            .copied()
            .unwrap_or(GpuLaunchMode::Auto)
    } else {
        gpu_override
    };
    let saved_cpus = crate::system_ops::load_cpu_affinity_prefs(&state_dir)
        .remove(&app.desktop_id);
    launch_desktop_app_with_affinity(app, effective_gpu, saved_cpus.as_deref())
}

/// Spawn a `.desktop` application with explicit optional CPU affinity (`sched_setaffinity`
/// applied safely inside post-fork `pre_exec`, inherited cleanly across `systemd-run --scope`)
/// and automatic per-app `AppLaunchProfile` hydration from `app_launch_profiles.json`.
pub fn launch_desktop_app_with_affinity(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    cpu_affinity: Option<&[u32]>,
) -> Result<u32, AppsStoreError> {
    let profile = load_app_launch_profiles(&state_root_dir())
        .remove(&app.desktop_id)
        .unwrap_or_default();
    launch_desktop_app_with_profile(app, gpu_override, cpu_affinity, &profile)
}

/// Spawn a `.desktop` application with explicit CPU affinity and an explicit [`AppLaunchProfile`].
pub fn launch_desktop_app_with_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    cpu_affinity: Option<&[u32]>,
    profile: &AppLaunchProfile,
) -> Result<u32, AppsStoreError> {
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_app_launch_spec_with_profile(
        app,
        gpu_override,
        path_str,
        user_systemd_is_active(),
        profile,
    )?;

    let cpu_mask: Option<libc::cpu_set_t> = cpu_affinity
        .filter(|list| !list.is_empty())
        .and_then(|list| crate::system_ops::build_libc_cpu_set(list).ok());

    let resolved_prog = resolve_launch_program(&spec.program)
        .ok_or_else(|| AppsStoreError::InvalidExec(app.desktop_id.clone()))?;
    let mut cmd = Command::new(resolved_prog);
    if spec.use_systemd_scope {
        // s_args[0..6] = ["--user", "--scope", "--slice=app.slice", "--quiet", "--collect", "--"]
        let (Some(head), Some(target), Some(tail)) =
            (spec.args.get(..6), spec.args.get(6), spec.args.get(7..))
        else { return Err(AppsStoreError::InvalidExec(app.desktop_id.clone())); };
        let resolved_target = resolve_launch_program(target)
            .ok_or_else(|| AppsStoreError::InvalidExec(app.desktop_id.clone()))?;
        cmd.args(head).arg(resolved_target).args(tail);
    } else {
        cmd.args(&spec.args);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    if let Some(ref cwd) = app.working_dir
        && cwd.is_dir()
    {
        cmd.current_dir(cwd);
    }

    for k in HAZARDOUS_LAUNCH_ENV_REMOVALS.iter().copied().chain(spec.env_removals) {
        cmd.env_remove(k);
    }
    for (k, v) in spec.env_overrides {
        cmd.env(k, v);
    }
    for (k, v) in spec.custom_env_overrides {
        cmd.env(k, v);
    }

    // SAFETY: `setsid()` and `sched_setaffinity()` with a pre-built stack `cpu_set_t`
    // are async-signal-safe with zero heap allocation in post-fork `pre_exec`.
    unsafe {
        cmd.pre_exec(move || {
            let _ = libc::setsid();
            if let Some(ref mask) = cpu_mask {
                let _ = libc::sched_setaffinity(
                    0,
                    std::mem::size_of::<libc::cpu_set_t>(),
                    mask,
                );
            }
            Ok(())
        });
    }

    // Spawn with `std::process::Command` so callers on the GTK4 main loop (outside any Tokio
    // reactor) never panic in `tokio::process`'s `pidfd_reaper` on `Child` drop.
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name(format!("reap-{pid}"))
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

fn detect_terminal_emulator_in(search_path: Option<&str>) -> (&'static str, &'static [&'static str]) {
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
