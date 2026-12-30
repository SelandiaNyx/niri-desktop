//! Unit tests for `flatpak_containers` validators, Flatpak overrides, launch specs, and common helpers.
//!
//! - **Owns**: Offline fixture tests for ID validation, Flatpak listing/permissions/overrides, and `common` helpers.
//! - **Does NOT own**: Docker/Podman or Waydroid scanner tests (see `containers_and_waydroid.rs`).
//! - **Safety boundary**: Zero host mutations; temp directories are cleaned up at the end of each test.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::super::*;

#[test]
fn validators_accept_canonical_ids_and_reject_injection_attempts() {
    for ok_app in [
        "org.mozilla.firefox",
        "com.discordapp.Discord",
        "org.gnome.Font-Manager",
        "io.github.user_name.App2",
    ] {
        assert_eq!(validate_flatpak_app_id(ok_app).unwrap(), ok_app);
    }
    for bad_app in [
        "",
        "firefox",
        "-org.mozilla.firefox",
        "--system",
        "org..firefox",
        ".org.mozilla.firefox",
        "org.mozilla.firefox.",
        "org.mozilla.firefox;rm -rf /",
        "org.mozilla.firefox $(id)",
        " org.mozilla.firefox",
    ] {
        assert!(
            validate_flatpak_app_id(bad_app).is_err(),
            "expected rejection for flatpak app id {bad_app:?}"
        );
    }

    for ok_c in ["550f1bdd6967", "alas", "nginx-dev.01_proxy"] {
        assert_eq!(validate_container_id_or_name(ok_c).unwrap(), ok_c);
    }
    let too_long = "a".repeat(129);
    for bad_c in ["", "-f", ".hidden", "_under", "a;id", "a b", &too_long] {
        assert!(
            validate_container_id_or_name(bad_c).is_err(),
            "expected rejection for container id {bad_c:?}"
        );
    }

    for ok_pkg in [
        "com.bilibili.azurlane",
        "bin.mt.plus",
        "moe.shizuku.privileged.api",
        "com.google.android.apps.messaging",
    ] {
        assert_eq!(validate_android_package_name(ok_pkg).unwrap(), ok_pkg);
    }
    for bad_pkg in [
        "",
        "settings",
        "-com.android.chrome",
        "com.android..chrome",
        "com.android.chrome;id",
        "com.android-app.test",
        "1com.android.app",
    ] {
        assert!(
            validate_android_package_name(bad_pkg).is_err(),
            "expected rejection for android pkg {bad_pkg:?}"
        );
    }
}

#[test]
fn flatpak_list_and_permission_layering_parse_real_fixtures() {
    let list_fixture = "\
Application ID\tName\tVersion\tBranch\tOrigin\tInstallation\tSize
org.mozilla.firefox\tFirefox\t134.0.1\tstable\tflathub\tsystem\t285.4 MB
com.obsproject.Studio\tOBS Studio\t\tstable\tflathub\tuser\t412.1 MB
bad_single_segment\tIgnored\t1.0\tstable\tflathub\tsystem\t1 MB
";
    let apps = parse_flatpak_list_output(list_fixture);
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0].app_id, "org.mozilla.firefox");
    assert_eq!(apps[0].scope, FlatpakScope::System);
    assert_eq!(apps[0].size, "285.4 MB");
    assert_eq!(apps[1].app_id, "com.obsproject.Studio");
    assert_eq!(apps[1].scope, FlatpakScope::User);
    assert_eq!(apps[1].version, "");

    let info_fixture = "\
[Context]
shared=network;ipc;
sockets=wayland;fallback-x11;pulseaudio;
devices=dri;
features=bluetooth;
filesystems=home:ro;xdg-download;host-os:ro;

[Session Bus Policy]
org.freedesktop.Notifications=talk

[Environment]
shared=should_not_parse_outside_context
";
    let base_only = parse_flatpak_permissions("org.mozilla.firefox", info_fixture, "");
    assert!(base_only.network);
    assert!(base_only.ipc);
    assert!(base_only.wayland);
    assert!(base_only.x11);
    assert!(base_only.pulseaudio);
    assert!(base_only.dri_gpu);
    assert!(!base_only.all_devices);
    assert!(base_only.bluetooth);
    assert!(base_only.fs_home);
    assert!(!base_only.fs_host); // `host-os:ro` must NOT trip `fs_host`
    assert!(!base_only.has_user_overrides);

    let override_fixture = "\
[Context]
shared=!network;
sockets=!x11;!fallback-x11;
devices=all;
features=!bluetooth;
filesystems=!home;host:rw;
";
    let overridden =
        parse_flatpak_permissions("org.mozilla.firefox", info_fixture, override_fixture);
    assert!(!overridden.network);
    assert!(overridden.ipc);
    assert!(overridden.wayland);
    assert!(!overridden.x11);
    assert!(overridden.pulseaudio);
    assert!(overridden.dri_gpu);
    assert!(overridden.all_devices);
    assert!(!overridden.bluetooth);
    assert!(!overridden.fs_home);
    assert!(overridden.fs_host);
    assert!(overridden.has_user_overrides);
    assert!(overridden.raw_overrides.contains("shared=!network;"));
}

