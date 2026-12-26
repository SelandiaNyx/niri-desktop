//! Unit tests for `performance_gaming::task_manager`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, OpenFdBreakdown, ProcessEntry, SocketState};

use super::ProcSortMode;
use super::popover_inspect::{
    build_process_affinity_presets, format_fd_breakdown_pills, format_nice_value,
    format_socket_state_badge, process_priority_presets,
};
use super::process_rows::{cmp_cpu_percent_desc, sort_filtered_processes};


    #[test]
    fn task_manager_controls_and_affinity_presets_obey_i18n_and_topology_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Hybrid SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        let homo_smt = CpuTopologyInfo {
            model_name: "Homogeneous SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: Vec::new(),
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..8).collect(),
            is_hybrid: false,
            has_smt: true,
        };
        let plain = CpuTopologyInfo {
            model_name: "Plain".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0, 1, 2, 3],
            is_hybrid: false,
            has_smt: false,
        };

        assert_eq!(build_process_affinity_presets(&hybrid_ht, UiLocale::ZhCn).len(), 5);
        assert_eq!(build_process_affinity_presets(&homo_smt, UiLocale::ZhCn).len(), 2);
        assert_eq!(build_process_affinity_presets(&plain, UiLocale::ZhCn).len(), 1);
        assert_eq!(format_nice_value(-5), "-5");
        assert_eq!(format_nice_value(0), "0");
        assert_eq!(format_nice_value(10), "+10");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for topo in [&hybrid_ht, &homo_smt, &plain] {
                for (lbl, _) in build_process_affinity_presets(topo, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, &lbl),
                        Ok(()),
                        "invalid affinity preset ({loc:?}): {lbl}"
                    );
                }
            }
            for (_, lbl) in process_priority_presets(loc) {
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid priority preset ({loc:?}): {lbl}"
                );
            }
            let static_labels = [
                tr(loc, "实时刷新", "Live 2s"),
                tr(loc, "控制", "Manage"),
                tr(loc, "进程详情与内核拓扑", "Process Telemetry"),
                tr(loc, "读取中…", "Loading..."),
                tr(loc, "运行中", "Active"),
                tr(loc, "已暂停", "Paused"),
                tr(loc, "不可用", "Unavailable"),
                tr(loc, "PID", "PID"),
                tr(loc, "父 PID", "Parent PID"),
                tr(loc, "线程数", "Threads"),
                tr(loc, "优先级", "Nice"),
                tr(loc, "进程状态", "State"),
                tr(loc, "物理内存", "Memory"),
                tr(loc, "允许核心", "Allowed CPUs"),
                tr(loc, "cgroup 路径", "cgroup Path"),
                tr(loc, "进程优先级预设", "Process Priority Presets"),
                tr(
                    loc,
                    "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
                    "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
                ),
                tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity"),
                tr(loc, "进程状态控制", "Process State Control"),
                tr(loc, "暂停", "Pause (SIGSTOP)"),
                tr(loc, "恢复", "Resume (SIGCONT)"),
                tr(loc, "强制终止", "Force Kill"),
                tr(loc, "授权并应用", "Authorize & Apply"),
                tr(
                    loc,
                    "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
                    "Only processes owned by the active user UID can be controlled or terminated.",
                ),
                tr(loc, "详情", "Inspect"),
                tr(loc, "刷新", "Refresh"),
                tr(loc, "磁盘读写与文件描述符 FD", "Disk I/O & Open FD Breakdown"),
                tr(loc, "磁盘读 / 写", "Disk Read / Write"),
                tr(loc, "字符读 / 写", "Char Read / Write"),
                tr(loc, "活跃 TCP / UDP 套接字", "Active TCP / UDP Sockets"),
                tr(loc, "权限受限", "Restricted"),
                tr(loc, "权限边界", "Restricted"),
                tr(loc, "无活跃 TCP / UDP 套接字", "No active TCP / UDP sockets"),
                tr(
                    loc,
                    "当前进程非本用户所属或受会话保护，仅开放只读查看。",
                    "Process is privileged or protected; read-only inspection enabled.",
                ),
                tr(
                    loc,
                    "系统特权进程（非当前用户所有）：内核限制未提权读取磁盘读写计数与 FD 句柄，已安全降级。",
                    "Privileged process: kernel denies unprivileged access to /proc/<pid>/io and fd (graceful read-only boundary).",
                ),
                tr(
                    loc,
                    "需对应用户或管理员权限才可枚举该进程套接字句柄。",
                    "Owner or elevated privileges required to enumerate sockets for this process.",
                ),
            ];
            for copy in static_labels {
                assert_eq!(
                    validate_single_language_copy(loc, copy),
                    Ok(()),
                    "invalid task manager copy ({loc:?}): {copy}"
                );
            }

            let sample_breakdown = OpenFdBreakdown {
                scanned_total: 12,
                truncated: false,
                regular_files: 4,
                pipes: 2,
                sockets: 3,
                anon_inodes: 2,
                epoll_count: 1,
                eventfd_count: 1,
                devices: 1,
                other: 0,
                device_paths: vec!["/dev/dri/renderD128".into()],
                notable_files: Vec::new(),
                resolved_sockets: Vec::new(),
                entries: Vec::new(),
            };
            for pill in format_fd_breakdown_pills(&sample_breakdown, loc) {
                assert_eq!(
                    validate_single_language_copy(loc, &pill),
                    Ok(()),
                    "invalid FD pill ({loc:?}): {pill}"
                );
            }
            for st in [
                SocketState::Listen,
                SocketState::Bound,
                SocketState::Established,
                SocketState::TimeWait,
            ] {
                let (lbl, _) = format_socket_state_badge(st, loc);
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid socket state ({loc:?}): {lbl}"
                );
            }
        }
    }

