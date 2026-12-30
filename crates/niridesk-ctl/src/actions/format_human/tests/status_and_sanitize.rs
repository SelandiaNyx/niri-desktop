//! Unit tests for `cast`/`perf`/`record` status formatting, `localize_ack_message`,
//! empty-input handling, 4096-char Unicode/CJK/SMP truncation, and ANSI/Bidi stripping.

use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, ErrorCode, PerfMode, ShellStateSnapshot, UiLocale,
};

use crate::monkey::StageReport;

use super::super::events::{format_event_human, format_monkey_report_human};
use super::super::labels::{localize_ack_message, localize_preset_name, localize_surface_name};
use super::super::response::format_response_human;
use super::super::status::{
    format_cast_status_human, format_perf_status_human, format_record_status_human,
};
use super::{base_monkey_report, sample_latency};

const ALL_BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn audio_queue_is_not_a_mute_confirmation_and_failures_are_localized() {
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        let brightness = localize_ack_message("brightness_change_queued", locale);
        assert!(brightness.contains("待确认") || brightness.contains("pending"));
        let queued = localize_ack_message("audio_change_queued", locale);
        assert!(queued.contains("待确认") || queued.contains("pending"));
        assert!(!queued.contains("已静音") && !queued.contains("muted"));
        for code in [
            "audio_no_input",
            "audio_no_output",
            "audio_read_only",
            "audio_target_changed",
            "audio_unavailable",
            "brightness_choose_target",
            "brightness_target_changed",
            "brightness_busy",
            "brightness_unavailable",
        ] {
            let text = format_response_human(
                &DaemonResponse::Error {
                    code: ErrorCode::SubsystemUnavailable,
                    message: code.into(),
                },
                locale,
                Duration::ZERO,
            );
            assert!(!text.contains(code));
            assert!(validate_single_language_copy(locale, &text).is_ok());
        }
    }
}

#[test]
fn cast_status_formats_idle_and_active_streams_single_language() {
    let cases = [
        (
            0,
            false,
            "未收到活跃共享报告，无法据此确认共享已结束。",
            "No active streams reported. This does not confirm that sharing has ended.",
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
fn cast_receipts_do_not_echo_connectors_or_claim_remote_input_revocation() {
    for loc in UiLocale::ALL {
        for receipt in [
            "cast_monitor=PrivateDisplay",
            "cast_window=123",
            "cast_target=cleared",
            "cast_stopped_session=4",
            "cast_stopped_all=0",
            "cast_stopped_all=3",
        ] {
            let text = localize_ack_message(receipt, loc);
            assert!(!text.contains("PrivateDisplay") && !text.contains("cast_"));
            assert!(!text.contains("remote access") && !text.contains("远程控制"));
            assert_eq!(niridesk_design::contains_cjk(&text), loc == UiLocale::ZhCn);
        }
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
            assert!(!zh.contains("PipeWire") && !en.contains("quantum"));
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
        ("screen_record_toggled", "已切换屏幕录制状态"),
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
    assert_eq!(err_zh, "参数无效");
    assert_eq!(err_en, "Invalid argument");
    assert!(validate_single_language_copy(UiLocale::ZhCn, &err_zh).is_ok());
    assert!(validate_single_language_copy(UiLocale::EnUs, &err_en).is_ok());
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
    assert_eq!(localize_ack_message("a\r\x1b\nb", UiLocale::EnUs), "a  b");
    assert_eq!(
        localize_ack_message("line1\r\n\x1b[31mline2", UiLocale::EnUs),
        "line1 [31mline2"
    );
    assert_eq!(
        localize_ack_message(
            "x\x1b]0;title\x07y\x1b]1;st\x1b\\z\u{009B}31m\u{009D}\0\x7f",
            UiLocale::EnUs
        ),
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
    assert_eq!(err_en, "Internal error. bad msg[2J");
    let err_zh = format_response_human(
        &DaemonResponse::Error {
            code: ErrorCode::InternalError,
            message: "已\u{202E}失败\x07".to_string(),
        },
        UiLocale::ZhCn,
        Duration::ZERO,
    );
    assert_eq!(err_zh, "内部错误。已失败");
}

#[test]
fn wallpaper_submission_distinguishes_acceptance_rejection_and_lost_reply() {
    for (raw, zh, en) in [
        (
            "wallpaper_accepted",
            "已接收壁纸选择",
            "Wallpaper selection accepted",
        ),
        (
            "wallpaper_rejected",
            "无法载入所选壁纸",
            "Could not load the selected wallpaper",
        ),
        (
            "wallpaper_unconfirmed",
            "无法确认壁纸是否切换",
            "Could not confirm the wallpaper change",
        ),
    ] {
        assert_eq!(localize_ack_message(raw, UiLocale::ZhCn), zh);
        assert_eq!(localize_ack_message(raw, UiLocale::EnUs), en);
    }
}

#[test]
fn human_recording_results_never_show_internal_reply_codes() {
    for loc in UiLocale::ALL {
        for ack in ["screen_record_toggled", "recording_cancel_requested"] {
            let text = localize_ack_message(ack, loc);
            assert_ne!(text, ack);
            assert!(validate_single_language_copy(loc, &text).is_ok());
        }
        for raw in [
            "recording_busy",
            "recording_cancelled",
            "recording_unconfirmed",
            "recording_changed",
            "recording_settings",
            "recording_not_saved",
            "recording_start_failed",
        ] {
            let text =
                super::super::labels::daemon_failure(ErrorCode::SubsystemUnavailable, raw, loc);
            assert!(!text.contains(raw));
            assert_ne!(
                text,
                super::super::labels::error_code(ErrorCode::SubsystemUnavailable, loc)
            );
            assert!(validate_single_language_copy(loc, &text).is_ok());
        }
    }
}
