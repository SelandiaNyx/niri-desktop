//! Unit tests for `flatpak_containers` covering validators, Flatpak, Docker/Podman, and Waydroid.
//!
//! - **Owns**: Offline fixture and temp-directory unit tests for all `flatpak_containers` submodules.
//! - **Does NOT own**: Live daemon mutations or host Flatpak/container state.
//! - **Safety boundary**: Zero host mutations; temp directories are cleaned up at the end of each test.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use crate::system_ops::current_unix_ms;

use super::*;

fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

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

    let tmp = make_temp_dir("niridesk-fc-launch");
    let systemd_run = tmp.join("systemd-run");
    fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&systemd_run).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&systemd_run, perms).unwrap();

    let scoped = build_flatpak_launch_spec(
        "org.mozilla.firefox",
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
            "--",
            "flatpak",
            "run",
            "org.mozilla.firefox"
        ]
    );

    let fallback = build_flatpak_launch_spec(
        "org.mozilla.firefox",
        Some(tmp.as_os_str()),
        false,
    )
    .unwrap();
    assert!(!fallback.use_systemd_scope);
    assert_eq!(fallback.program, "flatpak");
    assert_eq!(fallback.args, vec!["run", "org.mozilla.firefox"]);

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
            "--",
            "waydroid",
            "app",
            "launch",
            "com.bilibili.azurlane"
        ]
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn docker_podman_json_parsers_and_log_sanitizer_handle_real_shapes() {
    let docker_fixture = r#"{"ID":"550f1bdd6967","Image":"alas-conda","Names":"alas","Ports":"","State":"running","Status":"Up 20 hours"}
{"ID":"abc123def456","Image":"postgres:16","Names":"pg-local","Ports":"127.0.0.1:5432->5432/tcp","State":"exited","Status":"Exited (0) 3 days ago"}
"#;
    let docker = parse_docker_ps_json_lines(docker_fixture).unwrap();
    assert_eq!(docker.len(), 2);
    assert_eq!(docker[0].runtime, ContainerRuntime::Docker);
    assert_eq!(docker[0].name, "alas");
    assert_eq!(docker[0].state, ContainerState::Running);
    assert_eq!(docker[1].state, ContainerState::Exited);
    assert_eq!(docker[1].ports, "127.0.0.1:5432->5432/tcp");

    let podman_fixture = r#"[
  {
    "Id": "0123456789abcdef0123456789abcdef",
    "Names": ["web-proxy"],
    "Image": "docker.io/library/nginx:alpine",
    "State": "running",
    "Status": "Up 2 hours",
    "Ports": [{"host_ip":"127.0.0.1","host_port":8080,"container_port":80,"protocol":"tcp"}]
  },
  {
    "Id": "fedcba987654",
    "Names": ["redis-cache"],
    "Image": "redis:7",
    "State": "paused",
    "Ports": null
  }
]"#;
    let podman = parse_podman_ps_json(podman_fixture).unwrap();
    assert_eq!(podman.len(), 2);
    assert_eq!(podman[0].runtime, ContainerRuntime::Podman);
    assert_eq!(podman[0].name, "web-proxy");
    assert_eq!(podman[0].ports, "127.0.0.1:8080->80/tcp");
    assert_eq!(podman[1].state, ContainerState::Paused);
    assert_eq!(podman[1].status, "paused");

    assert!(parse_podman_ps_json("[]").unwrap().is_empty());
    assert!(parse_podman_ps_json("null").unwrap().is_empty());

    let mut noisy = String::new();
    for i in 1..=100 {
        noisy.push_str(&format!("\x1b[32mline {i}\x1b[0m\r\n"));
    }
    let cleaned = sanitize_container_logs(&noisy, 80);
    let lines: Vec<&str> = cleaned.lines().collect();
    assert_eq!(lines.len(), 80);
    assert_eq!(lines[0], "line 21");
    assert_eq!(lines[79], "line 100");
    assert!(!cleaned.contains('\x1b'));
}

