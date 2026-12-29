//! One worker-side launch path for Studio and Omni-Ray. Match the current
//! XDG entry before honoring a selection, load only its committed settings,
//! and report optional fallbacks. A spawn receipt identifies a request. It
//! does not assert that an application has mapped a window or used a GPU.

mod waydroid;

use super::launch_spec::{build_app_launch_spec_with_gpus_and_profile, resolve_launch_program};
use super::{AppsStoreError, DesktopAppEntry, GpuLaunchMode, scan_desktop_apps};
use crate::{
    WaydroidLaunch,
    app_preferences::{AppPreference as Value, PreferenceKind as Kind, launch_value},
    db::state_root_dir,
    desktop_launch,
    device_tree::AppLaunchProfile,
    hardware::discover_gpus,
};
use std::{env, path::Path, process::Command};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAdjustment {
    Cpu,
    Gpu,
    GameMode,
    MangoHud,
    Recipe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReport {
    pub pid: u32,
    pub adjustments: Vec<LaunchAdjustment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchError {
    EntryChanged,
    Unavailable,
}

/// Call from a blocking worker. A hidden, removed or shadowed launcher must
/// not be replaced by an unrelated entry with a similar title or command.
pub fn launch_current_desktop_app(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
) -> Result<LaunchReport, LaunchError> {
    if WaydroidLaunch::requires_review(app) {
        return Err(LaunchError::Unavailable);
    }
    if crate::validate_desktop_id(&app.desktop_id).is_err() || !scan_desktop_apps().contains(app) {
        return Err(LaunchError::EntryChanged);
    }
    from_settings(app, gpu, &state_root_dir()).map_err(|_| LaunchError::Unavailable)
}

struct Settings {
    gpu: GpuLaunchMode,
    cpus: Vec<u32>,
    profile: AppLaunchProfile,
    adjustments: Vec<LaunchAdjustment>,
}

impl Settings {
    fn read(app: &DesktopAppEntry, gpu: GpuLaunchMode, state: &Path) -> Self {
        let mut adjustments = Vec::new();
        let read = |kind| launch_value(state, &app.desktop_id, kind);
        let gpu = if gpu == GpuLaunchMode::Auto {
            match read(Kind::Gpu) {
                Ok(Value::Gpu(mode)) => mode,
                _ => {
                    adjustments.push(LaunchAdjustment::Gpu);
                    GpuLaunchMode::Auto
                }
            }
        } else {
            gpu
        };
        let cpus = match read(Kind::Cpu) {
            Ok(Value::Cpu(ids)) => ids,
            _ => {
                adjustments.push(LaunchAdjustment::Cpu);
                Vec::new()
            }
        };
        let profile = match read(Kind::Launch) {
            Ok(Value::Launch(profile)) => profile,
            _ => {
                adjustments.push(LaunchAdjustment::Recipe);
                AppLaunchProfile::default()
            }
        };
        Self {
            gpu,
            cpus,
            profile,
            adjustments,
        }
    }
}

fn from_settings(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
    state: &Path,
) -> Result<LaunchReport, AppsStoreError> {
    let Settings {
        gpu,
        cpus,
        profile,
        adjustments,
    } = Settings::read(app, gpu, state);
    let mut report = run(app, gpu, Some(&cpus), &profile)?;
    for adjustment in adjustments {
        if !report.adjustments.contains(&adjustment) {
            report.adjustments.push(adjustment);
        }
    }
    Ok(report)
}

/// Compatibility entrypoint for callers with a freshly resolved or synthetic
/// entry. Interactive selections use launch_current_desktop_app instead.
pub fn launch_desktop_app(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
) -> Result<u32, AppsStoreError> {
    Ok(from_settings(app, gpu, &state_root_dir())?.pid)
}

pub fn launch_desktop_app_with_affinity(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
    cpus: Option<&[u32]>,
) -> Result<u32, AppsStoreError> {
    let profile = match launch_value(&state_root_dir(), &app.desktop_id, Kind::Launch) {
        Ok(Value::Launch(profile)) => profile,
        _ => AppLaunchProfile::default(),
    };
    launch_desktop_app_with_profile(app, gpu, cpus, &profile)
}

pub fn launch_desktop_app_with_profile(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
    cpus: Option<&[u32]>,
    profile: &AppLaunchProfile,
) -> Result<u32, AppsStoreError> {
    Ok(run(app, gpu, cpus, profile)?.pid)
}

fn run(
    app: &DesktopAppEntry,
    gpu: GpuLaunchMode,
    cpus: Option<&[u32]>,
    profile: &AppLaunchProfile,
) -> Result<LaunchReport, AppsStoreError> {
    let invalid = || AppsStoreError::InvalidExec(app.desktop_id.clone());
    // Check the application's own command too. A working scope or performance
    // wrapper would otherwise make a missing executable look successful.
    // Compatibility launch APIs cannot be used to evade Android review.
    if WaydroidLaunch::requires_review(app)
        || !super::launch_spec::validate_exec_argv(&app.exec_argv)
    {
        return Err(invalid());
    }
    let entry_program = app
        .exec_argv
        .first()
        .and_then(|s| resolve_launch_program(s))
        .ok_or_else(invalid)?;
    let mut entry = app.clone();
    if let Some(first) = entry.exec_argv.first_mut() {
        *first = entry_program
            .into_os_string()
            .into_string()
            .map_err(|_| invalid())?;
    }
    let env_path = env::var_os("PATH");
    let path = env_path.as_ref().and_then(|p| p.to_str());
    let gpus = if gpu != GpuLaunchMode::Auto || entry.prefers_dgpu {
        discover_gpus()
    } else {
        Vec::new()
    };
    let spec = build_app_launch_spec_with_gpus_and_profile(
        &entry,
        gpu,
        path,
        desktop_launch::user_systemd_is_active(),
        &gpus,
        profile,
    )?;
    let mut cmd = Command::new(resolve_launch_program(&spec.program).ok_or_else(invalid)?);
    if spec.use_systemd_scope {
        let (flags, program, rest) = desktop_launch::split_scope(&spec.args).ok_or_else(invalid)?;
        cmd.args(flags)
            .arg(resolve_launch_program(program).ok_or_else(invalid)?)
            .args(rest);
    } else {
        cmd.args(&spec.args);
    }
    if let Some(cwd) = &entry.working_dir
        && cwd.is_absolute()
        && cwd.is_dir()
    {
        cmd.current_dir(cwd);
    }
    // Preserve the actual desktop/game environment, including LD_PRELOAD
    // for existing overlays. Custom settings can never set loader variables.
    for key in ["LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"]
        .into_iter()
        .chain(spec.env_removals)
    {
        cmd.env_remove(key);
    }
    cmd.envs(spec.env_overrides).envs(spec.custom_env_overrides);
    spawn(cmd, cpus, spec.adjustments)
}

fn spawn(
    cmd: Command,
    cpus: Option<&[u32]>,
    mut adjustments: Vec<LaunchAdjustment>,
) -> Result<LaunchReport, AppsStoreError> {
    let child = desktop_launch::spawn(cmd, cpus)?;
    if child.cpu_fallback {
        adjustments.push(LaunchAdjustment::Cpu);
    }
    Ok(LaunchReport {
        pid: child.pid,
        adjustments,
    })
}
