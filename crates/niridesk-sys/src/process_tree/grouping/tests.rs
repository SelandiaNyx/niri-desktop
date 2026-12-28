//! Focused unit tests for `niridesk_sys::process_tree::grouping` submodules covering
//! hybrid PSS/RSS aggregation, sorting/leader invariants, UID/service isolation, and
//! disconnected cycle orphan draining.
//!
//! - **Safety boundaries**: Pure in-memory fixtures; never inspects `/proc` or signals processes.

use crate::system_ops::ProcessEntry;

use super::build_process_groups;
use super::super::models_and_classify::{ProcessAppIdentity, ProcessGroupSort};

// Test-only fixture builder keeping in-memory `ProcessEntry` test cases compact.
#[allow(clippy::too_many_arguments)]
fn mk_proc(
    pid: i32,
    ppid: i32,
    uid: u32,
    owned_by_current_user: bool,
    name: &str,
    cpu: f32,
    rss_kib: u64,
    pss_kib: Option<u64>,
    cgroup_path: &str,
) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid,
        uid,
        owned_by_current_user,
        name: name.to_string(),
        cmdline: name.to_string(),
        cpu_percent: cpu,
        rss_kib,
        pss_kib,
        cgroup_path: cgroup_path.to_string(),
        uses_drm_gpu: false,
    }
}

#[test]
fn hybrid_pss_and_rss_fallback_flags_stay_exact_across_mixed_and_rss_only_groups() {
    let procs = vec![
        // Mixed group: one member has exact PSS, one falls back to non-zero RSS.
        mk_proc(
            1000,
            500,
            1000,
            true,
            "browser",
            3.5,
            200_000,
            Some(120_000),
            "/app.slice/app-browser-1000.scope",
        ),
        mk_proc(
            1001,
            1000,
            1000,
            true,
            "browser-helper",
            1.5,
            80_000,
            None,
            "/app.slice/app-browser-1000.scope",
        ),
        // RSS-only group: neither member provides PSS.
        mk_proc(
            2000,
            500,
            1000,
            true,
            "indexer",
            9.0,
            60_000,
            None,
            "/app.slice/app-indexer-2000.scope",
        ),
        // Zero-PSS member with non-zero RSS must downgrade exactness rather than claiming PSS.
        mk_proc(
            3000,
            500,
            1000,
            true,
            "stub",
            0.5,
            10_000,
            Some(0),
            "/app.slice/app-stub-3000.scope",
        ),
    ];

    let by_mem = build_process_groups(&procs, ProcessGroupSort::Memory, 999_999, |_| None);
    assert_eq!(by_mem.len(), 3);
    assert_eq!(by_mem[0].leader_pid, 1000);
    assert_eq!(by_mem[0].total_mem_kib, 200_000, "120k PSS + 80k RSS fallback");
    assert_eq!(by_mem[0].total_rss_kib, 280_000);
    assert!((by_mem[0].total_cpu_percent - 5.0).abs() < 1e-4);
    assert!(by_mem[0].uses_pss);
    assert!(!by_mem[0].all_pss_exact);

    let indexer = by_mem.iter().find(|g| g.leader_pid == 2000).expect("indexer");
    assert!(!indexer.uses_pss);
    assert!(!indexer.all_pss_exact);
    assert_eq!(indexer.total_mem_kib, 60_000);

    let stub = by_mem.iter().find(|g| g.leader_pid == 3000).expect("stub");
    assert!(!stub.uses_pss);
    assert!(!stub.all_pss_exact);

    let by_cpu = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(by_cpu[0].leader_pid, 2000, "highest CPU group ranks first");
}

#[test]
fn leader_selection_prefers_app_scope_label_and_filters_uncontrollable_pids() {
    let procs = vec![
        // Wrapper root sitting in opaque `run-p*.scope`.
        mk_proc(
            4000,
            10,
            1000,
            true,
            "bash",
            0.2,
            4_000,
            Some(2_000),
            "/app.slice/run-p4000-i1.scope",
        ),
        // Real desktop app child sitting in descriptive `app-*.scope`, plus self_pid exclusion.
        mk_proc(
            4001,
            4000,
            1000,
            true,
            "editor",
            4.0,
            150_000,
            Some(100_000),
            "/app.slice/app-editor-4000.scope",
        ),
        // Foreign-UID member in the same scope marks group unowned and excluded from controllable.
        mk_proc(
            4002,
            4000,
            1001,
            false,
            "editor-helper",
            0.8,
            20_000,
            Some(10_000),
            "/app.slice/app-editor-4000.scope",
        ),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Name, 4001, |p| {
        (p.pid == 4001).then(|| ProcessAppIdentity {
            app_key: "editor".into(),
            display_name: "Editor".into(),
            icon: Some("text-editor".into()),
            is_desktop_app: true,
        })
    });

    assert_eq!(groups.len(), 1);
    let g = &groups[0];
    assert_eq!(g.leader_pid, 4001);
    assert_eq!(g.display_name, "Editor");
    assert_eq!(g.key, "app:1000:editor");
    assert_eq!(g.cgroup_label.as_deref(), Some("app-editor-4000.scope"));
    assert!(!g.owned_by_current_user);
    assert_eq!(g.controllable_pids, vec![4000]);
}

