//! Waydroid is a session-control client. Its typed selection is the only
//! permitted dispatch path. Keep untrusted wrappers and profile environment
//! overrides out of the request while sharing CPU/GPU settings and reaping.

use super::{
    GpuLaunchMode, LaunchAdjustment, LaunchReport, Settings,
    build_app_launch_spec_with_gpus_and_profile, desktop_launch, discover_gpus, scan_desktop_apps,
    spawn, state_root_dir,
};
use crate::{
    WaydroidLaunch, WaydroidLaunchError as Error, probe_waydroid_session_status,
    validate_desktop_id,
};
use std::process::Command;

impl WaydroidLaunch {
    /// Consume the exact reviewed launcher, never an Android package string.
    /// The caller must show the consequences of mode() before submitting.
    /// A successful return acknowledges submission, not Android window state.
    pub async fn launch(self, gpu: GpuLaunchMode) -> Result<LaunchReport, Error> {
        let (selection, command, settings) = tokio::task::spawn_blocking(move || {
            let app = self.entry();
            if validate_desktop_id(&app.desktop_id).is_err() || !scan_desktop_apps().contains(app) {
                return Err(Error::Changed);
            }
            let mut settings = Settings::read(app, gpu, &state_root_dir());
            let command = prepare(
                &self,
                &mut settings,
                desktop_launch::user_systemd_is_active(),
            )?;
            Ok((self, command, settings))
        })
        .await
        .map_err(|_| Error::Failed)??;

        // Finish all potentially slow catalog, preference and GPU I/O before
        // the last session check. No reread of PATH or Exec after this point.
        selection.revalidate(probe_waydroid_session_status().await)?;
        tokio::task::spawn_blocking(move || {
            spawn(command, Some(&settings.cpus), settings.adjustments).map_err(|_| Error::Failed)
        })
        .await
        .map_err(|_| Error::Failed)?
    }
}

fn prepare(
    selection: &WaydroidLaunch,
    settings: &mut Settings,
    scope: bool,
) -> Result<Command, Error> {
    let app = selection.entry();
    restrict_profile(settings);
    let profile = &settings.profile;
    let gpus = if settings.gpu != GpuLaunchMode::Auto || app.prefers_dgpu {
        discover_gpus()
    } else {
        Vec::new()
    };
    let spec =
        build_app_launch_spec_with_gpus_and_profile(app, settings.gpu, None, false, &gpus, profile)
            .map_err(|_| Error::Failed)?;
    settings.adjustments.extend(spec.adjustments);
    let mut command = selection.command(scope)?;
    command.envs(spec.env_overrides);
    Ok(command)
}

fn restrict_profile(settings: &mut Settings) {
    let profile = &mut settings.profile;
    // Wrapping a session daemon in game overlays or replacing its environment
    // can change the actual request. These options remain saved for the user.
    if profile.gamemode {
        settings.adjustments.push(LaunchAdjustment::GameMode);
        profile.gamemode = false;
    }
    if profile.mangohud {
        settings.adjustments.push(LaunchAdjustment::MangoHud);
        profile.mangohud = false;
    }
    if !profile.custom_env.is_empty() {
        settings.adjustments.push(LaunchAdjustment::Recipe);
        profile.custom_env.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps_and_store::{launch_current_desktop_app, parse_desktop_entry_str};
    use crate::device_tree::AppLaunchProfile;
    use std::path::Path;

    #[test]
    fn android_profile_cannot_inject_session_or_interpreter_overrides() {
        let profile = AppLaunchProfile {
            gamemode: true,
            mangohud: true,
            force_wayland: true,
            custom_env: [
                ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/fixture/other"),
                ("PYTHONPATH", "/fixture/python"),
                ("XDG_DATA_HOME", "/fixture/data"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        };
        let mut settings = Settings {
            profile,
            gpu: GpuLaunchMode::Auto,
            cpus: vec![2],
            adjustments: Vec::new(),
        };
        restrict_profile(&mut settings);
        assert!(settings.profile.custom_env.is_empty());
        assert!(!settings.profile.gamemode && !settings.profile.mangohud);
        assert!(settings.profile.force_wayland);
        assert_eq!(settings.cpus, vec![2]);
        assert_eq!(
            settings.adjustments,
            [
                LaunchAdjustment::GameMode,
                LaunchAdjustment::MangoHud,
                LaunchAdjustment::Recipe,
            ]
        );
    }

    #[test]
    fn generic_interactive_selection_fails_before_loading_or_executing_android() {
        let app = parse_desktop_entry_str(
            "Waydroid.desktop",
            Path::new("/fixture/Waydroid.desktop"),
            "[Desktop Entry]\nType=Application\nName=Test\nExec=/fixture/bin/waydroid",
        )
        .unwrap();
        assert_eq!(
            launch_current_desktop_app(&app, GpuLaunchMode::Auto),
            Err(crate::apps_and_store::LaunchError::Unavailable)
        );
    }
}
