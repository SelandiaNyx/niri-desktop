//! Unit tests for `niridesk_sys::process_tree` (cgroup parsing, 5-pass grouping, PSS totals,
//! cycle-safe DFS, and fail-closed batch group governance).
//!
//! - **Safety boundaries**: Pure in-memory fixtures; never signals real user processes.

use crate::system_ops::ProcessEntry;

use super::group_actions::{
    apply_cpu_affinity_to_group, suspend_or_resume_process_group, terminate_user_process_group,
};
use super::grouping::build_process_groups;
use super::models_and_classify::{
    CgroupGroupUnit, ProcessAppIdentity, ProcessGroupSort, SubprocessRole,
    classify_subprocess_role, extract_cgroup_grouping_unit,
};

// Test-only fixture builder keeping in-memory `ProcessEntry` test cases compact.
#[allow(clippy::too_many_arguments)]
fn mk_proc(
    pid: i32,
    ppid: i32,
    name: &str,
    cmdline: &str,
    cpu: f32,
    rss_kib: u64,
    pss_kib: Option<u64>,
    cgroup_path: &str,
    gpu: bool,
) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid,
        uid: 1000,
        owned_by_current_user: true,
        name: name.to_string(),
        cmdline: cmdline.to_string(),
        cpu_percent: cpu,
        rss_kib,
        pss_kib,
        cgroup_path: cgroup_path.to_string(),
        uses_drm_gpu: gpu,
    }
}