#[test]
fn disconnected_cycle_orphans_are_drained_and_services_or_foreign_uids_stay_isolated() {
    let procs = vec![
        // Real root + disconnected 2-node cycle in the same scope.
        mk_proc(
            5000,
            1,
            1000,
            true,
            "suite",
            1.0,
            20_000,
            Some(15_000),
            "/app.slice/app-suite-5000.scope",
        ),
        mk_proc(
            5001,
            5002,
            1000,
            true,
            "suite-a",
            2.0,
            12_000,
            Some(8_000),
            "/app.slice/app-suite-5000.scope",
        ),
        mk_proc(
            5002,
            5001,
            1000,
            true,
            "suite-b",
            3.0,
            10_000,
            Some(7_000),
            "/app.slice/app-suite-5000.scope",
        ),
        // Same desktop app key inside a systemd service must stay isolated from the app scope.
        mk_proc(
            6000,
            1,
            1000,
            true,
            "suite-daemon",
            0.5,
            30_000,
            Some(20_000),
            "/user.slice/user-1000.slice/user@1000.service/session.slice/suite.service",
        ),
        // Same desktop app key under another UID must stay isolated.
        mk_proc(
            7000,
            1,
            1001,
            false,
            "suite",
            0.4,
            18_000,
            Some(12_000),
            "/app.slice/app-suite-7000.scope",
        ),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| {
        Some(ProcessAppIdentity {
            app_key: "suite".into(),
            display_name: "Suite".into(),
            icon: None,
            is_desktop_app: true,
        })
    });

    assert_eq!(groups.len(), 3, "app scope, service, and foreign UID stay separate");
    let main = groups
        .iter()
        .find(|g| g.cgroup_label.as_deref() == Some("app-suite-5000.scope"))
        .expect("main app scope");
    assert_eq!(main.members.len(), 3, "disconnected cycle members must not be dropped");
    assert_eq!(main.total_mem_kib, 30_000);
}

