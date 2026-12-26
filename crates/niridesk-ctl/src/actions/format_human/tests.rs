//! Unit tests for `niridesk-ctl` human-readable formatters split under `format_human/`.
//!
//! - **Owns**: Focused tests covering `cast status` branches, `localize_ack_message` copy guards,
//!   and `format_monkey_report_human` multi-stage formatting.
//! - **Does NOT own**: End-to-end IPC dispatch tests (`crates/niridesk-ctl/src/tests/`).
//! - **Safety boundary**: Pure in-memory fixture structs; zero filesystem or daemon access.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{ShellStateSnapshot, UiLocale};

use crate::monkey::{LatencySummary, MonkeySuiteReport, MonkeyThresholds, StageReport};

use super::events::format_monkey_report_human;
use super::labels::localize_ack_message;
use super::status::format_cast_status_human;

fn sample_latency(p95_us: u64, p99_us: u64) -> LatencySummary {
    LatencySummary {
        count: 10,
        min_us: 100,
        mean_us: 500,
        p50_us: 400,
        p95_us,
        p99_us,
        max_us: p99_us + 200,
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
fn monkey_report_formats_summary_and_stages_in_both_locales() {
    let report = MonkeySuiteReport {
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
    };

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
fn human_formatters_strip_ansi_controls_and_canonical_17_bidi_chars() {
    use super::labels::localize_preset_name;
    use super::response::format_response_human;
    use niridesk_ipc::{DaemonResponse, ErrorCode};
    use std::time::Duration;

    let all_bidi = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    for ch in all_bidi {
        let ack = localize_ack_message(&format!("ok{ch}done"), UiLocale::EnUs);
        assert_eq!(ack, "okdone", "Bidi char U+{:04X} leaked", ch as u32);
    }
    assert_eq!(
        localize_ack_message("line1\r\n\x1b[31mline2", UiLocale::EnUs),
        "line1 [31mline2"
    );
    assert_eq!(
        localize_preset_name("custom\u{202E}\n\x07id", UiLocale::EnUs),
        "custom id"
    );
    let err_out = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InternalError,
            message: "bad\r\n\u{202E}msg\x1b[2J".to_string(),
        },
        UiLocale::EnUs,
        Duration::ZERO,
    );
    assert_eq!(err_out, "Daemon error [InternalError]: bad msg[2J");
}
