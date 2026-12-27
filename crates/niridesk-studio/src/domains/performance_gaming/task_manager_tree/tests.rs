//! Unit tests for `task_manager_tree` single-language copy and subprocess role labels.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{GroupOpSummary, ProcessGroup, SubprocessRole};

use super::formatters::{format_group_mem_tooltip, format_group_op_result, localize_subprocess_role};
use super::tree_render::{FilteredGroup, sort_filtered_groups};
use crate::domains::performance_gaming::task_manager::ProcSortMode;

#[test]
fn grouped_task_manager_copy_and_role_labels_pass_strict_single_language_audit() {
    let all_roles = [
        SubprocessRole::GpuProcess,
        SubprocessRole::Renderer,
        SubprocessRole::Utility,
        SubprocessRole::Zygote,
        SubprocessRole::CrashReporter,
        SubprocessRole::WebHelper,
        SubprocessRole::AudioService,
        SubprocessRole::WineProton,
        SubprocessRole::WaylandBridge,
        SubprocessRole::ShellHelper,
    ];

    let sample_group = ProcessGroup {
        key: "app:1000:google-chrome".into(),
        display_name: "Chrome".into(),
        icon: Some("google-chrome".into()),
        leader_pid: 15855,
        cgroup_label: Some("app-com.google.Chrome-15855.scope".into()),
        total_cpu_percent: 12.5,
        total_mem_kib: 1_800_000,
        total_rss_kib: 4_300_000,
        uses_pss: true,
        all_pss_exact: true,
        uses_drm_gpu: true,
        owned_by_current_user: true,
        controllable_pids: vec![15855, 15876],
        members: Vec::new(),
    };
    let summary = GroupOpSummary {
        requested: 3,
        succeeded: 2,
        already_exited: 1,
        skipped_protected: 0,
        failed: 0,
        first_error: None,
    };

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for role in all_roles {
            let lbl = localize_subprocess_role(role, loc);
            assert_eq!(
                validate_single_language_copy(loc, lbl),
                Ok(()),
                "invalid subprocess role copy ({loc:?}): {lbl}"
            );
        }

        let tip = format_group_mem_tooltip(&sample_group, loc);
        assert_eq!(
            validate_single_language_copy(loc, &tip),
            Ok(()),
            "invalid group memory tooltip ({loc:?}): {tip}"
        );

        let op_msg = format_group_op_result(
            "已发送整组退出信号",
            "Sent group termination signal",
            &summary,
            loc,
        );
        assert_eq!(
            validate_single_language_copy(loc, &op_msg),
            Ok(()),
            "invalid group op message ({loc:?}): {op_msg}"
        );

        let static_labels = [
            tr(loc, "分组树", "Grouped"),
            tr(loc, "平铺", "Flat"),
            tr(loc, "整组", "Group"),
            tr(loc, "结束组", "End Group"),
            tr(loc, "结束整组", "End Group"),
            tr(loc, "结束", "End"),
            tr(loc, "整组即时 CPU 绑核", "Group Live CPU Core Affinity"),
            tr(loc, "整组进程状态控制", "Group State Control"),
            tr(loc, "整组暂停", "Pause Group"),
            tr(loc, "整组恢复", "Resume Group"),
            tr(loc, "整组强制终止", "Force Kill Group"),
            tr(loc, "强制终止整组", "Force Kill Group"),
            tr(
                loc,
                "展开或折叠该应用组内的子进程树",
                "Expand or collapse subprocesses in this app group",
            ),
            tr(
                loc,
                "查看应用组汇总占用，或对整组执行核心绑定、暂停/恢复与强制终止",
                "Inspect group totals or apply CPU pinning, pause/resume, and force kill to the whole group",
            ),
            tr(
                loc,
                "将向该应用组内所有当前用户所属进程发送安全退出信号，未保存的数据可能会丢失。",
                "This sends a graceful termination signal to every user-owned process in the group; unsaved work may be lost.",
            ),
            tr(
                loc,
                "该组内无可由当前用户直接控制的进程，仅开放只读统计。",
                "No user-controllable processes in this group; read-only summary only.",
            ),
            tr(
                loc,
                "将立即强制结束组内所有当前用户进程，未保存的数据会直接丢失。",
                "Immediately kills all user-owned processes in this group without cleanup; unsaved work will be lost.",
            ),
            tr(
                loc,
                "未找到符合筛选条件的应用组或进程。",
                "No app groups or processes match the current filter.",
            ),
        ];
        for copy in static_labels {
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "invalid grouped task manager copy ({loc:?}): {copy}"
            );
        }
    }
}

