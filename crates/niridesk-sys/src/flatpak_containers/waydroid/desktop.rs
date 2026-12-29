//! Match only Waydroid's primary, case-preserving XDG launcher. App names,
//! icons, generic desktop actions and lowercased search aliases grant no
//! authority. Recheck the observed service/session before delegating to the
//! same fresh-catalog launch and preference path as the software library.

use super::{
    WaydroidAppInfo, WaydroidAppsReport, WaydroidMode as Mode, WaydroidSessionStatus,
    probe_waydroid_session_status, session::Observation,
};
use crate::{
    DesktopAppEntry, GpuLaunchMode,
    apps_and_store::LaunchReport,
    cmd_env, desktop_launch, scan_desktop_apps,
    waydroid_cpu::{Target, desktop_target},
};
use std::{
    path::{Component, Path},
    process::Command,
};
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum WaydroidLaunchError {
    #[error("Waydroid session unavailable")]
    Unavailable,
    #[error("Waydroid belongs to another user or session")]
    OtherSession,
    #[error("Waydroid session or launcher changed")]
    Changed,
    #[error("Waydroid launch request failed")]
    Failed,
}

/// Not Clone or serializable. Confirmation consumes a snapshot, never a
/// package string from a search result or a path supplied by a client.
pub struct WaydroidLaunch {
    app: DesktopAppEntry,
    observation: Observation,
}

fn target(app: &DesktopAppEntry) -> Option<Target> {
    let target = desktop_target(&app.desktop_id, &app.exec_argv)?;
    // Do not normalize away extra Exec arguments (such as %U), quotes,
    // empty arguments or alternate actions when recognizing an export.
    if app.terminal
        || app.working_dir.is_some()
        || !app.desktop_path.is_absolute()
        || app.desktop_path.file_name()?.to_str()? != app.desktop_id
        || app
            .desktop_path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        || !app
            .exec_raw
            .split_ascii_whitespace()
            .eq(app.exec_argv.iter().map(String::as_str))
        || app.exec_raw.contains(['\r', '\n', '\0'])
    {
        return None;
    }
    Some(target)
}

impl WaydroidAppInfo {
    /// Pure projection from the existing XDG catalog. Filtering and rebuilding
    /// widgets must not stat icon files or spawn any external process.
    pub fn from_desktop(app: &DesktopAppEntry, locale: &str) -> Option<Self> {
        let Target::Package(package_name) = target(app)? else {
            return None;
        };
        Some(Self {
            // The catalog may contain thousands of launchers, each backed by
            // a large desktop file. Bound only presentation data. The verified
            // package and the original entry remain intact for execution.
            name: app.localized_name(locale).chars().take(256).collect(),
            categories: app
                .categories
                .iter()
                .take(32)
                .map(|category| category.chars().take(128).collect())
                .collect(),
            icon_path: app
                .icon
                .as_deref()
                .map(Path::new)
                .filter(|path| path.is_absolute() && path.as_os_str().len() <= 4096)
                .map(Path::to_owned),
            package_name,
        })
    }
}

impl WaydroidSessionStatus {
    fn evidence(&self, app: &DesktopAppEntry) -> Result<&Observation, WaydroidLaunchError> {
        let observation = self
            .observation
            .as_ref()
            .ok_or(if self.mode == Mode::OtherSession {
                WaydroidLaunchError::OtherSession
            } else {
                WaydroidLaunchError::Unavailable
            })?;
        if !matches!(observation.mode, Mode::Idle | Mode::Running | Mode::Frozen)
            || observation.mode != self.mode
        {
            return Err(WaydroidLaunchError::Unavailable);
        }
        let command = app.exec_argv.first().ok_or(WaydroidLaunchError::Changed)?;
        if target(app).is_none()
            || command != "waydroid" && Path::new(command) != observation.image.path
        {
            return Err(WaydroidLaunchError::Changed);
        }
        Ok(observation)
    }

    /// Check a visible tile without cloning a potentially large desktop entry.
    pub fn can_review(&self, app: &DesktopAppEntry) -> bool {
        self.evidence(app).is_ok()
    }

    /// A review from saved status strings cannot fabricate a live observation.
    /// The UI shows the returned mode's effects before submission.
    pub fn review(&self, app: &DesktopAppEntry) -> Result<WaydroidLaunch, WaydroidLaunchError> {
        let observation = self.evidence(app)?;
        Ok(WaydroidLaunch {
            app: app.clone(),
            observation: observation.clone(),
        })
    }
}

