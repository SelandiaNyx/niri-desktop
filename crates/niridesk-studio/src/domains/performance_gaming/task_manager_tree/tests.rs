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