#[test]
fn clamps_nonfinite_cpu_saturates_pss_handles_i32_min_and_isolates_pass2_cross_uid() {
    let procs = vec![
        mk_proc(
            8000,
            1,
            1000,
            true,
            "spoof\u{202E}\x07name",
            f32::NAN,
            u64::MAX - 5,
            Some(u64::MAX - 5),
            "/app.slice/app-spoof-8000.scope",
        ),
        mk_proc(
            8001,
            8000,
            1000,
            true,
            "helper",
            f32::INFINITY,
            100,
            Some(100),
            "/app.slice/app-spoof-8000.scope",
        ),
        mk_proc(
            8002,
            8000,
            1000,
            true,
            "neg",
            -12.5,
            100,
            Some(100),
            "/app.slice/app-spoof-8000.scope",
        ),
        mk_proc(
            8003,
            1,
            1000,
            true,
            "finite",
            7.5,
            100,
            Some(100),
            "/app.slice/app-finite-8003.scope",
        ),
        // Same scope root_pid 8000 under another UID must NOT merge in Pass 2.
        mk_proc(
            8004,
            1,
            1001,
            false,
            "other-uid",
            f32::NEG_INFINITY,
            100,
            Some(100),
            "/app.slice/run-p8000-i99.scope",
        ),
        // Overflowing CPU sum clamps to f32::MAX without turning into Infinity.
        mk_proc(
            8005,
            1,
            1000,
            true,
            "max-a",
            f32::MAX,
            1,
            Some(1),
            "/app.slice/app-max-8005.scope",
        ),
        mk_proc(
            8006,
            8005,
            1000,
            true,
            "max-b",
            f32::MAX,
            1,
            Some(1),
            "/app.slice/app-max-8005.scope",
        ),
        // i32::MIN PID must not panic on negation in leader scoring.
        mk_proc(
            i32::MIN,
            1,
            1000,
            true,
            "bad-pid",
            1.0,
            10,
            Some(10),
            "/app.slice/app-bad-2.scope",
        ),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(groups.len(), 5, "cross-UID run-p8000 scope must stay separate");
    assert!(groups.iter().all(|g| g.total_cpu_percent.is_finite() && g.total_cpu_percent >= 0.0));

    let spoof = groups.iter().find(|g| g.leader_pid == 8000).expect("spoof");
    assert_eq!(spoof.display_name, "spoofname");
    assert_eq!(spoof.total_mem_kib, u64::MAX);
    assert_eq!(spoof.total_rss_kib, u64::MAX);
    assert_eq!(spoof.total_cpu_percent, 0.0);

    let max_grp = groups.iter().find(|g| g.leader_pid == 8005).expect("max");
    assert_eq!(max_grp.total_cpu_percent, f32::MAX);
    assert_eq!(groups[0].leader_pid, 8005);
    assert_eq!(groups[1].leader_pid, 8003);
}

#[test]
fn iterative_tree_builder_handles_deep_ppid_chain_and_clamps_depth() {
    let n = 512;
    let procs: Vec<ProcessEntry> = (0..n)
        .map(|i| {
            let pid = 10_000 + i;
            let ppid = if i == 0 { 1 } else { pid - 1 };
            mk_proc(
                pid,
                ppid,
                1000,
                true,
                "chain",
                0.1,
                10,
                Some(10),
                "/app.slice/app-chain-10000.scope",
            )
        })
        .collect();
    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].members.len(), n as usize);
    assert_eq!(groups[0].members[0].depth, 0);
    assert_eq!(groups[0].members.last().unwrap().depth, 4);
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
fn display_name_sanitizes_all_bidi_17_c0_del_c1_65_and_preserves_unicode_ws_18() {
    let controls = all_c0_c1_controls_65();
    assert_eq!(controls.len(), 65);

    for ch in BIDI_17 {
        let name = format!("pre{ch}post");
        let procs = vec![mk_proc(9000, 1, 1000, true, &name, 1.0, 10, Some(10), "/")];
        let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
        assert_eq!(groups[0].display_name, "prepost", "bidi {ch:?} must be stripped");
    }

    for ch in controls {
        let name = format!("a{ch}b");
        let procs = vec![mk_proc(9001, 1, 1000, true, &name, 1.0, 10, Some(10), "/")];
        let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
        let expected = if matches!(ch, '\t' | '\n' | '\r') { "a b" } else { "ab" };
        assert_eq!(groups[0].display_name, expected, "control {ch:?}");
    }

    // Outer ASCII spaces and layout controls are trimmed and collapsed in `display_name`.
    let procs = vec![mk_proc(9002, 1, 1000, true, "  \tfoo\n\rbar\t  ", 1.0, 10, Some(10), "/")];
    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(groups[0].display_name, "foo bar");
    assert_eq!(groups[0].key, "pid:9002");
    // Multi-member fallback `comm:{uid}:{name}` keys strip control/Bidi chars via sanitize_display_text.
    let comm_procs = vec![
        mk_proc(9010, 1, 1000, true, "Evil\u{202E}\x07Svc", 1.0, 10, Some(10), "/"),
        mk_proc(9011, 1, 1000, true, "Evil\u{202E}\x07Svc", 1.0, 10, Some(10), "/"),
    ];
    let comm_groups = build_process_groups(&comm_procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(comm_groups[0].key, "comm:1000:evilsvc");

    // Non-control non-ASCII Unicode whitespace is preserved verbatim by `sanitize_display_text`.
    for ws in UNICODE_WS_18 {
        let name = format!("x{ws}y");
        let procs = vec![mk_proc(9003, 1, 1000, true, &name, 1.0, 10, Some(10), "/")];
        let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
        assert_eq!(groups[0].display_name, name, "unicode ws {ws:?} preserved");
    }
}

#[test]
fn pass5_singleton_comm_fallback_merges_daemons_and_excludes_wrappers_and_barriers() {
    let procs = vec![
        mk_proc(1100, 1, 1000, true, "myworker", 1.0, 10, Some(10), "/"),
        mk_proc(1101, 1, 1000, true, "MYWORKER", 2.0, 20, Some(20), "/"),
        mk_proc(1102, 1, 1001, false, "myworker", 3.0, 30, Some(30), "/"),
        mk_proc(1200, 1, 1000, true, "bash", 0.1, 5, Some(5), "/"),
        mk_proc(1201, 1, 1000, true, "bash", 0.2, 5, Some(5), "/"),
        mk_proc(1300, 1, 1000, true, "python3", 0.1, 5, Some(5), "/"),
        mk_proc(1301, 1, 1000, true, "python3", 0.2, 5, Some(5), "/"),
        mk_proc(1400, 1, 1000, true, "dbus-broker", 0.1, 5, Some(5), "/"),
        mk_proc(1401, 1, 1000, true, "dbus-broker", 0.2, 5, Some(5), "/"),
    ];
    let groups = build_process_groups(&procs, ProcessGroupSort::Name, 999_999, |_| None);
    let worker_groups: Vec<_> = groups
        .iter()
        .filter(|g| g.display_name.eq_ignore_ascii_case("myworker"))
        .collect();
    assert_eq!(worker_groups.len(), 2, "same-UID merged, foreign-UID isolated");
    let owned = worker_groups.iter().find(|g| g.owned_by_current_user).expect("owned");
    assert_eq!(owned.key, "comm:1000:myworker");
    assert_eq!(owned.controllable_pids, vec![1100, 1101]);
    assert_eq!(groups.iter().filter(|g| g.display_name == "bash").count(), 2);
    assert_eq!(groups.iter().filter(|g| g.display_name == "python3").count(), 2);
    assert_eq!(groups.iter().filter(|g| g.display_name == "dbus-broker").count(), 2);
}

#[test]
fn sort_tie_breakers_is_last_sibling_and_empty_input_invariants() {
    assert!(build_process_groups(&[], ProcessGroupSort::Cpu, 1, |_| None).is_empty());

    let procs = vec![
        // Zero-RSS + no-PSS member must not break `all_pss_exact` for a sibling with positive PSS.
        mk_proc(2000, 1, 1000, true, "zeta", 2.0, 100, Some(100), "/app.slice/app-zeta-2000.scope"),
        mk_proc(2001, 2000, 1000, true, "zeta-a", 1.0, 0, None, "/app.slice/app-zeta-2000.scope"),
        mk_proc(2002, 2000, 1000, true, "zeta-b", 1.0, 0, None, "/app.slice/app-zeta-2000.scope"),
        // All-zero group: uses_pss=false, all_pss_exact=false.
        mk_proc(2100, 1, 1000, true, "empty", 0.0, 0, None, "/app.slice/app-empty-2100.scope"),
        // Tie-breaker partner with identical CPU and mem as `zeta` (total_cpu=4.0, mem=100).
        mk_proc(1900, 1, 1000, true, "alpha", 4.0, 100, Some(100), "/app.slice/app-alpha-1900.scope"),
        // Self-loop ppid == pid treated as root.
        mk_proc(2200, 2200, 1000, true, "selfloop", 0.0, 50, Some(50), "/"),
        // Protected-only group has empty controllable_pids.
        mk_proc(1, 0, 0, false, "init", 0.0, 10, Some(10), "/"),
    ];

    let by_cpu = build_process_groups(&procs, ProcessGroupSort::Cpu, 2200, |_| None);
    assert_eq!(by_cpu[0].leader_pid, 1900, "lower leader_pid breaks CPU+mem tie");
    assert_eq!(by_cpu[1].leader_pid, 2000);
    assert!(by_cpu[1].uses_pss && by_cpu[1].all_pss_exact);
    assert!(!by_cpu[1].members[0].is_last_sibling || by_cpu[1].members[0].depth == 0);
    assert!(!by_cpu[1].members[1].is_last_sibling);
    assert!(by_cpu[1].members[2].is_last_sibling);

    let by_name = build_process_groups(&procs, ProcessGroupSort::Name, 2200, |_| None);
    assert_eq!(by_name[0].display_name, "alpha");
    assert_eq!(by_name.last().unwrap().display_name, "zeta");

    let empty = by_name.iter().find(|g| g.leader_pid == 2100).unwrap();
    assert!(!empty.uses_pss && !empty.all_pss_exact);
    let selfloop = by_name.iter().find(|g| g.leader_pid == 2200).unwrap();
    assert!(selfloop.controllable_pids.is_empty());
    assert_eq!(selfloop.members[0].depth, 0);
}

#[test]
fn waydroid_leader_priority_paradox_scope_key_and_pass4_exclusions() {
    let procs = vec![
        mk_proc(3000, 1, 1000, true, "subapp", 1.0, 500, Some(500), "/lxc.payload.waydroid"),
        mk_proc(3001, 1, 1000, true, "waydroid", 0.5, 50, Some(50), "/lxc.payload.waydroid"),
        // Non-container `waydroid.*` entry must not unify with another `waydroid.*` in Pass 4.
        mk_proc(3010, 1, 1000, true, "android-a", 0.2, 10, Some(10), "/app.slice/app-a-3010.scope"),
        mk_proc(3011, 1, 1000, true, "android-b", 0.2, 10, Some(10), "/app.slice/app-b-3011.scope"),
        // Paradox distinct game scope uses `scope:<label>` key even with desktop app identity.
        mk_proc(
            3100,
            1,
            1000,
            true,
            "pdx",
            1.0,
            200,
            Some(200),
            "/app.slice/app-paradox\\x2dlauncher-3100.scope",
        ),
        // Non-desktop identity uses `cg:<label>` and does not merge across scopes in Pass 4.
        mk_proc(3200, 1, 1000, true, "tool-a", 0.3, 30, Some(30), "/app.slice/run-p3200-i1.scope"),
        mk_proc(3201, 3200, 1000, true, "tool-b", 0.3, 30, Some(30), "/app.slice/app-tool-3200.scope"),
        mk_proc(3300, 1, 1000, true, "tool-c", 0.3, 30, Some(30), "/app.slice/app-tool-3300.scope"),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |p| match p.pid {
        3000 => Some(ProcessAppIdentity {
            app_key: "waydroid.com.game".into(),
            display_name: "Android Game".into(),
            icon: None,
            is_desktop_app: true,
        }),
        3001 => Some(ProcessAppIdentity {
            app_key: "waydroid".into(),
            display_name: "Waydroid Host".into(),
            icon: None,
            is_desktop_app: true,
        }),
        3010 | 3011 => Some(ProcessAppIdentity {
            app_key: "waydroid.com.other".into(),
            display_name: "Other Android".into(),
            icon: None,
            is_desktop_app: true,
        }),
        3100 => Some(ProcessAppIdentity {
            app_key: "steam".into(),
            display_name: "Paradox".into(),
            icon: None,
            is_desktop_app: true,
        }),
        3200 | 3201 | 3300 => Some(ProcessAppIdentity {
            app_key: "generic".into(),
            display_name: "Generic Tool".into(),
            icon: None,
            is_desktop_app: false,
        }),
        _ => None,
    });

    let wd = groups.iter().find(|g| g.key == "container:waydroid").expect("waydroid");
    assert_eq!(wd.display_name, "Waydroid Host");
    assert_eq!(wd.icon.as_deref(), Some("waydroid"));
    assert_eq!(groups.iter().filter(|g| g.display_name == "Other Android").count(), 2);

    let pdx = groups.iter().find(|g| g.leader_pid == 3100).expect("paradox");
    assert_eq!(pdx.key, "scope:app-paradox\\x2dlauncher-3100.scope");

    // `run-p3200-i1.scope` and `app-tool-3200.scope` merge in Pass 2; label prefers `app-*`.
    let tool = groups.iter().find(|g| g.leader_pid == 3200).expect("tool");
    assert_eq!(tool.cgroup_label.as_deref(), Some("app-tool-3200.scope"));
    assert_eq!(tool.key, "cg:app-tool-3200.scope");
    assert_eq!(groups.iter().filter(|g| g.display_name == "Generic Tool").count(), 2);
}

#[test]
fn pass2_does_not_merge_distinct_game_scope_with_same_root_pid() {
    let procs = vec![
        mk_proc(
            4200,
            1,
            1000,
            true,
            "hoi4",
            10.0,
            500_000,
            Some(500_000),
            "/app.slice/app-steam-app394360-4200.scope",
        ),
        mk_proc(
            4201,
            1,
            1000,
            true,
            "helper",
            1.0,
            20_000,
            Some(20_000),
            "/app.slice/run-p4200-i99.scope",
        ),
        mk_proc(
            4202,
            1,
            1000,
            true,
            "pdx",
            2.0,
            100_000,
            Some(100_000),
            "/app.slice/app-paradox\\x2dlauncher-4200.scope",
        ),
    ];

    let groups = build_process_groups(&procs, ProcessGroupSort::Cpu, 999_999, |_| None);
    assert_eq!(groups.len(), 3, "distinct game scopes must stay separate in Pass 2");
    assert!(groups.iter().any(|g| g.leader_pid == 4200 && g.members.len() == 1));
    assert!(groups.iter().any(|g| g.leader_pid == 4201 && g.members.len() == 1));
    assert!(groups.iter().any(|g| g.leader_pid == 4202 && g.members.len() == 1));
}
