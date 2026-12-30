//! Unit tests for `format_monkey_report_human`, `format_response_human`, `StateSnapshot`
//! embedded-locale precedence, and `format_event_human` variants in `niridesk-ctl`.

use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, DockEdge, ErrorCode, MonkeyProbeReport, OsdPayload, PerfMode,
    RailStyle, ShellStateSnapshot, UiLocale,
};

use crate::monkey::StageReport;

use super::super::events::{format_event_human, format_monkey_report_human};
use super::super::labels::error_code;
use super::super::response::format_response_human;
use super::{base_monkey_report, sample_latency};

#[test]
fn monkey_report_formats_summary_and_stages_in_both_locales() {
    let report = base_monkey_report();

    let zh = format_monkey_report_human(&report, UiLocale::ZhCn);
    assert_eq!(
        zh,
        "压力测试结果：失败（轮次=3，总操作=120，95%分位=2.50ms，99%分位=4.25ms，内存增量=256KiB，FD=+1）\n  阶段 1：60 次操作，99%分位=2.00ms（通过）\n  阶段 2：60 次操作，99%分位=4.25ms（失败）"
    );
    assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());

    let en = format_monkey_report_human(&report, UiLocale::EnUs);
    assert_eq!(
        en,
        "Monkey Suite FAILED: seed=0x0123456789ABCDEF rounds=3 total_ops=120 p95=2.50ms p99=4.25ms rss_delta=256KiB fd_delta=+1\n  [Stage 1] Baseline — 60 ops, p99=2.00ms (ok)\n  [Stage 2] Burst — 60 ops, p99=4.25ms (FAIL)"
    );
    assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
}

#[test]
fn monkey_report_handles_zero_negative_and_extreme_numeric_fields() {
    let mut neg = base_monkey_report();
    neg.passed = true;
    neg.seed = 0;
    neg.rounds = 0;
    neg.total_operations = 0;
    neg.rss_delta_kib = i64::MIN;
    neg.fd_delta = i64::MIN;
    neg.overall_latency = sample_latency(0, 0);
    neg.stages.clear();

    let zh_neg = format_monkey_report_human(&neg, UiLocale::ZhCn);
    assert_eq!(
        zh_neg,
        "压力测试结果：通过（轮次=0，总操作=0，95%分位=0.00ms，99%分位=0.00ms，内存增量=-9223372036854775808KiB，FD=-9223372036854775808）"
    );
    assert!(validate_single_language_copy(UiLocale::ZhCn, &zh_neg).is_ok());
    let en_neg = format_monkey_report_human(&neg, UiLocale::EnUs);
    assert_eq!(
        en_neg,
        "Monkey Suite PASSED: seed=0x0000000000000000 rounds=0 total_ops=0 p95=0.00ms p99=0.00ms rss_delta=-9223372036854775808KiB fd_delta=-9223372036854775808"
    );
    assert!(validate_single_language_copy(UiLocale::EnUs, &en_neg).is_ok());

    let mut max_rep = base_monkey_report();
    max_rep.passed = true;
    max_rep.seed = u64::MAX;
    max_rep.rounds = u32::MAX;
    max_rep.total_operations = usize::MAX;
    max_rep.rss_delta_kib = i64::MAX;
    max_rep.fd_delta = i64::MAX;
    max_rep.overall_latency = sample_latency(u64::MAX, u64::MAX);
    max_rep.stages = vec![StageReport {
        stage_number: u8::MAX,
        name: String::new(),
        passed: true,
        operations: usize::MAX,
        duration_ms: u64::MAX,
        latency: sample_latency(u64::MAX, u64::MAX),
        invariants_verified: Vec::new(),
        failures: Vec::new(),
    }];

    let zh_max = format_monkey_report_human(&max_rep, UiLocale::ZhCn);
    assert!(zh_max.contains(&format!("轮次={}", u32::MAX)));
    assert!(zh_max.contains(&format!("总操作={}", usize::MAX)));
    assert!(zh_max.contains(&format!("内存增量={}KiB", i64::MAX)));
    assert!(zh_max.contains(&format!("FD=+{}", i64::MAX)));
    assert!(zh_max.contains("阶段 255："));
    assert!(validate_single_language_copy(UiLocale::ZhCn, &zh_max).is_ok());

    let en_max = format_monkey_report_human(&max_rep, UiLocale::EnUs);
    assert!(en_max.contains("seed=0xFFFFFFFFFFFFFFFF"));
    assert!(en_max.contains(&format!("rss_delta={}KiB", i64::MAX)));
    assert!(en_max.contains(&format!("fd_delta=+{}", i64::MAX)));
    assert!(en_max.contains("[Stage 255]  — "));
    assert!(validate_single_language_copy(UiLocale::EnUs, &en_max).is_ok());

    max_rep.rss_delta_kib = 0;
    max_rep.fd_delta = 0;
    let zh_zero = format_monkey_report_human(&max_rep, UiLocale::ZhCn);
    assert!(zh_zero.contains("内存增量=0KiB，FD=+0）"));
}

