//! Unit tests for `performance_gaming::task_manager`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, OpenFdBreakdown, ProcessEntry, SocketState};

use super::ProcSortMode;
use super::popover_inspect::{
    build_process_affinity_presets, format_fd_breakdown_pills, format_nice_value,
    format_socket_state_badge, process_priority_presets,
};
use super::process_rows::{
    cmp_cpu_percent_desc, format_cpu_percent_pill, format_mem_badge_tooltip,
    sort_filtered_processes,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars (ascending).
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode `White_Space` scalars (U+0085 belongs to C1 controls).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn make_proc(pid: i32, name: &str, cpu_percent: f32, rss_kib: u64, pss_kib: Option<u64>) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: name.to_string(),
        cmdline: String::new(),
        cpu_percent,
        rss_kib,
        pss_kib,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    }
}

fn assert_clean_ui_copy(loc: UiLocale, text: &str) {
    assert!(!text.trim().is_empty(), "empty UI copy ({loc:?})");
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "invalid single-language copy ({loc:?}): {text:?}"
    );
    for ch in text.chars() {
        assert!(!ch.is_control(), "unexpected control {ch:?} in ({loc:?}): {text:?}");
        assert!(!ALL_17_BIDI_CHARS.contains(&ch), "unexpected Bidi {ch:?} in ({loc:?}): {text:?}");
        assert!(
            !NON_CONTROL_UNICODE_WS_18.contains(&ch),
            "unexpected non-ASCII ws {ch:?} in ({loc:?}): {text:?}"
        );
    }
}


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
            target: None,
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

#[test]
fn unicode_matrix_constants_are_exact_and_disjoint() {
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(NON_CONTROL_UNICODE_WS_18.len(), 18);
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(NON_CONTROL_UNICODE_WS_18.iter().all(|c| c.is_whitespace() && !c.is_control()));
    assert!(controls.iter().all(|c| c.is_control()));
    assert!(ALL_17_BIDI_CHARS.iter().all(|c| !c.is_control() && !c.is_whitespace()));
}

