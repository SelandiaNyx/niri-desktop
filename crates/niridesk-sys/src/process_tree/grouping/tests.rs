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