#[test]
fn response_variants_and_extremes_follow_single_language_rules() {
    let all_surfaces = [
        "niridesk-omniray",
        "niridesk-ai",
        "niridesk-studio",
        "niridesk-notifications",
        "niridesk-deck",
        "niridesk-island",
        "niridesk-power",
        "niridesk-osd",
        "niridesk-toast",
        "niridesk-rail",
        "niridesk-rail-apps",
        "niridesk-rail-center",
        "niridesk-rail-telemetry",
        "niridesk-rail-end",
        "niridesk-polkit",
        "niridesk-passkey",
        "niridesk-wallpaper",
        "unknown-surface",
    ];
    for surf in all_surfaces {
        for visible in [true, false] {
            let resp = DaemonResponse::SurfaceState {
                surface: surf.to_string(),
                visible,
            };
            let zh = format_response_human(&resp, UiLocale::ZhCn, Duration::ZERO);
            let en = format_response_human(&resp, UiLocale::EnUs, Duration::ZERO);
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
                "{surf}"
            );
            assert!(
                validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
                "{surf}"
            );
        }
    }

    let pong = DaemonResponse::Pong {
        pid: u32::MAX,
        protocol_version: u8::MAX,
        timestamp_ns: u64::MAX,
    };
    let pong_zh = format_response_human(&pong, UiLocale::ZhCn, Duration::from_micros(450));
    let pong_en = format_response_human(&pong, UiLocale::EnUs, Duration::from_micros(450));
    assert_eq!(
        pong_zh,
        "守护进程在线 PID=4294967295 协议=v255 响应=0.450ms"
    );
    assert_eq!(
        pong_en,
        "Daemon online: PID=4294967295 protocol=v255 rtt=0.450ms"
    );
    assert!(validate_single_language_copy(UiLocale::ZhCn, &pong_zh).is_ok());
    assert!(validate_single_language_copy(UiLocale::EnUs, &pong_en).is_ok());
    assert!(
        format_response_human(&pong, UiLocale::EnUs, Duration::MAX).contains("ms"),
        "Duration::MAX must format cleanly without panic"
    );

    let misc_responses = [
        DaemonResponse::Ack {
            message: "notifications cleared".to_string(),
        },
        DaemonResponse::PerfState {
            mode: PerfMode::Gaming,
            auto_enabled: true,
        },
        DaemonResponse::IdleState { inhibited: true },
        DaemonResponse::IdleState { inhibited: false },
        DaemonResponse::BarState { visible: true },
        DaemonResponse::BarState { visible: false },
        DaemonResponse::MonkeyReport(MonkeyProbeReport {
            ok: false,
            rss_kib: u64::MAX,
            open_fds: u32::MAX,
            mapped_surfaces: vec!["niridesk-rail".to_string()],
            widget_count: u32::MAX,
            last_dispatch_latency_us: u64::MAX,
            dropped_frames: u64::MAX,
            warnings: vec!["w1".to_string(), "w2".to_string()],
        }),
        DaemonResponse::Subscribed,
    ];
    for resp in &misc_responses {
        let zh = format_response_human(resp, UiLocale::ZhCn, Duration::ZERO);
        let en = format_response_human(resp, UiLocale::EnUs, Duration::ZERO);
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
            "{zh}"
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
            "{en}"
        );
    }

    for (code, expected_zh) in [
        (ErrorCode::InvalidArgument, "参数无效"),
        (ErrorCode::UnsupportedOperation, "不支持该操作"),
        (ErrorCode::SubsystemUnavailable, "子系统不可用"),
        (ErrorCode::InternalError, "内部错误"),
    ] {
        assert_eq!(error_code(code, UiLocale::ZhCn), expected_zh);
        let zh = format_response_human(
            &DaemonResponse::Error {
                code,
                message: "已失败".to_string(),
            },
            UiLocale::ZhCn,
            Duration::ZERO,
        );
        assert_eq!(zh, format!("{expected_zh}。已失败"));
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
    }
}