#[test]
fn sort_filtered_groups_driftsort_handles_interleaved_non_finite_cpu_without_panic() {
    use std::cmp::Ordering;

    let samples: [f32; 32] = [
        f32::NAN,
        12.5,
        f32::INFINITY,
        0.0,
        f32::NEG_INFINITY,
        42.0,
        -f32::NAN,
        1.25,
        f32::from_bits(0x7fc0_0001),
        -0.0,
        99.5,
        f32::NAN,
        7.5,
        f32::INFINITY,
        -5.0,
        24.0,
        f32::NEG_INFINITY,
        f32::MAX,
        0.5,
        f32::NAN,
        f32::MIN,
        12.5,
        f32::INFINITY,
        3.25,
        -1.0,
        f32::NAN,
        64.0,
        f32::NEG_INFINITY,
        18.75,
        -0.0,
        f32::from_bits(0x7fc0_0002),
        0.0,
    ];

    let mut groups: Vec<FilteredGroup> = samples
        .iter()
        .enumerate()
        .map(|(i, &cpu)| FilteredGroup {
            score: 100,
            group: ProcessGroup {
                key: format!("app:1000:proc-{i}"),
                display_name: format!("Group {i}"),
                icon: None,
                leader_pid: 1000 + i as i32,
                cgroup_label: None,
                total_cpu_percent: cpu,
                total_mem_kib: (i as u64 + 1) * 1024,
                total_rss_kib: (i as u64 + 1) * 2048,
                uses_pss: true,
                all_pss_exact: true,
                uses_drm_gpu: false,
                owned_by_current_user: true,
                controllable_pids: Vec::new(),
                members: Vec::new(),
            },
            matched_child_pids: None,
        })
        .collect();

    assert!(groups.len() >= 24);
    sort_filtered_groups(&mut groups, ProcSortMode::Cpu);
    assert_eq!(groups.len(), samples.len());

    let first_non_finite = groups
        .iter()
        .position(|fg| !fg.group.total_cpu_percent.is_finite())
        .unwrap_or(groups.len());
    let expected_finite = samples.iter().filter(|v| v.is_finite()).count();
    assert_eq!(first_non_finite, expected_finite);

    // Finite prefix must be non-increasing under IEEE total order.
    for pair in groups[..first_non_finite].windows(2) {
        assert_ne!(
            pair[0]
                .group
                .total_cpu_percent
                .total_cmp(&pair[1].group.total_cpu_percent),
            Ordering::Less,
            "finite group CPU order violated: {} before {}",
            pair[0].group.total_cpu_percent,
            pair[1].group.total_cpu_percent
        );
    }

    // All non-finite entries must sink to the tail and break ties by memory descending.
    for fg in &groups[first_non_finite..] {
        assert!(!fg.group.total_cpu_percent.is_finite());
    }
    for pair in groups[first_non_finite..].windows(2) {
        assert!(
            pair[0].group.total_mem_kib >= pair[1].group.total_mem_kib,
            "non-finite group mem tie-breaker violated: {} before {}",
            pair[0].group.total_mem_kib,
            pair[1].group.total_mem_kib
        );
    }

    // Score ordering must still take priority over CPU values.
    groups[0].score = 50;
    let last_idx = groups.len() - 1;
    groups[last_idx].score = 200;
    sort_filtered_groups(&mut groups, ProcSortMode::Cpu);
    assert_eq!(groups[0].score, 200);
    assert_eq!(groups[groups.len() - 1].score, 50);
}

fn make_group(key: &str, name: &str, cpu: f32, mem_kib: u64, rss_kib: u64) -> ProcessGroup {
    ProcessGroup {
        key: key.into(),
        display_name: name.into(),
        icon: None,
        leader_pid: 1000,
        cgroup_label: None,
        total_cpu_percent: cpu,
        total_mem_kib: mem_kib,
        total_rss_kib: rss_kib,
        uses_pss: true,
        all_pss_exact: true,
        uses_drm_gpu: false,
        owned_by_current_user: true,
        controllable_pids: Vec::new(),
        members: Vec::new(),
    }
}

fn make_filtered_group(
    score: u32,
    key: &str,
    name: &str,
    cpu: f32,
    mem_kib: u64,
) -> FilteredGroup {
    FilteredGroup {
        score,
        group: make_group(key, name, cpu, mem_kib, mem_kib),
        matched_child_pids: None,
    }
}

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const CONTROL_65: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