#[test]
fn flatpak_override_args_and_launch_spec_honor_systemd_run_and_fallback() {
    let deny_x11 =
        build_flatpak_override_args("org.mozilla.firefox", FlatpakPermission::X11, false)
            .unwrap();
    assert_eq!(
        deny_x11,
        vec![
            "override",
            "--user",
            "--nosocket=x11",
            "--nosocket=fallback-x11",
            "org.mozilla.firefox"
        ]
    );
    let allow_host =
        build_flatpak_override_args("org.mozilla.firefox", FlatpakPermission::FsHost, true)
            .unwrap();
    assert_eq!(
        allow_host,
        vec![
            "override",
            "--user",
            "--filesystem=host",
            "org.mozilla.firefox"
        ]
    );

    let tmp_guard = PrivateStage::in_runtime("fc-launch").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let systemd_run = tmp.join("systemd-run");
    fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&systemd_run).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&systemd_run, perms).unwrap();

    let mut apps = parse_flatpak_list_output(
        "org.mozilla.firefox\tFirefox\t1.0\tstable\tflathub\tsystem (extra)\t1 MB\tx86_64\tabcdef012345",
    );
    let app = apps.pop().unwrap();
    let commit = format!("abcdef012345{}", "a".repeat(52));
    let pin = format!("--commit={commit}");
    let scoped = build_flatpak_launch_spec(
        &app, &commit,
        Some(tmp.as_os_str()),
        true,
    )
    .unwrap();
    assert!(scoped.use_systemd_scope);
    assert_eq!(scoped.program, "systemd-run");
    assert_eq!(
        scoped.args,
        vec![
            "--user",
            "--scope",
            "--slice=app.slice",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--description=NiriDesk",
            "--",
            "flatpak",
            "run",
            "--installation=extra",
            &pin,
            "app/org.mozilla.firefox/x86_64/stable"
        ]
    );

    let fallback = build_flatpak_launch_spec(
        &app, &commit,
        Some(tmp.as_os_str()),
        false,
    )
    .unwrap();
    assert!(!fallback.use_systemd_scope);
    assert_eq!(fallback.program, "flatpak");
    assert_eq!(fallback.args, vec!["run", "--installation=extra", &pin, "app/org.mozilla.firefox/x86_64/stable"]);

    let wd_scoped = build_waydroid_launch_spec(
        "com.bilibili.azurlane",
        Some(tmp.as_os_str()),
        true,
    )
    .unwrap();
    assert!(wd_scoped.use_systemd_scope);
    assert_eq!(wd_scoped.program, "systemd-run");
    assert_eq!(
        wd_scoped.args,
        vec![
            "--user",
            "--scope",
            "--slice=app.slice",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--description=NiriDesk",
            "--",
            "waydroid",
            "app",
            "launch",
            "com.bilibili.azurlane"
        ]
    );
}