#[test]
fn cgroup_parser_extracts_app_scopes_services_and_containers_while_ignoring_generic_slices() {
    assert_eq!(
        extract_cgroup_grouping_unit("/user.slice/user-1000.slice/session-9.scope"),
        None
    );
    assert_eq!(
        extract_cgroup_grouping_unit("/user.slice/user-1000.slice/user@1000.service/init.scope"),
        None
    );
    assert_eq!(extract_cgroup_grouping_unit("/"), None);

    assert_eq!(
        extract_cgroup_grouping_unit(
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope"
        ),
        Some(CgroupGroupUnit::AppScope {
            unit: "app-com.google.Chrome-15855.scope".into(),
            root_pid: Some(15855),
            is_distinct_game_scope: false,
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit(
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p279678-i320630.scope"
        ),
        Some(CgroupGroupUnit::AppScope {
            unit: "run-p279678-i320630.scope".into(),
            root_pid: Some(279678),
            is_distinct_game_scope: false,
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit(
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app394360-405036.scope"
        ),
        Some(CgroupGroupUnit::AppScope {
            unit: "app-steam-app394360-405036.scope".into(),
            root_pid: Some(405036),
            is_distinct_game_scope: true,
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit("/lxc.payload.waydroid"),
        Some(CgroupGroupUnit::Container {
            container_key: "lxc:waydroid".into(),
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit(
            "/user.slice/user-1000.slice/user@1000.service/session.slice/niridesk-shell.service"
        ),
        Some(CgroupGroupUnit::Service {
            unit: "niridesk-shell.service".into(),
        })
    );
}

#[test]
fn groups_chrome_qq_steam_game_and_waydroid_accurately_with_true_pss_totals() {
    let procs = vec![
        // Chrome split across app-com.google.Chrome-15855.scope + app-niri-sh-15855.scope
        mk_proc(
            15855,
            13844,
            "chrome",
            "/opt/google/chrome/chrome",
            4.0,
            400_000,
            Some(220_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
            false,
        ),
        mk_proc(
            15876,
            15855,
            "chrome",
            "/opt/google/chrome/chrome --type=gpu-process",
            6.5,
            500_000,
            Some(280_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
            true,
        ),
        mk_proc(
            15860,
            15855,
            "cat",
            "cat",
            0.0,
            4_000,
            Some(500),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
            false,
        ),
        mk_proc(
            15863,
            13844,
            "chrome_crashpad",
            "/opt/google/chrome/chrome_crashpad_handler",
            0.1,
            10_000,
            Some(2_500),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-niri-sh-15855.scope",
            false,
        ),
        // QQ split across app-org.chromium.Chromium-279678.scope + run-p279678-i320630.scope
        mk_proc(
            279678,
            13844,
            "qq",
            "/opt/QQ/qq",
            2.0,
            300_000,
            Some(150_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.chromium.Chromium-279678.scope",
            true,
        ),
        mk_proc(
            279684,
            279678,
            "qq",
            "/opt/QQ/qq --type=renderer",
            1.5,
            250_000,
            Some(90_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p279678-i320630.scope",
            false,
        ),
        // Steam launcher in run-p105155-i106422.scope
        mk_proc(
            105155,
            13844,
            "bash",
            "bash /usr/bin/steam",
            0.0,
            4_000,
            Some(1_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
            false,
        ),
        mk_proc(
            108639,
            105155,
            "steam",
            "/home/user/.local/share/Steam/ubuntu12_32/steam",
            1.2,
            300_000,
            Some(180_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
            false,
        ),
        mk_proc(
            108689,
            108639,
            "steamwebhelper",
            "steamwebhelper --type=renderer",
            2.3,
            450_000,
            Some(200_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
            true,
        ),
        // Distinct Steam game scope MUST stay separate from Steam launcher!
        mk_proc(
            405036,
            108639,
            "hoi4",
            "/games/steamapps/common/Hearts of Iron IV/hoi4",
            42.0,
            2_000_000,
            Some(1_900_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app394360-405036.scope",
            true,
        ),
        // Waydroid host session + LXC payload merge into 1 Waydroid group
        mk_proc(
            15343,
            13844,
            "python3",
            "python3 /usr/bin/waydroid session start",
            0.2,
            40_000,
            Some(22_000),
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p15343-i8989.scope",
            false,
        ),
        mk_proc(
            15561,
            15389,
            "surfaceflinger",
            "/system/bin/surfaceflinger",
            1.0,
            90_000,
            Some(65_000),
            "/lxc.payload.waydroid",
            true,
        ),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Memory, 999_999, |p| {
        let cmd = p.cmdline.to_ascii_lowercase();
        if cmd.contains("/opt/google/chrome/") {
            Some(ProcessAppIdentity {
                app_key: "google-chrome".into(),
                display_name: "Google Chrome".into(),
                icon: Some("google-chrome".into()),
                is_desktop_app: true,
            })
        } else if cmd.contains("/opt/qq/") {
            Some(ProcessAppIdentity {
                app_key: "qq".into(),
                display_name: "QQ".into(),
                icon: Some("qq".into()),
                is_desktop_app: true,
            })
        } else if cmd.contains("steam") && !cmd.contains("hoi4") {
            Some(ProcessAppIdentity {
                app_key: "steam".into(),
                display_name: "Steam".into(),
                icon: Some("steam".into()),
                is_desktop_app: true,
            })
        } else if cmd.contains("waydroid") || p.cgroup_path.contains("waydroid") {
            Some(ProcessAppIdentity {
                app_key: "waydroid".into(),
                display_name: "Waydroid".into(),
                icon: Some("waydroid".into()),
                is_desktop_app: true,
            })
        } else {
            None
        }
    });

    assert_eq!(groups.len(), 5, "expected Game, Chrome, Steam, QQ, Waydroid");

    // Top by memory: Steam game `hoi4` kept separate from Steam launcher.
    assert_eq!(groups[0].display_name, "hoi4");
    assert_eq!(groups[0].members.len(), 1);
    assert_eq!(groups[0].total_mem_kib, 1_900_000);

    let chrome = groups
        .iter()
        .find(|g| g.display_name == "Google Chrome")
        .expect("Chrome group");
    assert_eq!(
        chrome.members.len(),
        4,
        "chrome + gpu + cat + crashpad merged"
    );
    assert_eq!(
        chrome.total_mem_kib, 503_000,
        "exact sum(PSS), not inflated RSS"
    );
    assert_eq!(chrome.total_rss_kib, 914_000);
    assert!(chrome.uses_pss && chrome.all_pss_exact);
    assert!(chrome.uses_drm_gpu);
    // Verify internal tree depth: 15855 at depth 0, 15876 & 15860 at depth 1
    let gpu_node = chrome
        .members
        .iter()
        .find(|m| m.process.pid == 15876)
        .unwrap();
    assert_eq!(gpu_node.depth, 1);
    assert_eq!(gpu_node.role, Some(SubprocessRole::GpuProcess));

    let qq = groups
        .iter()
        .find(|g| g.display_name == "QQ")
        .expect("QQ group");
    assert_eq!(qq.members.len(), 2, "cross-scope QQ processes merged");
    assert_eq!(qq.total_mem_kib, 240_000);

    let steam = groups
        .iter()
        .find(|g| g.display_name == "Steam")
        .expect("Steam group");
    assert_eq!(
        steam.members.len(),
        3,
        "bash + steam + steamwebhelper merged"
    );
    assert_eq!(steam.total_mem_kib, 381_000);

    let waydroid = groups
        .iter()
        .find(|g| g.display_name == "Waydroid")
        .expect("Waydroid group");
    assert_eq!(
        waydroid.members.len(),
        2,
        "host python3 + lxc.payload merged"
    );
    assert_eq!(waydroid.total_mem_kib, 87_000);
}

#[test]
fn cyclic_ppid_graphs_never_loop_or_drop_members_and_protected_group_ops_fail_closed() {
    let cyclic = vec![
        mk_proc(
            200,
            201,
            "worker",
            "worker a",
            1.0,
            10_000,
            Some(5_000),
            "/app.slice/app-worker-200.scope",
            false,
        ),
        mk_proc(
            201,
            200,
            "worker",
            "worker b",
            2.0,
            12_000,
            Some(6_000),
            "/app.slice/app-worker-200.scope",
            false,
        ),
    ];
    let groups = build_process_groups(&cyclic, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].members.len(), 2);

    // Batch operations strictly reject protected/self PIDs.
    let self_pid = std::process::id() as i32;
    assert!(terminate_user_process_group(&[0, 1, self_pid], false).is_err());
    assert!(suspend_or_resume_process_group(&[1, self_pid], true).is_err());
    assert!(apply_cpu_affinity_to_group(&[1, self_pid], &[0]).is_err());
    assert!(apply_cpu_affinity_to_group(&[999_999], &[]).is_err());
}

#[test]
fn cgroup_parser_rejects_traversal_bidi_controls_and_malformed_root_pid() {
    let oversized = format!("/{}", "a".repeat(4097));
    for bad in [
        "user.slice/app-evil-123.scope",
        "/user.slice/../../app-evil-123.scope",
        "/user.slice/./app-evil-123.scope",
        "/user.slice/app-\u{202E}evil-123.scope",
        "/user.slice/app-evil\x07-123.scope",
        "/lxc.payload.../../escape",
        "/lxc.payload.-bad",
        "/lxc.payload.foo bar",
        oversized.as_str(),
    ] {
        assert_eq!(
            extract_cgroup_grouping_unit(bad),
            None,
            "must reject {bad:?}"
        );
    }

    assert_eq!(
        extract_cgroup_grouping_unit("/app.slice/run-p+100-i1.scope"),
        Some(CgroupGroupUnit::AppScope {
            unit: "run-p+100-i1.scope".into(),
            root_pid: None,
            is_distinct_game_scope: false,
        })
    );
}

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-ASCII non-control Unicode `White_Space` characters (plus ASCII `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls_65() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn cgroup_parser_rejects_all_bidi_17_c0_del_c1_65_and_checks_unicode_ws_18() {
    let controls = all_c0_c1_controls_65();
    assert_eq!(controls.len(), 65);

    for ch in BIDI_17 {
        let p = format!("/app.slice/app-{ch}evil-123.scope");
        assert_eq!(extract_cgroup_grouping_unit(&p), None, "bidi {ch:?}");
    }
    for ch in controls {
        let p = format!("/app.slice/app-{ch}evil-123.scope");
        assert_eq!(extract_cgroup_grouping_unit(&p), None, "control {ch:?}");
    }

    // Leading/trailing control whitespace (`\t`, `\n`, `\r`, `\x0B`, `\x0C`, `\u{0085}`) must be
    // rejected BEFORE `.trim()`.
    for ctrl_ws in ['\t', '\n', '\r', '\x0B', '\x0C', '\u{0085}'] {
        let p = format!("{ctrl_ws}/app.slice/app-ok-42.scope{ctrl_ws}");
        assert_eq!(extract_cgroup_grouping_unit(&p), None, "ctrl_ws {ctrl_ws:?}");
    }

    for ws in UNICODE_WS_18 {
        let lxc = format!("/lxc.payload.foo{ws}bar");
        assert_eq!(extract_cgroup_grouping_unit(&lxc), None, "lxc ws {ws:?}");
        let scope = format!("/app.slice/app-foo{ws}bar-123.scope");
        assert_eq!(extract_cgroup_grouping_unit(&scope), None, "scope ws {ws:?}");
        let service = format!("/app.slice/foo{ws}bar.service");
        assert_eq!(extract_cgroup_grouping_unit(&service), None, "service ws {ws:?}");
    }

    // Exact 4096-byte boundary accepted; 4097 bytes rejected.
    let prefix = "/app.slice/";
    let suffix = ".scope";
    let pad = 4096 - prefix.len() - suffix.len();
    let exact_4096 = format!("{prefix}{}{suffix}", "a".repeat(pad));
    assert_eq!(exact_4096.len(), 4096);
    assert!(extract_cgroup_grouping_unit(&exact_4096).is_some());
    assert_eq!(extract_cgroup_grouping_unit(&format!("{exact_4096}x")), None);

    // Container variants and LXC rejection cases.
    assert_eq!(
        extract_cgroup_grouping_unit("/lxc.monitor.waydroid"),
        Some(CgroupGroupUnit::Container {
            container_key: "lxc:waydroid".into(),
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit("/system.slice/docker-abc123.scope"),
        Some(CgroupGroupUnit::Container {
            container_key: "docker-abc123.scope".into(),
        })
    );
    assert_eq!(
        extract_cgroup_grouping_unit("/user.slice/libpod-deadbeef.scope"),
        Some(CgroupGroupUnit::Container {
            container_key: "libpod-deadbeef.scope".into(),
        })
    );
    for bad in ["/lxc.payload.", "/lxc.payload.a\\b", "/lxc.payload..hidden", "/"] {
        assert_eq!(extract_cgroup_grouping_unit(bad), None, "bad {bad:?}");
    }
    // Empty stem before `.scope`/`.service` must be rejected.
    assert_eq!(extract_cgroup_grouping_unit("/app.slice/.scope"), None);
    assert_eq!(extract_cgroup_grouping_unit("/app.slice/.service"), None);
}

#[test]
fn parse_scope_root_pid_and_distinct_game_scope_boundaries() {
    let cases = [
        ("/app.slice/run-p0-i1.scope", None, false),
        ("/app.slice/run-p1-i1.scope", None, false),
        ("/app.slice/app-foo-0.scope", None, false),
        ("/app.slice/app-foo-1.scope", None, false),
        ("/app.slice/app-foo-2.scope", Some(2), false),
        ("/app.slice/app-foo-2147483647.scope", Some(i32::MAX), false),
        ("/app.slice/app-foo-2147483648.scope", None, false),
        ("/app.slice/run-p99999999999999999999-i1.scope", None, false),
        ("/app.slice/app-flatpak-org.mozilla.firefox-12345.scope", Some(12345), false),
        ("/app.slice/app-paradox\\x2dlauncher-777.scope", Some(777), true),
    ];
    for (path, expected_pid, expected_game) in cases {
        let leaf = path.rsplit('/').next().unwrap();
        assert_eq!(
            extract_cgroup_grouping_unit(path),
            Some(CgroupGroupUnit::AppScope {
                unit: leaf.to_string(),
                root_pid: expected_pid,
                is_distinct_game_scope: expected_game,
            }),
            "case {path}"
        );
    }

    for generic in [
        "///",
        "/user.slice/app.slice",
        "/user.slice/session.slice",
        "/user.slice/user-1000.slice/user@1000.service",
        "/user.slice/session-1.scope",
        "/user.slice/init.scope",
        "/app.slice/plain-dir",
    ] {
        assert_eq!(extract_cgroup_grouping_unit(generic), None, "generic {generic}");
    }
}

#[test]
fn classify_subprocess_role_covers_all_variants_and_precedence() {
    let cases = [
        ("chrome", "chrome --type=GPU-process", Some(SubprocessRole::GpuProcess)),
        ("chrome", "chrome --type=renderer", Some(SubprocessRole::Renderer)),
        ("Isolated Web Co", "firefox", Some(SubprocessRole::Renderer)),
        ("Web Content", "firefox", Some(SubprocessRole::Renderer)),
        ("chrome", "chrome --type=utility", Some(SubprocessRole::Utility)),
        ("chrome", "chrome --type=zygote", Some(SubprocessRole::Zygote)),
        ("crashpad_handler", "handler", Some(SubprocessRole::CrashReporter)),
        ("helper", "app --type=crashpad", Some(SubprocessRole::CrashReporter)),
        ("steamwebhelper", "steamwebhelper", Some(SubprocessRole::WebHelper)),
        ("Xwayland", "Xwayland :0", Some(SubprocessRole::WaylandBridge)),
        ("xwayland-sat", "xwayland-satellite", Some(SubprocessRole::WaylandBridge)),
        ("wineserver", "wineserver", Some(SubprocessRole::WineProton)),
        ("wine64-preloader", "game.exe", Some(SubprocessRole::WineProton)),
        ("proton", "proton run", Some(SubprocessRole::WineProton)),
        ("pv-adverb", "pv-adverb", Some(SubprocessRole::WineProton)),
        ("srt-bwrap", "srt-bwrap", Some(SubprocessRole::WineProton)),
        ("reaper", "reaper", Some(SubprocessRole::WineProton)),
        ("wireplumber", "wireplumber", Some(SubprocessRole::AudioService)),
        ("pipewire-pulse", "pipewire-pulse", Some(SubprocessRole::AudioService)),
        ("pactl", "pactl subscribe", Some(SubprocessRole::AudioService)),
        ("bash", "bash script.sh", Some(SubprocessRole::ShellHelper)),
        ("srt-logger", "srt-logger", Some(SubprocessRole::ShellHelper)),
        // Precedence: gpu-process beats renderer and shell helper.
        ("bash", "bash --type=gpu-process --type=renderer", Some(SubprocessRole::GpuProcess)),
        ("firefox", "firefox", None),
    ];
    for (name, cmd, expected) in cases {
        let p = mk_proc(100, 1, name, cmd, 0.0, 1, Some(1), "/", false);
        assert_eq!(classify_subprocess_role(&p), expected, "{name} / {cmd}");
    }
}

#[test]
fn batch_group_ops_reject_empty_negative_and_duplicate_protected_pids() {
    let self_pid = std::process::id() as i32;
    for bad in [&[][..], &[i32::MIN, -1, 0, 1, self_pid, 0, 1, self_pid][..]] {
        assert!(terminate_user_process_group(bad, false).is_err());
        assert!(terminate_user_process_group(bad, true).is_err());
        assert!(suspend_or_resume_process_group(bad, true).is_err());
        assert!(suspend_or_resume_process_group(bad, false).is_err());
        assert!(apply_cpu_affinity_to_group(bad, &[0]).is_err());
    }
    assert!(apply_cpu_affinity_to_group(&[], &[]).is_err());
}

#[test]
fn waydroid_groups_exclude_similarly_named_delegated_or_nested_scopes() {
    for root in ["", "/system.slice", "/system.slice/waydroid-container.service"] {
        for role in ["payload", "monitor"] {
            let path = format!("{root}/lxc.{role}.waydroid");
            assert_eq!(extract_cgroup_grouping_unit(&path), Some(CgroupGroupUnit::Container {
                container_key: "lxc:waydroid".into(),
            }));
        }
    }
    for path in [
        "/user.slice/lxc.payload.waydroid",
        "/user.slice/user-42.slice/lxc.monitor.waydroid",
        "/lxc.payload.waydroid/nested",
        "/lxc.payload.waydroid/",
        "//lxc.payload.waydroid",
        " /lxc.payload.waydroid",
    ] {
        assert_eq!(extract_cgroup_grouping_unit(path), None, "{path}");
    }
}
