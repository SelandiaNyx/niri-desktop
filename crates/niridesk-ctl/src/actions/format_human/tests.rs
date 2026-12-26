//! Unit tests for `niridesk-ctl` human-readable formatters split under `format_human/`.
//!
//! - **Owns**: Focused tests covering `cast status`, `perf status`, `record status`,
//!   `localize_ack_message`, `localize_surface_name`, `localize_preset_name`, `error_code_zh`,
//!   all `DaemonResponse` and `DaemonEvent` variants, `format_monkey_report_human`, numeric
//!   extremes, UTF-8/CJK truncation, single-language purity, and ANSI/Bidi stripping.
//! - **Does NOT own**: End-to-end IPC dispatch tests (`crates/niridesk-ctl/src/tests/`).
//! - **Safety boundary**: Pure in-memory fixture structs; zero filesystem or daemon access.

use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, DockEdge, ErrorCode, MonkeyProbeReport, OsdPayload, PerfMode,
    RailStyle, ShellStateSnapshot, UiLocale,
};

use crate::monkey::{LatencySummary, MonkeySuiteReport, MonkeyThresholds, StageReport};

use super::events::{format_event_human, format_monkey_report_human};
use super::labels::{
    error_code_zh, localize_ack_message, localize_preset_name, localize_surface_name,
};
use super::response::format_response_human;
use super::status::{
    format_cast_status_human, format_perf_status_human, format_record_status_human,
};

const ALL_BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn sample_latency(p95_us: u64, p99_us: u64) -> LatencySummary {
    LatencySummary {
        count: 10,
        min_us: 100,
        mean_us: 500,
        p50_us: 400,
        p95_us,
        p99_us,
        max_us: p99_us.saturating_add(200),
    }
}

fn base_monkey_report() -> MonkeySuiteReport {
    MonkeySuiteReport {
        passed: false,
        seed: 0x0123_4567_89AB_CDEF,
        rounds: 3,
        daemon_pid_initial: 1000,
        daemon_pid_final: 1000,
        baseline_rss_kib: 10_000,
        final_rss_kib: 10_256,
        rss_delta_kib: 256,
        baseline_open_fds: 20,
        final_open_fds: 21,
        fd_delta: 1,
        total_operations: 120,
        total_duration_ms: 4500,
        overall_latency: sample_latency(2_500, 4_250),
        dbus_notifications_sent: 0,
        dbus_notifications_closed: 0,
        sni_tray_items_tested: 0,
        wayland_keyboard_gate_verified: true,
        dock_edges_exercised: Vec::new(),
        rail_styles_exercised: Vec::new(),
        locales_exercised: Vec::new(),
        presets_exercised: Vec::new(),
        corner_profiles_exercised: Vec::new(),
        malformed_ipc_probes_passed: 0,
        studio_card_probes_passed: 0,
        gtk_warnings: Vec::new(),
        thresholds: MonkeyThresholds::default(),
        stages: vec![
            StageReport {
                stage_number: 1,
                name: "Baseline".to_string(),
                passed: true,
                operations: 60,
                duration_ms: 2000,
                latency: sample_latency(1_500, 2_000),
                invariants_verified: Vec::new(),
                failures: Vec::new(),
            },
            StageReport {
                stage_number: 2,
                name: "Burst".to_string(),
                passed: false,
                operations: 60,
                duration_ms: 2500,
                latency: sample_latency(3_000, 4_250),
                invariants_verified: Vec::new(),
                failures: Vec::new(),
            },
        ],
        failures: vec!["stage 2 latency".to_string()],
    }
}

#[test]
fn cast_status_formats_idle_and_active_streams_single_language() {
    let cases = [
        (
            0,
            false,
            "屏幕共享：当前无活跃投屏流",
            "Screencast: no active streams",
        ),
        (
            2,
            false,
            "屏幕共享：2 路活跃（固定目标）",
            "Screencast: 2 active stream(s) (dynamic=false)",
        ),
        (
            1,
            true,
            "屏幕共享：1 路活跃（含动态目标会话）",
            "Screencast: 1 active stream(s) (dynamic=true)",
        ),
        (
            u32::MAX,
            true,
            "屏幕共享：4294967295 路活跃（含动态目标会话）",
            "Screencast: 4294967295 active stream(s) (dynamic=true)",
        ),
    ];

    for (count, dynamic, expected_zh, expected_en) in cases {
        let snap = ShellStateSnapshot {
            active_cast_count: count,
            active_cast_dynamic: dynamic,
            ..ShellStateSnapshot::default()
        };
        let zh = format_cast_status_human(&snap, UiLocale::ZhCn);
        let en = format_cast_status_human(&snap, UiLocale::EnUs);
        assert_eq!(zh, expected_zh);
        assert_eq!(en, expected_en);
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
    }
}