#[test]
fn validators_enforce_length_character_bidi_and_flag_injection_boundaries() {
    let exact_255 = format!("a.{}", "b".repeat(253));
    assert_eq!(exact_255.len(), 255);
    assert_eq!(validate_flatpak_app_id(&exact_255).ok(), Some(exact_255.as_str()));
    let over_255 = format!("a.{}", "b".repeat(254));
    assert!(validate_flatpak_app_id(&over_255).is_err());

    for ok_app in ["0.1", "org.123._foo-bar.App2", "a.b-c_d"] {
        assert_eq!(validate_flatpak_app_id(ok_app).ok(), Some(ok_app));
    }
    for bad_app in [
        "--override",
        "-a.b",
        "-\norg.a.b",
        "org.a.b ",
        "org.a.b\n",
        "org.a\tb",
        "org.a b",
        "org.a/b",
        "org.a\\b",
        "org.a:b",
        "org.a'b",
        "org.a\"b",
        "org.a&b",
        "org.a|b",
        "org.a`id`",
        "org.a\0b",
        "org.\u{202E}a.b",
        "org.\u{200B}a.b",
        "org.éxample.App",
        ".",
        "a.",
        ".a",
        "a..b",
    ] {
        assert!(
            validate_flatpak_app_id(bad_app).is_err(),
            "expected flatpak id rejection for {bad_app:?}"
        );
    }

    let c128 = "a".repeat(128);
    assert_eq!(validate_container_id_or_name("a").ok(), Some("a"));
    assert_eq!(validate_container_id_or_name("0").ok(), Some("0"));
    assert_eq!(validate_container_id_or_name("A0_.-z").ok(), Some("A0_.-z"));
    assert_eq!(validate_container_id_or_name(&c128).ok(), Some(c128.as_str()));
    for bad_c in [
        "--format",
        "-a",
        " a",
        "a ",
        "a\n",
        "a\tb",
        "a/b",
        "a\\b",
        "a:b",
        "a$b",
        "a\0b",
        "a\u{202E}b",
        "容器",
    ] {
        assert!(
            validate_container_id_or_name(bad_c).is_err(),
            "expected container id rejection for {bad_c:?}"
        );
    }

    let pkg_255 = format!("a.{}", "b".repeat(253));
    assert_eq!(pkg_255.len(), 255);
    assert_eq!(validate_android_package_name(&pkg_255).ok(), Some(pkg_255.as_str()));
    let pkg_256 = format!("a.{}", "b".repeat(254));
    assert!(validate_android_package_name(&pkg_256).is_err());
    for ok_pkg in ["a._", "com._internal.app_2", "Org.Sample.App9"] {
        assert_eq!(validate_android_package_name(ok_pkg).ok(), Some(ok_pkg));
    }
    for bad_pkg in [
        "--",
        "_com.app",
        "com.1app",
        ".a.b",
        "a.b.",
        "a.b ",
        " a.b",
        "a.b\n",
        "a/b.c",
        "a\\b.c",
        "a.b\0c",
        "a.\u{202E}b",
        "a.é.b",
    ] {
        assert!(
            validate_android_package_name(bad_pkg).is_err(),
            "expected android pkg rejection for {bad_pkg:?}"
        );
    }
    assert!(build_waydroid_launch_spec("-com.example.app", None, true).is_err());
    assert!(build_waydroid_launch_spec("com.my-app.x", None, false).is_err());
}

#[test]
fn common_helpers_sanitize_single_line_polkit_denials_and_search_path() {
    assert_eq!(common::sanitize_single_line("abc", 0), "");
    assert_eq!(common::sanitize_single_line("  hello\t\r\n  world  ", 64), "hello world");
    // Truncates without appending ellipsis and trims trailing space at cutoff.
    assert_eq!(common::sanitize_single_line("ab cd", 3), "ab");
    assert_eq!(common::sanitize_single_line("ab cd", 4), "ab c");
    assert_eq!(
        common::sanitize_single_line("a\x1b[31mb\x07\u{202E}c", 16),
        "abc"
    );
    assert_eq!(common::sanitize_single_line("   \t\r\n\u{200B}\x07   ", 16), "");

    assert!(common::is_polkit_auth_denial(126, ""));
    assert!(common::is_polkit_auth_denial(127, ""));
    for msg in [
        "Authentication Cancelled",
        "authentication canceled",
        "AUTHENTICATION FAILED",
        "Not Authorized",
        "dialog dismissed",
        "Interactive authentication required",
    ] {
        assert!(common::is_polkit_auth_denial(1, msg), "missed {msg:?}");
    }
    assert!(!common::is_polkit_auth_denial(1, "no such file or directory"));
    assert!(!common::is_polkit_auth_denial(0, ""));

    let tmp_guard = PrivateStage::in_runtime("fc-path-check").unwrap();
    let tmp = tmp_guard.path().to_owned();
    assert!(!common::executable_in_search_path("", Some(tmp.as_os_str())));
    assert!(!common::executable_in_search_path(".", Some(tmp.as_os_str())));
    assert!(!common::executable_in_search_path("..", Some(tmp.as_os_str())));
    assert!(!common::executable_in_search_path("a/b", Some(tmp.as_os_str())));
    assert!(!common::executable_in_search_path("a\0b", Some(tmp.as_os_str())));
    assert!(!common::executable_in_search_path("tool", None));
    assert!(!common::executable_in_search_path("tool", Some(std::ffi::OsStr::new("rel/dir"))));

    // Directory with +x bit must not count as an executable file.
    let sub = tmp.join("tool");
    assert!(fs::create_dir_all(&sub).is_ok());
    assert!(!common::executable_in_search_path("tool", Some(tmp.as_os_str())));
}