#[test]
fn format_mem_badge_tooltip_all_branches_and_overflow_saturation() {
    let cases = [
        ("fallback", 4096_u64, None),
        ("pss_lt_rss", 4096_u64, Some(2048)),
        ("pss_eq_rss", 4096_u64, Some(4096)),
        ("pss_gt_rss", 4096_u64, Some(8192)),
        ("zero", 0_u64, Some(0)),
        ("max_fallback", u64::MAX, None),
        ("max_pss_eq", u64::MAX, Some(u64::MAX)),
        ("max_rss_small_pss", u64::MAX, Some(1024)),
    ];

    for (label, rss, pss) in cases {
        let p = make_proc(123, "demo", 0.0, rss, pss);
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let tip = format_mem_badge_tooltip(&p, loc);
            assert_clean_ui_copy(loc, &tip);
            match (label, loc) {
                ("pss_lt_rss" | "max_rss_small_pss", UiLocale::ZhCn) => {
                    assert!(tip.contains("常驻内存"), "missing RSS detail: {tip}");
                }
                ("pss_lt_rss" | "max_rss_small_pss", UiLocale::EnUs) => {
                    assert!(tip.contains("resident:"), "missing RSS detail: {tip}");
                }
                ("pss_eq_rss" | "pss_gt_rss" | "zero" | "max_pss_eq", UiLocale::ZhCn) => {
                    assert!(tip.contains("真实按比例内存") && !tip.contains("常驻内存"), "unexpected format: {tip}");
                }
                ("pss_eq_rss" | "pss_gt_rss" | "zero" | "max_pss_eq", UiLocale::EnUs) => {
                    assert!(tip.contains("Proportional memory") && !tip.contains("resident:"), "unexpected format: {tip}");
                }
                ("fallback" | "max_fallback", UiLocale::ZhCn) => {
                    assert!(tip.contains("估算"), "missing fallback note: {tip}");
                }
                ("fallback" | "max_fallback", UiLocale::EnUs) => {
                    assert!(tip.contains("fallback"), "missing fallback note: {tip}");
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn cmp_cpu_percent_desc_satisfies_total_order_axioms_and_nice_boundaries() {
    use std::cmp::Ordering;

    let vals: [f32; 17] = [
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7f80_0001), // signaling NaN
        f32::from_bits(0x7fc0_0001), // quiet payload NaN
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MIN,
        -1.0,
        -f32::MIN_POSITIVE,
        -f32::from_bits(1),
        -0.0,
        0.0,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        0.5,
        100.0,
        f32::MAX,
    ];

    for &a in &vals {
        assert_eq!(cmp_cpu_percent_desc(a, a), Ordering::Equal, "reflexive failed for {a:?}");
        for &b in &vals {
            let ab = cmp_cpu_percent_desc(a, b);
            let ba = cmp_cpu_percent_desc(b, a);
            assert_eq!(ab, ba.reverse(), "antisymmetry failed for ({a:?}, {b:?})");
            for &c in &vals {
                let bc = cmp_cpu_percent_desc(b, c);
                let ac = cmp_cpu_percent_desc(a, c);
                if ab == Ordering::Less && bc != Ordering::Greater {
                    assert_eq!(ac, Ordering::Less, "transitivity failed for ({a:?}, {b:?}, {c:?})");
                }
            }
        }
    }

    assert_eq!(format_nice_value(i32::MIN), "-2147483648");
    assert_eq!(format_nice_value(-20), "-20");
    assert_eq!(format_nice_value(-1), "-1");
    assert_eq!(format_nice_value(0), "0");
    assert_eq!(format_nice_value(1), "+1");
    assert_eq!(format_nice_value(19), "+19");
    assert_eq!(format_nice_value(20), "+20");
    assert_eq!(format_nice_value(i32::MAX), "+2147483647");
}

#[test]
fn sort_filtered_processes_ram_cpu_ties_and_empty_single_edge_cases() {
    let p_a = make_proc(10, "a", 5.0, 2000, Some(500)); // eff 500
    let p_b = make_proc(20, "b", 5.0, 1000, None);      // eff 1000
    let p_c = make_proc(5, "c", 5.0, 1000, Some(1000)); // eff 1000, lower pid than p_b
    let p_d = make_proc(30, "d", 5.0, 0, Some(0));      // eff 0
    let p_e = make_proc(40, "e", 5.0, 100, Some(u64::MAX)); // eff u64::MAX

    for mode in [ProcSortMode::Cpu, ProcSortMode::Ram, ProcSortMode::Name] {
        for searching in [false, true] {
            let mut empty: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = Vec::new();
            sort_filtered_processes(&mut empty, mode, searching);
            assert!(empty.is_empty());

            let mut single = vec![(1, &p_a, None, None)];
            sort_filtered_processes(&mut single, mode, searching);
            assert_eq!(single[0].1.pid, 10);
        }
    }

    // RAM sort ignores relevance when searching == false, prefers effective_mem_kib, breaks ties by PID asc.
    let mut ram_rows = vec![
        (1, &p_d, None, None),
        (99, &p_a, None, None),
        (5, &p_b, None, None),
        (2, &p_c, None, None),
        (0, &p_e, None, None),
    ];
    sort_filtered_processes(&mut ram_rows, ProcSortMode::Ram, false);
    let ram_pids: Vec<i32> = ram_rows.iter().map(|r| r.1.pid).collect();
    assert_eq!(ram_pids, vec![40, 5, 20, 10, 30]);

    // RAM sort with searching == true orders by relevance score desc first.
    sort_filtered_processes(&mut ram_rows, ProcSortMode::Ram, true);
    let ram_search_pids: Vec<i32> = ram_rows.iter().map(|r| r.1.pid).collect();
    assert_eq!(ram_search_pids, vec![10, 20, 5, 30, 40]);

    // CPU ties break by effective_mem_kib desc, then PID asc.
    let mut cpu_tie_rows = vec![
        (0, &p_a, None, None),
        (0, &p_b, None, None),
        (0, &p_c, None, None),
        (0, &p_d, None, None),
        (0, &p_e, None, None),
    ];
    sort_filtered_processes(&mut cpu_tie_rows, ProcSortMode::Cpu, false);
    let cpu_tie_pids: Vec<i32> = cpu_tie_rows.iter().map(|r| r.1.pid).collect();
    assert_eq!(cpu_tie_pids, vec![40, 5, 20, 10, 30]);
}

#[test]
fn sort_filtered_processes_name_friendly_override_case_and_unicode_matrices() {
    let p_alpha = make_proc(10, "z_proc", 1.0, 100, None);
    let p_beta = make_proc(2, "Beta", 1.0, 100, None);
    let p_beta_dup = make_proc(1, "beta", 1.0, 100, None);
    let p_gamma = make_proc(3, "gamma", 1.0, 100, None);

    let mut rows = vec![
        (5, &p_gamma, None, None),
        (20, &p_beta, None, None),
        (10, &p_beta_dup, None, None),
        (1, &p_alpha, None, Some("Alpha".to_string())),
    ];
    sort_filtered_processes(&mut rows, ProcSortMode::Name, false);
    let pids: Vec<i32> = rows.iter().map(|r| r.1.pid).collect();
    assert_eq!(pids, vec![10, 1, 2, 3]);

    sort_filtered_processes(&mut rows, ProcSortMode::Name, true);
    let search_pids: Vec<i32> = rows.iter().map(|r| r.1.pid).collect();
    assert_eq!(search_pids, vec![2, 1, 3, 10]);

    // Unicode `.to_lowercase()` folds non-ASCII case so 'É' (U+00C9) sorts with 'é' (U+00E9)
    // after ASCII 'z', breaking ties by PID ascending.
    let p_upper_e = make_proc(11, "Éclair", 0.0, 1, None);
    let p_lower_e = make_proc(10, "éclair", 0.0, 1, None);
    let p_ascii_z = make_proc(12, "zebra", 0.0, 1, None);
    let mut non_ascii = vec![
        (0, &p_upper_e, None, None),
        (0, &p_ascii_z, None, None),
        (0, &p_lower_e, None, None),
    ];
    sort_filtered_processes(&mut non_ascii, ProcSortMode::Name, false);
    assert_eq!(
        non_ascii.iter().map(|r| r.1.pid).collect::<Vec<_>>(),
        vec![12, 10, 11]
    );

    // Inject all 17 Bidi, 65 C0+C1 control, and 18 non-control Unicode WS chars into names.
    let mut entries: Vec<ProcessEntry> = Vec::new();
    for (pid, ch) in (5000_i32..).zip(
        ALL_17_BIDI_CHARS
            .into_iter()
            .chain(all_65_controls())
            .chain(NON_CONTROL_UNICODE_WS_18),
    ) {
        entries.push(make_proc(pid, &format!("p{ch}x"), 0.0, 1, None));
    }
    let expected_count = entries.len();
    let mut unicode_rows: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = entries
        .iter()
        .enumerate()
        .map(|(i, p)| ((i % 4) as u32, p, None, (i % 5 == 0).then(|| p.name.clone())))
        .collect();
    sort_filtered_processes(&mut unicode_rows, ProcSortMode::Name, false);
    assert_eq!(unicode_rows.len(), expected_count);
    for pair in unicode_rows.windows(2) {
        let an = pair[0].3.as_deref().unwrap_or(&pair[0].1.name).to_lowercase();
        let bn = pair[1].3.as_deref().unwrap_or(&pair[1].1.name).to_lowercase();
        assert!(
            an < bn || (an == bn && pair[0].1.pid <= pair[1].1.pid),
            "name sort invariant violated: {an:?} ({}) vs {bn:?} ({})",
            pair[0].1.pid,
            pair[1].1.pid
        );
    }
}

#[test]
fn process_rows_static_ui_copy_is_pure_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let labels = [
            tr(loc, "当前暂无进程数据", "No process data"),
            tr(
                loc,
                "点击刷新进程加载实时系统任务列表。",
                "Click Refresh to load active system processes.",
            ),
            tr(loc, "未找到符合筛选条件的进程。", "No processes match the current filter."),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "结束", "End"),
            tr(loc, "结束进程", "Terminate"),
        ];
        for copy in labels {
            assert_clean_ui_copy(loc, copy);
        }
    }

    assert_clean_ui_copy(
        UiLocale::ZhCn,
        "将向该用户进程发送终止信号，未保存的数据可能会丢失。",
    );
    assert_clean_ui_copy(
        UiLocale::EnUs,
        "This sends SIGTERM to terminate the user process; unsaved work may be lost.",
    );
}

#[test]
fn format_cpu_percent_pill_clamps_non_finite_and_negative_values() {
    assert_eq!(format_cpu_percent_pill(f32::NAN), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(f32::INFINITY), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(f32::NEG_INFINITY), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(-0.0), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(-12.5), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(0.0), "CPU 0.0%");
    assert_eq!(format_cpu_percent_pill(42.34), "CPU 42.3%");
}