#[test]
fn perf_and_record_status_format_all_modes_in_both_locales() {
    for mode in PerfMode::ALL {
        for auto in [false, true] {
            let snap = ShellStateSnapshot {
                perf_mode: mode,
                perf_auto: auto,
                ..ShellStateSnapshot::default()
            };
            let zh = format_perf_status_human(&snap, UiLocale::ZhCn);
            let en = format_perf_status_human(&snap, UiLocale::EnUs);
            assert!(zh.contains(mode.label(UiLocale::ZhCn)));
            assert!(zh.contains(if auto { "开启" } else { "关闭" }));
            assert!(zh.contains(&mode.pipewire_quantum().to_string()));
            assert!(en.contains(mode.label(UiLocale::EnUs)));
            assert!(en.contains(&format!("auto={auto}")));
            assert!(en.contains(mode.ppd_profile()));
            assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
            assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
        }
    }

    for (active, exp_zh, exp_en) in [
        (false, "屏幕录制：未开启", "Screen recording: inactive"),
        (true, "屏幕录制：进行中", "Screen recording: active"),
    ] {
        let snap = ShellStateSnapshot {
            recording_active: active,
            ..ShellStateSnapshot::default()
        };
        let zh = format_record_status_human(&snap, UiLocale::ZhCn);
        let en = format_record_status_human(&snap, UiLocale::EnUs);
        assert_eq!(zh, exp_zh);
        assert_eq!(en, exp_en);
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
    }
}

#[test]
fn localize_ack_guards_mixed_language_and_maps_key_value_acks() {
    assert_eq!(
        localize_ack_message("已清空通知", UiLocale::EnUs),
        "Operation completed"
    );
    assert_eq!(
        localize_ack_message("  clipboard cleared  ", UiLocale::EnUs),
        "clipboard cleared"
    );
    assert_eq!(
        localize_ack_message("rail_style=unified_spine telemetry=true", UiLocale::ZhCn),
        "侧栏形态：经典连续侧栏（遥测：开启）"
    );
    assert_eq!(
        localize_ack_message("rail_style=unknown_style", UiLocale::ZhCn),
        "侧栏形态：多段悬浮岛"
    );
    assert_eq!(
        localize_ack_message("mode=gaming extra", UiLocale::ZhCn),
        "已切换至游戏模式"
    );
    assert_eq!(
        localize_ack_message("mode=none", UiLocale::ZhCn),
        "当前没有可恢复的场景快照"
    );
    assert_eq!(
        localize_ack_message("unexpected english ack", UiLocale::ZhCn),
        "操作已完成"
    );
}

#[test]
fn localize_ack_covers_every_static_and_prefix_branch_zh_purity() {
    let exact_cases = [
        ("clipboard cleared", "已清空剪贴板历史"),
        ("notifications cleared", "已清空全部通知"),
        ("wallpaper cycled", "已切换下一张壁纸"),
        ("wallpaper updated", "已应用新壁纸"),
        ("wallpaper display updated", "已重载壁纸显示参数"),
        ("session locked", "会话已锁定"),
        ("session lock dispatched", "会话已锁定"),
        ("ocr captured", "已启动选区屏幕识字"),
        ("ocr_dispatched", "已启动选区屏幕识字"),
        ("screen_record_toggled", "已切换硬件屏幕录制状态"),
        ("notification rules reloaded", "已重载通知过滤规则"),
        ("power timers reloaded", "已重载空闲电源计时器"),
        ("performance policy reloaded", "已重载性能与游戏策略"),
        ("dnd=true", "勿扰模式：已开启"),
        ("dnd=false", "勿扰模式：已关闭"),
        ("dnd=maybe", "勿扰模式：已关闭"),
        ("rail_edge=right", "侧栏停靠位置：右侧"),
        ("rail_edge=invalid", "侧栏停靠位置：左侧"),
        (
            "rail_style=floating_islands telemetry=false",
            "侧栏形态：多段悬浮岛（遥测：关闭）",
        ),
        ("rail_style=unified_spine", "侧栏形态：经典连续侧栏"),
        ("locale=zh_CN", "界面语言：简体中文"),
        ("locale=en_US", "已切换为英文界面"),
        ("locale=invalid", "界面语言：简体中文"),
        ("audio_overamp=true", "音量超幅上限：150%"),
        ("audio_overamp=false", "音量超幅上限：100%"),
        ("night_light=true 3500K", "护眼夜览：已开启"),
        ("night_light=false", "护眼夜览：已关闭"),
        ("dark=true", "主题明暗：深色"),
        ("dark=false", "主题明暗：浅色"),
        ("mode=focus", "已切换至专注模式"),
        ("mode=presentation", "已切换至演示模式"),
        ("mode=eco", "已切换至省电模式"),
        ("mode=undo", "已恢复先前桌面状态"),
        ("mode=custom_unknown", "桌面场景模式已更新"),
        ("recording_active=true", "屏幕录制：进行中"),
        ("recording_active=false", "屏幕录制：已停止"),
        ("volume=150%", "当前音量：150%"),
        ("volume=-1", "当前音量：-1"),
        ("volume=", "当前音量："),
        ("brightness=0%", "屏幕亮度：0%"),
        ("brightness=", "屏幕亮度："),
        ("muted=true", "音频静音：已开启"),
        ("muted=false", "音频静音：已取消"),
        ("mic_muted=true", "麦克风静音：已开启"),
        ("mic_muted=false", "麦克风静音：已取消"),
        ("theme=nord", "主题与外观配置已更新"),
        ("media=play_pause", "已发送媒体播放指令"),
        ("纯中文确认消息", "纯中文确认消息"),
    ];
    for (raw, expected) in exact_cases {
        let out = localize_ack_message(raw, UiLocale::ZhCn);
        assert_eq!(out, expected, "raw={raw:?}");
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &out).is_ok(),
            "zh_CN purity failed for raw={raw:?} -> {out:?}"
        );
    }
}