#[test]
fn waydroid_status_and_app_list_parsers_resolve_icons_and_sort_launcher_first() {
    let status_fixture = "\
Session:\tRUNNING
Container:\tRUNNING
Vendor type:\tMAINLINE
IP address:\t192.168.240.112
Session user:\tsample-user(1000)
Wayland display:\twayland-1
";
    let st = parse_waydroid_status_output(status_fixture, true);
    assert!(st.waydroid_installed);
    assert!(st.session_running);
    assert!(st.container_running);
    assert_eq!(st.ip_address.as_deref(), Some("192.168.240.112"));
    assert_eq!(st.wayland_display.as_deref(), Some("wayland-1"));
    assert_eq!(st.vendor_type.as_deref(), Some("MAINLINE"));

    let stopped = parse_waydroid_status_output("Session:\tSTOPPED\nContainer:\tSTOPPED\n", true);
    assert!(!stopped.session_running);
    assert!(!stopped.container_running);

    let tmp = make_temp_dir("niridesk-wd-icons");
    let icon_file = tmp.join("com.bilibili.azurlane.png");
    fs::write(&icon_file, b"PNG").unwrap();

    let app_list_fixture = "\
Name: Google
packageName: com.google.android.googlequicksearchbox
categories:
\tandroid.intent.category.INFO
Name: 碧蓝航线
packageName: com.bilibili.azurlane
categories:
\tandroid.intent.category.LAUNCHER
Name: MT管理器
packageName: bin.mt.plus
categories:
\tandroid.intent.category.LAUNCHER
Name: BadApp
packageName: ;rm -rf /
";
    let apps = parse_waydroid_app_list_output(app_list_fixture, Some(&tmp));
    assert_eq!(apps.len(), 3);
    assert_eq!(apps[0].package_name, "bin.mt.plus");
    assert_eq!(apps[1].package_name, "com.bilibili.azurlane");
    assert_eq!(apps[1].icon_path.as_deref(), Some(icon_file.as_path()));
    // INFO-only app sorts after LAUNCHER apps
    assert_eq!(apps[2].package_name, "com.google.android.googlequicksearchbox");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn sanitizes_canonical_17_bidi_and_escapes_across_flatpak_containers_and_waydroid() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_terminal_text(&format!("ok{bidi_all}\x1bPignored\x1b\\!\x1b]0;title\x07")),
        "ok!"
    );

    // Malicious container ID must be dropped even when Names is valid.
    let bad_docker = r#"{"ID":"-evil;id","Names":"safe-name","Image":"nginx","State":"running"}
{"ID":"550f1bdd6967","Names":"safe-name","Image":"nginx\u001b[31m\u202E:1","State":"running","Status":"Up\t1h\u061C","Ports":"80/tcp\u2066"}"#;
    let parsed = parse_docker_ps_json_lines(bad_docker).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].image, "nginx:1");
    assert_eq!(parsed[0].status, "Up 1h");
    assert_eq!(parsed[0].ports, "80/tcp");

    let fp = parse_flatpak_list_output(&format!(
        "org.example.App\tMy  App{bidi_all}\x1b[31m\t1.0{bidi_all}\tstable\tflathub\tuser\t10 MB\n"
    ));
    assert_eq!(fp.len(), 1);
    assert_eq!(fp[0].name, "My App");
    assert_eq!(fp[0].version, "1.0");

    let wd = parse_waydroid_app_list_output(
        &format!("Name: Test\tApp{bidi_all}\x07\npackageName: com.example.app\ncategories:\n\tcat{bidi_all}\n"),
        None,
    );
    assert_eq!(wd.len(), 1);
    assert_eq!(wd[0].name, "Test App");
    assert_eq!(wd[0].categories, vec!["cat"]);

    let st = parse_waydroid_status_output(
        &format!("Session:\tRUNNING{bidi_all}\nIP address:\t10.0.0.1\x1b[31m\n"),
        true,
    );
    assert!(st.session_running);
    assert_eq!(st.session_state, "RUNNING");
    assert_eq!(st.ip_address.as_deref(), Some("10.0.0.1"));
}
