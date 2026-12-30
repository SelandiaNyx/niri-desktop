//! Exercise the error actually printed by main, including the human-readable
//! diagnostic for JSON requests. No real socket or system operation is used.

use super::{CtlError, DaemonResponse, Duration, OutputFormat, UiLocale, handle_daemon_response};
use niridesk_ipc::ErrorCode;

fn reported(message: &str, locale: UiLocale, format: OutputFormat) -> String {
    let code = ErrorCode::SubsystemUnavailable;
    let reply = DaemonResponse::Error {
        code,
        message: message.into(),
    };
    let error = handle_daemon_response(&reply, format, locale, Duration::ZERO).unwrap_err();
    assert!(matches!(error, CtlError::Daemon {code:c,..} if c==code));
    error.to_string()
}

#[test]
fn rejected_requests_reach_stderr_in_the_selected_language() {
    for format in [OutputFormat::Human, OutputFormat::Json] {
        for (raw, zh, en) in [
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
            ("audio_no_input", "没有默认麦克风", "No default microphone"),
            (
                "brightness_busy",
                "亮度调节忙，请稍后重试",
                "Display busy. Try again shortly.",
            ),
        ] {
            assert_eq!(reported(raw, UiLocale::ZhCn, format), zh);
            assert_eq!(reported(raw, UiLocale::EnUs, format), en);
        }
    }
}

#[test]
fn unknown_and_mismatched_errors_never_use_the_ack_fallback() {
    for (locale, foreign, summary) in [
        (UiLocale::ZhCn, "unknown failure", "子系统不可用"),
        (UiLocale::EnUs, "未知错误", "Service unavailable"),
    ] {
        for raw in [
            "",
            foreign,
            "wallpaper_accepted",
            "cast_target=cleared",
            "\x1b\u{202e}",
        ] {
            assert_eq!(reported(raw, locale, OutputFormat::Human), summary);
        }
    }
}