#[test]
fn localize_subprocess_role_is_unique_and_non_empty_per_locale() {
    use std::collections::HashSet;

    let all_roles = [
        SubprocessRole::GpuProcess,
        SubprocessRole::Renderer,
        SubprocessRole::Utility,
        SubprocessRole::Zygote,
        SubprocessRole::CrashReporter,
        SubprocessRole::WebHelper,
        SubprocessRole::AudioService,
        SubprocessRole::WineProton,
        SubprocessRole::WaylandBridge,
        SubprocessRole::ShellHelper,
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let mut seen = HashSet::new();
        for role in all_roles {
            let lbl = localize_subprocess_role(role, loc);
            assert!(!lbl.trim().is_empty(), "empty label for {role:?} ({loc:?})");
            assert!(
                !lbl.chars()
                    .any(|c| BIDI_17.contains(&c) || CONTROL_65.contains(&c)),
                "unexpected Bidi/control char in role label ({loc:?}): {lbl:?}"
            );
            assert!(
                seen.insert(lbl),
                "duplicate subprocess role label ({loc:?}): {lbl:?}"
            );
        }
        assert_eq!(seen.len(), all_roles.len());
    }
}

#[test]
fn format_group_mem_tooltip_covers_all_branches_and_saturation_bounds() {
    let cases = [
        // (uses_pss, mem_kib, rss_kib, expect_zh_sub, expect_en_sub)
        (true, 1_024, 4_096, "已剔除共享页重复统计", "de-duplicated"),
        (true, 2_048, 2_048, "整组真实按比例内存", "Group proportional memory"),
        (true, 4_096, 1_024, "整组真实按比例内存", "Group proportional memory"),
        (false, 2_048, 2_048, "受权限限制按常驻内存估算", "privileged fallback"),
        (false, 1_024, 8_192, "受权限限制按常驻内存估算", "privileged fallback"),
        (true, 0, 0, "共 0 个进程", "0 processes"),
        (true, u64::MAX, u64::MAX, "整组真实按比例内存", "Group proportional memory"),
        (false, u64::MAX, u64::MAX, "受权限限制按常驻内存估算", "privileged fallback"),
    ];

    for (uses_pss, mem_kib, rss_kib, zh_sub, en_sub) in cases {
        let mut g = make_group("app:1000:edge", "Edge", 0.0, mem_kib, rss_kib);
        g.uses_pss = uses_pss;

        let zh = format_group_mem_tooltip(&g, UiLocale::ZhCn);
        assert!(zh.contains(zh_sub), "missing {zh_sub:?} in {zh:?}");
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh),
            Ok(()),
            "invalid zh tooltip: {zh:?}"
        );

        let en = format_group_mem_tooltip(&g, UiLocale::EnUs);
        assert!(en.contains(en_sub), "missing {en_sub:?} in {en:?}");
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en),
            Ok(()),
            "invalid en tooltip: {en:?}"
        );
    }

    // Deduplicated PSS branch must omit the RSS suffix when rss <= mem.
    let mut equal_pss = make_group("app:1000:eq", "Eq", 0.0, 2_048, 2_048);
    equal_pss.uses_pss = true;
    assert!(!format_group_mem_tooltip(&equal_pss, UiLocale::ZhCn).contains("原始常驻累加"));
    assert!(!format_group_mem_tooltip(&equal_pss, UiLocale::EnUs).contains("raw resident sum"));
}

#[test]
fn format_group_op_result_covers_all_summary_branches_and_flags_overflow() {
    let clean = GroupOpSummary {
        requested: 0,
        succeeded: 0,
        already_exited: 0,
        skipped_protected: 0,
        failed: 0,
        first_error: None,
    };
    let zh_clean = format_group_op_result("已暂停", "Paused", &clean, UiLocale::ZhCn);
    let en_clean = format_group_op_result("已暂停", "Paused", &clean, UiLocale::EnUs);
    assert_eq!(zh_clean, "已暂停：已处理 0 个进程。");
    assert_eq!(en_clean, "Paused: handled 0 processes.");

    let mixed_cases = [
        (2, 3, 1, 0, "已处理 5 个进程（跳过受保护 1，失败 0）", "handled 5 processes (skipped protected 1, failed 0)"),
        (1, 0, 0, 4, "已处理 1 个进程（跳过受保护 0，失败 4）", "handled 1 processes (skipped protected 0, failed 4)"),
        (4, 2, 3, 5, "已处理 6 个进程（跳过受保护 3，失败 5）", "handled 6 processes (skipped protected 3, failed 5)"),
    ];
    for (succeeded, already_exited, skipped_protected, failed, zh_exp, en_exp) in mixed_cases {
        let s = GroupOpSummary {
            requested: succeeded + already_exited + skipped_protected + failed,
            succeeded,
            already_exited,
            skipped_protected,
            failed,
            first_error: Some("EPERM".into()),
        };
        let zh = format_group_op_result("已终止", "Terminated", &s, UiLocale::ZhCn);
        let en = format_group_op_result("已终止", "Terminated", &s, UiLocale::EnUs);
        assert!(zh.contains(zh_exp), "unexpected zh msg: {zh:?}");
        assert!(en.contains(en_exp), "unexpected en msg: {en:?}");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }

    // Exact `usize::MAX` boundary and saturating overflow guard (must never panic).
    let max_str = usize::MAX.to_string();
    let near_max = GroupOpSummary {
        requested: usize::MAX,
        succeeded: usize::MAX,
        already_exited: 0,
        skipped_protected: 0,
        failed: 0,
        first_error: None,
    };
    let max_en = format_group_op_result("已终止", "Terminated", &near_max, UiLocale::EnUs);
    assert!(max_en.contains(&max_str));

    let overflowing_cases = [
        (usize::MAX, 1, 0, 0),
        (usize::MAX, usize::MAX, usize::MAX, usize::MAX),
    ];
    for (succeeded, already_exited, skipped_protected, failed) in overflowing_cases {
        let s = GroupOpSummary {
            requested: usize::MAX,
            succeeded,
            already_exited,
            skipped_protected,
            failed,
            first_error: None,
        };
        let zh = format_group_op_result("已终止", "Terminated", &s, UiLocale::ZhCn);
        let en = format_group_op_result("已终止", "Terminated", &s, UiLocale::EnUs);
        assert!(zh.contains(&format!("已处理 {max_str} 个进程")), "unexpected zh: {zh:?}");
        assert!(en.contains(&format!("handled {max_str} processes")), "unexpected en: {en:?}");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }
}