#[test]
fn state_snapshot_honors_embedded_locale_over_caller_locale() {
    let zh_snap = ShellStateSnapshot {
        daemon_pid: u32::MAX,
        uptime_ms: u64::MAX,
        rail_visible: false,
        rail_edge: DockEdge::Bottom,
        open_surfaces: vec!["niridesk-studio".to_string(), "niridesk-ai".to_string()],
        perf_mode: PerfMode::Eco,
        audio_volume_percent: u16::MAX,
        audio_muted: true,
        brightness_percent: u8::MAX,
        active_theme_preset: "niridesk_architectural".to_string(),
        dark_mode: false,
        locale: UiLocale::ZhCn,
        dnd_enabled: true,
        unread_notifications: u32::MAX,
        recording_active: true,
        tray_item_count: u32::MAX,
        running_window_count: u32::MAX,
        rail_style: RailStyle::UnifiedSpine,
        ..ShellStateSnapshot::default()
    };
    let zh_out = format_response_human(
        &DaemonResponse::StateSnapshot(Box::new(zh_snap)),
        UiLocale::EnUs,
        Duration::ZERO,
    );
    assert!(zh_out.starts_with("NiriDesk 守护进程 PID=4294967295 运行=18446744073709551615ms "));
    assert!(zh_out.contains("主题=建筑蓝图（浅色）"));
    assert!(zh_out.contains("音量=65535%（静音）"));
    assert!(zh_out.contains("亮度=未知 "));
    assert!(zh_out.contains("活跃浮层=Studio、AI 侧栏"));
    assert!(validate_single_language_copy(UiLocale::ZhCn, &zh_out).is_ok());

    let en_snap = ShellStateSnapshot {
        locale: UiLocale::EnUs,
        active_theme_preset: "niridesk_architectural".to_string(),
        dark_mode: true,
        open_surfaces: Vec::new(),
        ..ShellStateSnapshot::default()
    };
    let en_out = format_response_human(
        &DaemonResponse::StateSnapshot(Box::new(en_snap)),
        UiLocale::ZhCn,
        Duration::ZERO,
    );
    assert!(en_out.contains("locale=en_US theme=NiriDesk Architectural(Dark)"));
    assert!(en_out.contains("surfaces=[]"));
    assert!(en_out.contains("bright=unknown "));
    assert!(validate_single_language_copy(UiLocale::EnUs, &en_out).is_ok());
}

#[test]
fn format_event_human_covers_all_variants_in_both_locales() {
    let events = [
        DaemonEvent::SurfaceVisibilityChanged {
            surface: "niridesk-polkit".to_string(),
            visible: true,
        },
        DaemonEvent::SurfaceVisibilityChanged {
            surface: "unknown-layer".to_string(),
            visible: false,
        },
        DaemonEvent::StateUpdated(Box::new(ShellStateSnapshot {
            daemon_pid: 42,
            rail_edge: DockEdge::Right,
            active_theme_preset: "niridesk_architectural".to_string(),
            perf_mode: PerfMode::Performance,
            tray_item_count: 3,
            running_window_count: 7,
            ..ShellStateSnapshot::default()
        })),
        DaemonEvent::ThemeReloaded {
            preset: "niridesk_architectural".to_string(),
            dark: true,
        },
        DaemonEvent::ThemeReloaded {
            preset: "custom_unknown".to_string(),
            dark: false,
        },
        DaemonEvent::PerfModeChanged {
            mode: PerfMode::Gaming,
            auto_enabled: false,
        },
        DaemonEvent::IdleInhibitChanged { inhibited: true },
        DaemonEvent::NotificationAdded {
            id: u32::MAX,
            app_name: "app".to_string(),
            summary: "summary".to_string(),
            urgency: u8::MAX,
        },
        DaemonEvent::ClipboardUpdated {
            entry_id: i64::MIN,
            mime_type: "text/plain".to_string(),
            preview: "secret".to_string(),
        },
        DaemonEvent::OsdTriggered(OsdPayload::IdleInhibit { active: true }),
    ];
    for ev in &events {
        let zh = format_event_human(ev, UiLocale::ZhCn);
        let en = format_event_human(ev, UiLocale::EnUs);
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
            "{zh}"
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
            "{en}"
        );
    }
}