#[test]
fn empty_strings_and_whitespace_only_inputs_format_cleanly() {
    assert_eq!(localize_ack_message("", UiLocale::ZhCn), "");
    assert_eq!(localize_ack_message("", UiLocale::EnUs), "");
    assert_eq!(localize_ack_message("  \t\r\n  ", UiLocale::EnUs), "");
    assert_eq!(localize_ack_message("  \u{202E}  ", UiLocale::EnUs), "");
    assert_eq!(localize_ack_message("  \u{202E}  ", UiLocale::ZhCn), "");
    assert_eq!(localize_preset_name("", UiLocale::ZhCn), "自定义主题");
    assert_eq!(localize_preset_name("", UiLocale::EnUs), "");
    assert_eq!(localize_surface_name("", UiLocale::ZhCn), "桌面浮层");
    assert_eq!(localize_surface_name("", UiLocale::EnUs), "Shell Surface");

    let err_zh = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: String::new(),
        },
        UiLocale::ZhCn,
        Duration::ZERO,
    );
    let err_en = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: String::new(),
        },
        UiLocale::EnUs,
        Duration::ZERO,
    );
    assert_eq!(err_zh, "守护进程返回错误（代码=参数无效): ");
    assert_eq!(err_en, "Daemon error [InvalidArgument]: ");
    assert!(validate_single_language_copy(UiLocale::ZhCn, &err_zh).is_ok());
    assert!(validate_single_language_copy(UiLocale::EnUs, &err_en).is_ok());
}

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
            assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(), "{surf}");
            assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok(), "{surf}");
        }
    }

    let pong = DaemonResponse::Pong {
        pid: u32::MAX,
        protocol_version: u8::MAX,
        timestamp_ns: u64::MAX,
    };
    let pong_zh = format_response_human(&pong, UiLocale::ZhCn, Duration::from_micros(450));
    let pong_en = format_response_human(&pong, UiLocale::EnUs, Duration::from_micros(450));
    assert_eq!(pong_zh, "守护进程在线 PID=4294967295 协议=v255 响应=0.450ms");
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
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(), "{zh}");
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok(), "{en}");
    }

    for (code, expected_zh) in [
        (ErrorCode::InvalidArgument, "参数无效"),
        (ErrorCode::UnsupportedOperation, "不支持该操作"),
        (ErrorCode::SubsystemUnavailable, "子系统不可用"),
        (ErrorCode::InternalError, "内部错误"),
    ] {
        assert_eq!(error_code_zh(code), expected_zh);
        let zh = format_response_human(
            &DaemonResponse::Error {
                code,
                message: "已失败".to_string(),
            },
            UiLocale::ZhCn,
            Duration::ZERO,
        );
        assert_eq!(zh, format!("守护进程返回错误（代码={expected_zh}): 已失败"));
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
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(), "{zh}");
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok(), "{en}");
    }
}