#[test]
fn sort_filtered_groups_handles_ram_name_empty_single_and_adversarial_strings() {
    use std::collections::HashSet;

    // Empty and singleton slices must be no-ops.
    let mut empty: Vec<FilteredGroup> = Vec::new();
    for mode in [ProcSortMode::Cpu, ProcSortMode::Ram, ProcSortMode::Name] {
        sort_filtered_groups(&mut empty, mode);
        assert!(empty.is_empty());
    }
    let mut one = vec![make_filtered_group(42, "k:1", "Solo", 1.5, 512)];
    for mode in [ProcSortMode::Cpu, ProcSortMode::Ram, ProcSortMode::Name] {
        sort_filtered_groups(&mut one, mode);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].group.key, "k:1");
    }

    // RAM sort: score takes precedence, then total_mem_kib descending including u64::MAX / 0.
    let mut ram_groups = vec![
        make_filtered_group(10, "k:zero", "Zero", 0.0, 0),
        make_filtered_group(10, "k:max", "Max", 0.0, u64::MAX),
        make_filtered_group(10, "k:mid", "Mid", 0.0, u64::MAX - 1),
        make_filtered_group(50, "k:high-score", "HighScore", 0.0, 1),
    ];
    sort_filtered_groups(&mut ram_groups, ProcSortMode::Ram);
    let keys: Vec<&str> = ram_groups.iter().map(|fg| fg.group.key.as_str()).collect();
    assert_eq!(keys, ["k:high-score", "k:max", "k:mid", "k:zero"]);

    // Name sort: score takes precedence, then case-insensitive ASCII order.
    let mut bidi_name = String::from("beta");
    bidi_name.extend(BIDI_17);
    let mut ctrl_name = String::new();
    ctrl_name.extend(CONTROL_65);
    ctrl_name.push_str("ctrl");
    let mut ws_name = String::new();
    ws_name.extend(UNICODE_WS_18);
    ws_name.push_str("ws");

    let mut name_groups = vec![
        make_filtered_group(10, "k:delta", "delta", 0.0, 1),
        make_filtered_group(10, "k:alpha", "ALPHA", 0.0, 1),
        make_filtered_group(10, "k:bidi", &bidi_name, 0.0, 1),
        make_filtered_group(10, "k:ctrl", &ctrl_name, 0.0, 1),
        make_filtered_group(10, "k:ws", &ws_name, 0.0, 1),
        make_filtered_group(99, "k:top", "zzz", 0.0, 1),
    ];
    name_groups[2].matched_child_pids = Some(HashSet::from([77, 88]));

    sort_filtered_groups(&mut name_groups, ProcSortMode::Name);
    assert_eq!(name_groups[0].group.key, "k:top");
    assert_eq!(name_groups[name_groups.len() - 1].group.key, "k:ws");
    let alpha_pos = name_groups
        .iter()
        .position(|fg| fg.group.key == "k:alpha")
        .unwrap();
    let delta_pos = name_groups
        .iter()
        .position(|fg| fg.group.key == "k:delta")
        .unwrap();
    assert!(alpha_pos < delta_pos);

    // `matched_child_pids` must travel intact with its owning group.
    let bidi_entry = name_groups
        .iter()
        .find(|fg| fg.group.key == "k:bidi")
        .unwrap();
    assert_eq!(
        bidi_entry.matched_child_pids,
        Some(HashSet::from([77, 88]))
    );
}
