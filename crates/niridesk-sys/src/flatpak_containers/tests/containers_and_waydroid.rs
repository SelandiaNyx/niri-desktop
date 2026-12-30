//! Unit tests for Docker/Podman parsers, container log sanitization, and Waydroid scanners.
//!
//! - **Owns**: Offline fixture tests for container JSON parsing, terminal/bidi escaping, and Waydroid discovery.
//! - **Does NOT own**: Flatpak permission overrides and validator tests (see `flatpak_overrides.rs`).
//! - **Safety boundary**: Zero host mutations; temp directories are cleaned up at the end of each test.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;

use super::super::*;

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

    let tmp_guard = PrivateStage::in_runtime("wd-icons").unwrap();
    let tmp = tmp_guard.path().to_owned();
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

#[test]
fn docker_and_podman_parsers_cover_fallbacks_ports_errors_and_limits() {
    assert_eq!(ContainerRuntime::Docker.binary(), "docker");
    assert_eq!(ContainerRuntime::Podman.binary(), "podman");
    assert_eq!(ContainerRuntime::Docker.label(), "Docker");
    assert_eq!(ContainerRuntime::Podman.label(), "Podman");
    assert_eq!(ContainerAction::Start.subcommand(), "start");
    assert_eq!(ContainerAction::Stop.subcommand(), "stop");
    assert_eq!(ContainerAction::Restart.subcommand(), "restart");

    assert_eq!(ContainerState::from_raw("  RUNNING  "), ContainerState::Running);
    assert_eq!(ContainerState::from_raw("Paused"), ContainerState::Paused);
    assert_eq!(ContainerState::from_raw("exited"), ContainerState::Exited);
    assert_eq!(ContainerState::from_raw("stopped"), ContainerState::Exited);
    assert_eq!(ContainerState::from_raw("created"), ContainerState::Exited);
    assert_eq!(ContainerState::from_raw("dead"), ContainerState::Other);
    assert_eq!(ContainerState::from_raw(""), ContainerState::Other);

    // Oversized outputs fail cleanly with Validation error.
    let huge = "x".repeat(4 * 1024 * 1024 + 1);
    assert!(parse_docker_ps_json_lines(&huge).is_err());
    assert!(parse_podman_ps_json(&huge).is_err());

    // Malformed JSON fails; blank lines & non-object values are skipped.
    assert!(parse_docker_ps_json_lines("{not json").is_err());
    assert!(parse_podman_ps_json("[{not json}]").is_err());
    assert!(parse_podman_ps_json("   \n  ").is_ok_and(|v| v.is_empty()));

    let docker_edge = concat!(
        "\n",
        "123\n",
        "[]\n",
        "{\"id\":\"0123456789abcdef\",\"names\":\"\",\"image\":\"alpine\",\"status\":\"Up 5m\"}\n",
        "{\"Id\":\"abcdef0123456789\",\"Name\":[\"web-a\",\"web-b\"],\"Image\":\"nginx\",\"Status\":\"Exited (paused)\"}\n",
        "{\"ID\":\"fedcba9876543210\",\"Names\":\"\\u202e\",\"Image\":\"busybox\",\"Status\":\"Up 1h (Paused)\"}\n",
        "{\"ID\":\"1111222233334444\",\"Names\":\"idle\",\"Image\":\"scratch\",\"Status\":\"Created\"}\n",
        "{\"ID\":\"5555666677778888\",\"Names\":\"raw\",\"Image\":\"scratch\",\"State\":\"running\",\"Status\":\"\"}\n",
    );
    let d_parsed = parse_docker_ps_json_lines(docker_edge);
    assert!(d_parsed.is_ok());
    if let Ok(list) = d_parsed {
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].name, "0123456789ab");
        assert_eq!(list[0].state, ContainerState::Running);
        assert_eq!(list[1].name, "web-a, web-b");
        assert_eq!(list[1].state, ContainerState::Paused);
        assert_eq!(list[2].name, "fedcba987654");
        assert_eq!(list[2].state, ContainerState::Paused);
        assert_eq!(list[3].state, ContainerState::Exited);
        assert_eq!(list[4].status, "running");
        assert_eq!(list[4].state, ContainerState::Running);
    }

    // Podman NDJSON fallback and all port value variants.
    let podman_ndjson = concat!(
        "{\"Id\":\"aaa111\",\"Names\":\"p1\",\"Image\":\"i\",\"State\":\"running\",\"Ports\":\"  90->90/tcp  \"}\n",
        "{\"Id\":\"bbb222\",\"Names\":\"p2\",\"Image\":\"i\",\"State\":\"running\",\"Ports\":[\"\",\" 80/udp \"]}\n",
        "{\"Id\":\"ccc333\",\"Names\":\"p3\",\"Image\":\"i\",\"State\":\"running\",\"Ports\":[",
        "{\"host_port\":8080,\"container_port\":80,\"protocol\":\"\"},",
        "{\"host_ip\":\"0.0.0.0\",\"host_port\":53,\"container_port\":53,\"protocol\":\"udp\"},",
        "{\"container_port\":443},",
        "{\"host_port\":0,\"container_port\":80},",
        "42",
        "]}\n",
        "{\"Id\":\"ddd444\",\"Names\":\"p4\",\"Image\":\"i\",\"State\":\"running\",\"Ports\":42}\n",
    );
    let p_parsed = parse_podman_ps_json(podman_ndjson);
    assert!(p_parsed.is_ok());
    if let Ok(list) = p_parsed {
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].ports, "90->90/tcp");
        assert_eq!(list[1].ports, "80/udp");
        assert_eq!(list[2].ports, "8080->80/tcp, 0.0.0.0:53->53/udp, 443/tcp");
        assert_eq!(list[3].ports, "");
    }

    // Cap at MAX_CONTAINERS (512) for both Docker NDJSON and Podman JSON array.
    let mut docker_many = String::new();
    let mut podman_arr = Vec::with_capacity(516);
    for i in 0..516 {
        let line = format!(
            "{{\"ID\":\"c{i:04}\",\"Names\":\"n{i}\",\"Image\":\"img\",\"State\":\"running\"}}"
        );
        docker_many.push_str(&line);
        docker_many.push('\n');
        podman_arr.push(line);
    }
    assert_eq!(parse_docker_ps_json_lines(&docker_many).ok().map(|v| v.len()), Some(512));
    let podman_many = format!("[{}]", podman_arr.join(","));
    assert_eq!(parse_podman_ps_json(&podman_many).ok().map(|v| v.len()), Some(512));

    // Leading invalid entries (> MAX_CONTAINERS = 512) must not drop a trailing valid container.
    let mut podman_skip: Vec<String> = (0..520)
        .map(|i| if i % 2 == 0 { "123".into() } else { r#"{"ID":"-bad","Names":"x"}"#.into() })
        .collect();
    podman_skip.push(r#"{"Id":"valid999","Names":"kept","Image":"alpine","State":"running"}"#.into());
    let kept = parse_podman_ps_json(&format!("[{}]", podman_skip.join(","))).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, "valid999");
}

#[test]
fn container_log_sanitizer_clamps_tail_truncates_utf8_and_strips_all_escapes() {
    assert_eq!(sanitize_container_logs("", 10), "");
    assert_eq!(sanitize_container_logs("first\nsecond\nthird", 0), "third");
    assert_eq!(sanitize_container_logs("a\rb\r\nc\n", 10), "a\nb\nc");

    let mut over_500 = String::new();
    for i in 1..=520 {
        over_500.push_str(&format!("l{i}\n"));
    }
    let capped = sanitize_container_logs(&over_500, 10_000);
    let cap_lines: Vec<&str> = capped.lines().collect();
    assert_eq!(cap_lines.len(), common::MAX_CONTAINER_LOG_TAIL_LINES);
    assert_eq!(cap_lines[0], "l21");
    assert_eq!(cap_lines[499], "l520");

    // 20_000 4-byte emoji + 1-byte 'z' = 80_001 bytes; cut = 14_465 lands inside an emoji,
    // advancing to 14_468 -> 65_533 bytes (16_383 emojis + 'z').
    let multibyte = format!("{}z", "🦀".repeat(20_000));
    let trunc = sanitize_container_logs(&multibyte, 10);
    assert_eq!(trunc.len(), 65_533);
    assert!(trunc.len() <= common::MAX_CONTAINER_LOG_BYTES);
    assert!(trunc.starts_with('🦀'));
    assert!(trunc.ends_with('z'));

    // CSI, OSC (BEL & ST), DCS, APC, PM, SOS, C0/C1 controls, standalone ESC, and 17 Bidi chars.
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let hostile = format!(
        "A\x1b[31;1mB\x1b]0;title\x07C\x1b]8;;https://x\x1b\\D\x1bPdcs\x1b\\E\x1b_apc\x1b\\F\x1b^pm\x1b\\G\x1bXsos\x1b\\H\x1b!\x00\x07\x08\x7f\u{009B}{bidi_all}\tI\nJ"
    );
    assert_eq!(sanitize_container_logs(&hostile, 10), "ABCDEFGH!\tI\nJ");
}

#[test]
fn waydroid_scanner_handles_edge_cases_dedup_caps_and_non_file_icons() {
    let status_edge = concat!(
        "line without colon\n",
        "SESSION:\trunning\n",
        "container:\tFROZEN\n",
        "IP ADDRESS:\t  \n",
        "VENDOR TYPE:\tGAPPS\n",
        "unknown key:\tignored\n",
    );
    let st = parse_waydroid_status_output(status_edge, false);
    assert!(!st.waydroid_installed);
    assert!(st.session_running);
    assert_eq!(st.session_state, "running");
    assert!(!st.container_running);
    assert_eq!(st.container_state, "FROZEN");
    assert_eq!(st.ip_address, None);
    assert_eq!(st.vendor_type.as_deref(), Some("GAPPS"));

    // Oversized app list returns empty Vec.
    let huge = "Name: App\npackageName: com.example.app\n".repeat(120_000);
    assert!(huge.len() > 4 * 1024 * 1024);
    assert!(parse_waydroid_app_list_output(&huge, None).is_empty());

    let tmp_guard = PrivateStage::in_runtime("wd-edge-icons").unwrap();
    let tmp = tmp_guard.path().to_owned();
    // A directory named `<pkg>.png` must NOT resolve as an icon file.
    let dir_icon = tmp.join("com.example.diricon.png");
    assert!(fs::create_dir_all(&dir_icon).is_ok());

    let mut forty_cats = String::new();
    for i in 0..40 {
        forty_cats.push_str(&format!("\tcat.{i}\r\n"));
    }
    let raw = format!(
        concat!(
            "Name: OrphanNoPkg\r\n",
            "Name: BadPkg\r\n",
            "packageName: -com.evil.pkg\r\n",
            "categories:\r\n",
            "\tshould.not.leak\r\n",
            "Name:   \r\n",
            "packageName: com.example.noname\r\n",
            "Name: FirstCopy\r\n",
            "packageName: com.example.dup\r\n",
            "Name: SecondCopy\r\n",
            "packageName: com.example.dup\r\n",
            "Name: DirIcon\r\n",
            "packageName: com.example.diricon\r\n",
            "categories:\r\n",
            "\t\u{202E}\u{200B}\r\n",
            "{}",
            "UnindentedLineStopsCats\r\n",
            "\tcat.after_stop\r\n",
        ),
        forty_cats
    );
    let apps = parse_waydroid_app_list_output(&raw, Some(&tmp));
    assert_eq!(apps.len(), 3);
    assert_eq!(apps[0].package_name, "com.example.noname");
    assert_eq!(apps[0].name, "com.example.noname");
    assert_eq!(apps[1].package_name, "com.example.diricon");
    assert_eq!(apps[1].icon_path, None);
    assert_eq!(apps[2].package_name, "com.example.dup");
    assert_eq!(apps[2].name, "FirstCopy");
    assert_eq!(apps[1].categories.len(), 32);
    assert_eq!(apps[1].categories[0], "cat.0");
    assert_eq!(apps[1].categories[31], "cat.31");

    // Cap at MAX_WAYDROID_APPS (1024).
    let mut many_wd = String::new();
    for i in 0..1030 {
        many_wd.push_str(&format!("Name: A{i}\npackageName: com.example.a{i}\n"));
    }
    assert_eq!(parse_waydroid_app_list_output(&many_wd, None).len(), 1024);

    let fallback = build_waydroid_launch_spec("com.example.app", None, true);
    assert!(fallback.is_ok());
    if let Ok(s) = fallback {
        assert!(!s.use_systemd_scope);
        assert_eq!(s.program, "waydroid");
        assert_eq!(s.args, vec!["app", "launch", "com.example.app"]);
    }
}