#[test]
fn unicode_cjk_and_smp_truncation_respects_4096_char_cap() {
    let ascii = localize_ack_message(&"a".repeat(5000), UiLocale::EnUs);
    assert_eq!(ascii.chars().count(), 4096);
    assert_eq!(ascii.len(), 4096);

    let cjk = localize_ack_message(&"中".repeat(4100), UiLocale::ZhCn);
    assert_eq!(cjk.chars().count(), 4096);
    assert_eq!(cjk.len(), 4096 * 3);
    assert!(validate_single_language_copy(UiLocale::ZhCn, &cjk).is_ok());

    let smp = localize_preset_name(&"😀".repeat(4100), UiLocale::EnUs);
    assert_eq!(smp.chars().count(), 4096);
    assert_eq!(smp.len(), 4096 * 4);

    let boundary = format!("{}\r\nz", "a".repeat(4095));
    let out = localize_ack_message(&boundary, UiLocale::EnUs);
    assert_eq!(out.chars().count(), 4096);
    assert!(out.ends_with(' '));
}

#[test]
fn human_formatters_strip_ansi_controls_and_canonical_17_bidi_chars() {
    for ch in ALL_BIDI_17 {
        assert_eq!(
            localize_ack_message(&format!("ok{ch}done"), UiLocale::EnUs),
            "okdone",
            "ack leaked Bidi char U+{:04X}",
            ch as u32
        );
        assert_eq!(
            localize_preset_name(&format!("pre{ch}set"), UiLocale::EnUs),
            "preset",
            "preset leaked Bidi char U+{:04X}",
            ch as u32
        );
        let theme_ev = format_event_human(
            &DaemonEvent::ThemeReloaded {
                preset: format!("t{ch}id"),
                dark: true,
            },
            UiLocale::EnUs,
        );
        assert_eq!(
            theme_ev, "[theme] preset=tid mode=Dark",
            "ThemeReloaded leaked Bidi char U+{:04X}",
            ch as u32
        );
        let state_ev = format_event_human(
            &DaemonEvent::StateUpdated(Box::new(ShellStateSnapshot {
                daemon_pid: 1,
                active_theme_preset: format!("s{ch}id"),
                ..ShellStateSnapshot::default()
            })),
            UiLocale::EnUs,
        );
        assert!(
            state_ev.contains("theme=sid "),
            "StateUpdated leaked Bidi char U+{:04X}: {state_ev}",
            ch as u32
        );
        let snap_resp = format_response_human(
            &DaemonResponse::StateSnapshot(Box::new(ShellStateSnapshot {
                locale: UiLocale::EnUs,
                active_theme_preset: format!("p{ch}id"),
                ..ShellStateSnapshot::default()
            })),
            UiLocale::EnUs,
            Duration::ZERO,
        );
        assert!(
            snap_resp.contains("theme=pid("),
            "StateSnapshot leaked Bidi char U+{:04X}: {snap_resp}",
            ch as u32
        );
        let mut rep = base_monkey_report();
        rep.stages = vec![StageReport {
            stage_number: 1,
            name: format!("st{ch}g"),
            passed: true,
            operations: 1,
            duration_ms: 1,
            latency: sample_latency(0, 0),
            invariants_verified: Vec::new(),
            failures: Vec::new(),
        }];
        let monkey_out = format_monkey_report_human(&rep, UiLocale::EnUs);
        assert!(
            monkey_out.contains("[Stage 1] stg — 1 ops"),
            "Monkey stage leaked Bidi char U+{:04X}: {monkey_out}",
            ch as u32
        );
    }

    // ANSI CSI (7-bit & 8-bit), OSC (BEL & ST & 8-bit), DEL, NUL, and control-whitespace collapse.
    assert_eq!(
        localize_ack_message("line1\r\n\t\u{0085}line2", UiLocale::EnUs),
        "line1 line2"
    );
    // Non-whitespace control (\x1b) resets prev_ctrl_ws so flanking \r and \n each emit a space.
    assert_eq!(
        localize_ack_message("a\r\x1b\nb", UiLocale::EnUs),
        "a  b"
    );
    assert_eq!(
        localize_ack_message("line1\r\n\x1b[31mline2", UiLocale::EnUs),
        "line1 [31mline2"
    );
    assert_eq!(
        localize_ack_message("x\x1b]0;title\x07y\x1b]1;st\x1b\\z\u{009B}31m\u{009D}\0\x7f", UiLocale::EnUs),
        "x]0;titley]1;st\\z31m"
    );
    assert_eq!(
        localize_preset_name("custom\u{202E}\n\x07id", UiLocale::EnUs),
        "custom id"
    );
    let err_en = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InternalError,
            message: "bad\r\n\u{202E}msg\x1b[2J".to_string(),
        },
        UiLocale::EnUs,
        Duration::ZERO,
    );
    assert_eq!(err_en, "Daemon error [InternalError]: bad msg[2J");
    let err_zh = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InternalError,
            message: "已\u{202E}失败\x07".to_string(),
        },
        UiLocale::ZhCn,
        Duration::ZERO,
    );
    assert_eq!(err_zh, "守护进程返回错误（代码=内部错误): 已失败");
}
