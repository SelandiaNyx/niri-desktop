//! Desktop and authorization fixtures. No user paths, real services or
//! process launches. A new owner or a changed launcher invalidates a review.

use super::super::{
    parse_waydroid_status_output,
    session::{Caller, Image},
};
use super::*;
use crate::apps_and_store::parse_desktop_entry_str;

const PACKAGE: &str = "org.Example.Game";

fn entry(extra: &str) -> DesktopAppEntry {
    let id = format!("waydroid.{PACKAGE}.desktop");
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=Game\nName[zh_CN]=游戏\nExec=waydroid app launch {PACKAGE}\n{extra}"
    );
    parse_desktop_entry_str(&id, &Path::new("/fixture").join(&id), &desktop).unwrap()
}

fn status(mode: Mode) -> WaydroidSessionStatus {
    WaydroidSessionStatus {
        mode,
        observation: Some(Observation {
            mode,
            manager: ":1.10".into(),
            session_pid: (mode != Mode::Idle).then_some(501),
            session_owner: (mode != Mode::Idle).then(|| ":1.11".to_string()),
            caller: Caller {
                uid: 4201,
                runtime: "/runtime/a".into(),
                data: "/data/a".into(),
                display: "/runtime/a/screen".into(),
                home: "/home/fixture".into(),
                bus: "unix:path=/runtime/a/bus".parse().unwrap(),
                pulse: None,
            },
            image: Image {
                path: "/usr/bin/waydroid".into(),
                resolved: "/usr/lib/waydroid/waydroid.py".into(),
                ino: 23,
                dev: 44,
                modified: (0, 0),
            },
        }),
        ..Default::default()
    }
}

#[test]
fn exact_primary_launcher_preserves_case_and_never_promotes_secondary_actions() {
    let item = entry(
        "[Desktop Action app-settings]\nName=Other\nExec=waydroid app intent android.settings.APPLICATION_DETAILS_SETTINGS package:org.Example.Game",
    );
    let record = WaydroidAppInfo::from_desktop(&item, "zh_CN").unwrap();
    assert_eq!(record.name, "游戏");
    assert_eq!(record.package_name, PACKAGE);
    assert_eq!(
        status(Mode::Running).review(&item).unwrap().mode(),
        Mode::Running
    );
    for altered in [entry("Terminal=true"), entry("Path=/fixture/work")] {
        assert!(WaydroidAppInfo::from_desktop(&altered, "en_US").is_none());
        assert!(status(Mode::Idle).review(&altered).is_err());
    }
    let mut alternate = item.clone();
    alternate.exec_raw.push_str(" %U");
    assert!(status(Mode::Idle).review(&alternate).is_err());
    for raw in [
        "waydroid app launch org.example.game",
        "waydroid app intent org.Example.Game",
        "/user/bin/waydroid app launch org.Example.Game",
        "env waydroid app launch org.Example.Game",
        "waydroid app launch org.Example.Game --other",
    ] {
        alternate.exec_raw = raw.into();
        alternate.exec_argv = raw.split_whitespace().map(str::to_owned).collect();
        assert!(status(Mode::Running).review(&alternate).is_err(), "{raw}");
    }
}

#[test]
fn no_text_or_serialized_report_can_become_a_live_review() {
    let from_cli = parse_waydroid_status_output("Session: RUNNING\nContainer: RUNNING\n", true);
    assert!(from_cli.review(&entry("")).is_err());
    let saved = serde_json::to_string(&status(Mode::Frozen)).unwrap();
    let restored: WaydroidSessionStatus = serde_json::from_str(&saved).unwrap();
    assert!(restored.review(&entry("")).is_err());
    for mode in [
        Mode::Missing,
        Mode::OtherSession,
        Mode::ServiceStopped,
        Mode::Unavailable,
    ] {
        assert!(status(mode).review(&entry("")).is_err());
    }
}