impl WaydroidLaunch {
    /// A candidate must never fall back to a generic launch on failed review.
    /// Only inspect command positions, not arbitrary user arguments. A title
    /// or a file called "waydroid" passed to a text editor is not a launcher.
    pub fn requires_review(app: &DesktopAppEntry) -> bool {
        const PREFIX: &str = "waydroid.";
        if app
            .desktop_id
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
        {
            return true;
        }
        let mut argv = app.exec_argv.as_slice();
        while let Some((program, args)) = argv.split_first() {
            match Path::new(program)
                .file_name()
                .and_then(|name| name.to_str())
            {
                Some("waydroid" | "waydroid.py") => return true,
                Some("gamemoderun" | "mangohud") => argv = args,
                Some("env") => {
                    argv = args;
                    while let Some((option, rest)) = argv.split_first() {
                        if matches!(option.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
                            argv = rest.get(1..).unwrap_or_default();
                        } else if option.starts_with('-') || option.contains('=') {
                            argv = rest;
                        } else {
                            break;
                        }
                    }
                }
                Some("python" | "python3" | "systemd-run") => {
                    let Some(command) = args.iter().find(|s| !s.starts_with('-')) else {
                        return false;
                    };
                    return Path::new(command)
                        .file_name()
                        .is_some_and(|name| name == "waydroid" || name == "waydroid.py");
                }
                _ => return false,
            }
        }
        false
    }

    pub(crate) fn entry(&self) -> &DesktopAppEntry {
        &self.app
    }

    /// Bind the already reviewed binary, arguments and session. Do not search
    /// PATH again, inherit an arbitrary Python module directory, or let user
    /// recipes redirect the CLI to another D-Bus server or Android data tree.
    pub(crate) fn command(&self, scope: bool) -> Result<Command, WaydroidLaunchError> {
        let observation = &self.observation;
        let caller = &observation.caller;
        let program = observation
            .image
            .resolved
            .to_str()
            .ok_or(WaydroidLaunchError::Changed)?;
        let args = self
            .app
            .exec_argv
            .get(1..)
            .ok_or(WaydroidLaunchError::Changed)?;
        let mut cmd = if scope && let Ok(runner) = super::session::Image::trusted("systemd-run") {
            let mut cmd = Command::new(runner.resolved);
            cmd.args(desktop_launch::scope_args(
                program.to_owned(),
                args.to_vec(),
            ));
            cmd
        } else {
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd
        };
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", cmd_env::SAFE_SYSTEM_PATH)
            .env("LC_ALL", "C.UTF-8")
            .env("PYTHONNOUSERSITE", "1")
            .env("HOME", &caller.home)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_RUNTIME_DIR", &caller.runtime)
            .env("XDG_DATA_HOME", &caller.data)
            .env("WAYLAND_DISPLAY", &caller.display)
            .env("DBUS_SESSION_BUS_ADDRESS", caller.bus.to_string());
        if let Some(pulse) = &caller.pulse {
            cmd.env("PULSE_RUNTIME_PATH", pulse);
        }
        Ok(cmd)
    }

    pub fn mode(&self) -> Mode {
        self.observation.mode
    }

    pub(crate) fn revalidate(
        self,
        current: WaydroidSessionStatus,
    ) -> Result<(), WaydroidLaunchError> {
        if current.mode() == Mode::OtherSession {
            return Err(WaydroidLaunchError::OtherSession);
        }
        if current.observation.as_ref() != Some(&self.observation) {
            return Err(WaydroidLaunchError::Changed);
        }
        Ok(())
    }
}

/// Compatibility inventory for callers without Studio's shared desktop
/// library. It lists exported launchers, not every package in Android.
pub async fn probe_waydroid_apps() -> WaydroidAppsReport {
    let (session_status, apps) = tokio::join!(
        probe_waydroid_session_status(),
        tokio::task::spawn_blocking(|| {
            scan_desktop_apps()
                .iter()
                .filter_map(|entry| WaydroidAppInfo::from_desktop(entry, "en_US"))
                .collect()
        })
    );
    let error = apps
        .is_err()
        .then(|| "desktop catalog unavailable".to_owned());
    WaydroidAppsReport {
        waydroid_installed: session_status.waydroid_installed,
        session_status,
        apps: apps.unwrap_or_default(),
        error,
    }
}

/// Only called after explicit confirmation. A successful return means the
/// launcher was submitted, never that Android displayed the app.
pub async fn launch_waydroid_app(
    selection: WaydroidLaunch,
) -> Result<LaunchReport, WaydroidLaunchError> {
    selection.launch(GpuLaunchMode::Auto).await
}

#[cfg(test)]
mod tests;