#[test]
fn sort_filtered_processes_driftsort_handles_interleaved_non_finite_cpu_without_panic() {
    use std::cmp::Ordering;

    assert_eq!(cmp_cpu_percent_desc(f32::NAN, f32::NAN), Ordering::Equal);
    assert_eq!(
        cmp_cpu_percent_desc(f32::NAN, f32::INFINITY),
        Ordering::Equal
    );
    assert_eq!(
        cmp_cpu_percent_desc(f32::NEG_INFINITY, f32::INFINITY),
        Ordering::Equal
    );
    assert_eq!(cmp_cpu_percent_desc(f32::MIN, f32::NAN), Ordering::Less);
    assert_eq!(cmp_cpu_percent_desc(f32::NAN, f32::MIN), Ordering::Greater);
    assert_eq!(cmp_cpu_percent_desc(0.0, -0.0), Ordering::Less);
    assert_eq!(cmp_cpu_percent_desc(12.5, 42.0), Ordering::Greater);

    let samples: [f32; 32] = [
        f32::NAN,
        15.0,
        f32::INFINITY,
        0.0,
        f32::NEG_INFINITY,
        88.5,
        -f32::NAN,
        2.5,
        f32::from_bits(0x7fc0_0001),
        -0.0,
        54.25,
        f32::NAN,
        9.0,
        f32::INFINITY,
        -3.5,
        31.0,
        f32::NEG_INFINITY,
        f32::MAX,
        0.25,
        f32::NAN,
        f32::MIN,
        15.0,
        f32::INFINITY,
        4.75,
        -10.0,
        f32::NAN,
        73.0,
        f32::NEG_INFINITY,
        22.5,
        -0.0,
        f32::from_bits(0x7fc0_0002),
        0.0,
    ];

    let entries: Vec<ProcessEntry> = samples
        .iter()
        .enumerate()
        .map(|(i, &cpu)| ProcessEntry {
            pid: 2000 + i as i32,
            ppid: 1,
            uid: 1000,
            owned_by_current_user: true,
            name: format!("proc-{i}"),
            cmdline: String::new(),
            cpu_percent: cpu,
            rss_kib: (i as u64 + 1) * 512,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: false,
        })
        .collect();

    assert!(entries.len() >= 24);
    let expected_finite = samples.iter().filter(|v| v.is_finite()).count();

    // Non-search mode ignores relevance score across all 32 entries.
    let mut rows: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = entries
        .iter()
        .enumerate()
        .map(|(i, p)| ((i % 3) as u32 * 10, p, None, None))
        .collect();
    sort_filtered_processes(&mut rows, ProcSortMode::Cpu, false);
    assert_eq!(rows.len(), samples.len());

    let first_non_finite = rows
        .iter()
        .position(|r| !r.1.cpu_percent.is_finite())
        .unwrap_or(rows.len());
    assert_eq!(first_non_finite, expected_finite);
    for pair in rows[..first_non_finite].windows(2) {
        assert_ne!(
            pair[0].1.cpu_percent.total_cmp(&pair[1].1.cpu_percent),
            Ordering::Less,
            "finite process CPU order violated: {} before {}",
            pair[0].1.cpu_percent,
            pair[1].1.cpu_percent
        );
    }
    for r in &rows[first_non_finite..] {
        assert!(!r.1.cpu_percent.is_finite());
    }
    for pair in rows[first_non_finite..].windows(2) {
        assert!(
            pair[0].1.effective_mem_kib() >= pair[1].1.effective_mem_kib(),
            "non-finite process mem tie-breaker violated: {} before {}",
            pair[0].1.effective_mem_kib(),
            pair[1].1.effective_mem_kib()
        );
    }

    // Search mode orders by relevance score first, then CPU descending with NaN at tail.
    let mut search_rows: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = entries
        .iter()
        .enumerate()
        .map(|(i, p)| (if i == 31 { 50 } else { 10 }, p, None, None))
        .collect();
    search_rows[0].0 = 5;
    sort_filtered_processes(&mut search_rows, ProcSortMode::Cpu, true);
    assert_eq!(search_rows[0].0, 50);
    assert_eq!(search_rows[search_rows.len() - 1].0, 5);
    let mid = &search_rows[1..search_rows.len() - 1];
    let mid_non_finite = mid
        .iter()
        .position(|r| !r.1.cpu_percent.is_finite())
        .unwrap_or(mid.len());
    for pair in mid[..mid_non_finite].windows(2) {
        assert_ne!(
            pair[0].1.cpu_percent.total_cmp(&pair[1].1.cpu_percent),
            Ordering::Less
        );
    }
    for r in &mid[mid_non_finite..] {
        assert!(!r.1.cpu_percent.is_finite());
    }
}