#[test]
fn change_in_session_user_pid_owner_executable_or_freeze_state_revokes_the_review() {
    let prior = status(Mode::Running);
    let selected = || prior.review(&entry("")).unwrap();
    assert!(selected().revalidate(prior.clone()).is_ok());
    for mode in [
        Mode::Idle,
        Mode::Frozen,
        Mode::Unavailable,
        Mode::OtherSession,
    ] {
        assert!(selected().revalidate(status(mode)).is_err());
    }
    for change in 0..8 {
        let mut altered = prior.clone();
        let observed = altered.observation.as_mut().unwrap();
        match change {
            0 => observed.image.ino += 1,
            1 => observed.session_pid = Some(502),
            2 => observed.caller.uid += 1,
            3 => observed.manager = ":1.11".into(),
            4 => observed.caller.bus = "unix:path=/runtime/other/bus".parse().unwrap(),
            5 => observed.session_owner = Some(":1.12".into()),
            6 => observed.image.resolved = "/other".into(),
            _ => observed.caller.display = "/runtime/other/screen".into(),
        }
        assert_eq!(
            selected().revalidate(altered),
            Err(WaydroidLaunchError::Changed)
        );
    }
}

#[test]
fn full_ui_launcher_is_reviewed_but_never_treated_as_one_package() {
    let id = "Waydroid.desktop";
    for (raw, extra, eligible) in [
        ("waydroid", "", true),
        ("waydroid show-full-ui", "", true),
        ("waydroid", "Terminal=true", false),
        ("waydroid app launch org.Example.Game", "", false),
        ("waydroid app list", "", false),
        ("other", "", false),
    ] {
        let text = format!("[Desktop Entry]\nType=Application\nName=Waydroid\nExec={raw}\n{extra}");
        let item = parse_desktop_entry_str(id, &Path::new("/fixture").join(id), &text).unwrap();
        assert!(WaydroidAppInfo::from_desktop(&item, "en_US").is_none());
        assert_eq!(status(Mode::Idle).review(&item).is_ok(), eligible, "{raw}");
    }
}

#[test]
fn reviewed_command_uses_only_the_pinned_image_arguments_and_local_environment() {
    let live = status(Mode::Frozen);
    let selected = live.review(&entry("")).unwrap();
    let command = selected.command(false).unwrap();
    assert_eq!(command.get_program(), "/usr/lib/waydroid/waydroid.py");
    assert_eq!(command.get_current_dir(), Some(Path::new("/")));
    assert!(command.get_args().eq(["app", "launch", PACKAGE]));
    let env = command
        .get_envs()
        .map(|(name, value)| (name.to_str().unwrap(), value.unwrap().to_str().unwrap()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(env["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/runtime/a/bus");
    assert_eq!(env["XDG_DATA_HOME"], "/data/a");
    assert_eq!(env["XDG_RUNTIME_DIR"], "/runtime/a");
    assert_eq!(env["WAYLAND_DISPLAY"], "/runtime/a/screen");
    assert_eq!(env["PYTHONNOUSERSITE"], "1");
    assert_eq!(env["PATH"], cmd_env::SAFE_SYSTEM_PATH);
    for key in [
        "PYTHONPATH",
        "PYTHONHOME",
        "DBUS_SYSTEM_BUS_ADDRESS",
        "LD_PRELOAD",
        "SYSTEMD_HOST",
    ] {
        assert!(!env.contains_key(key));
    }
}

#[test]
fn launchers_and_direct_wrapper_chains_require_review_but_ordinary_arguments_do_not() {
    let mut item = entry("");
    item.desktop_id = "test.desktop".into();
    for (exec, reviewed) in [
        ("waydroid", true),
        ("env FOO=bar /usr/bin/waydroid app list", true),
        ("env --unset FOO gamemoderun mangohud waydroid", true),
        ("systemd-run --user --scope -- waydroid", true),
        ("python3 -u /usr/lib/waydroid/waydroid.py", true),
        ("editor /usr/bin/waydroid", false),
        ("env NAME=waydroid editor waydroid", false),
        ("python3 other.py waydroid", false),
        ("waydroid-manager", false),
    ] {
        item.exec_argv = exec.split_whitespace().map(str::to_owned).collect();
        assert_eq!(WaydroidLaunch::requires_review(&item), reviewed, "{exec}");
    }
}
