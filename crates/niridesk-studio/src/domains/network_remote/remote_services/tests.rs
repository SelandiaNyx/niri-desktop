//! Unit tests for pure copy, badge/subtitle mapping, and Bidi-safe error sanitization in
//! `network_remote::remote_services`.
//!
//! - **Owns**: Headless assertions covering single-language copy purity, Unicode Bidi/control
//!   sanitization, graceful `Not installed` / `Checking…` badge states, and sanitized error toasts.
//! - **Does NOT own**: GTK display-server tests or live `pkexec`/systemd invocations.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{RemoteSecurityReport, RemoteServiceKind, SystemOpsError};

use crate::domains::BadgeKind;

use super::copy::{
    format_portal_restart_error, format_remote_toggle_error, portal_badge_state,
    remote_service_confirm_copy, remote_service_toggled_toast, remote_service_tooltip,
    sanitize_error_or_unknown, sanitize_remote_error, ssh_badge_state, ssh_subtitle,
    tailscale_badge_state, tailscale_subtitle,
};

fn sample_report(
    sshd_active: bool,
    ssh_agent_socket_present: bool,
    tailscale_installed: bool,
    tailscale_active: bool,
) -> RemoteSecurityReport {
    RemoteSecurityReport {
        sshd_active,
        ssh_agent_socket_present,
        tailscale_installed,
        tailscale_active,
        ..RemoteSecurityReport::default()
    }
}

#[test]
fn sanitize_remote_error_strips_bidi_controls_collapses_ws_and_truncates() {
    let raw = " \u{202E}bad\r\n\tservice\u{0007}\u{2066}status\u{200F}\u{061C}  failed  ";
    let clean = sanitize_remote_error(raw, 64);
    assert_eq!(clean, "bad servicestatus failed");
    for forbidden in [
        '\u{202A}', '\u{202E}', '\u{2066}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
        '\u{0007}', '\r', '\n', '\t',
    ] {
        assert!(!clean.contains(forbidden));
    }
    assert_eq!(sanitize_remote_error("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_remote_error("abcdefg", 7), "abcdefg");
    assert_eq!(sanitize_remote_error("abcdefgh", 7), "abcdef…");
    assert_eq!(sanitize_remote_error("abcdef g", 7), "abcdef…");
    assert_eq!(sanitize_remote_error("abc", 0), "");
    assert_eq!(sanitize_remote_error("\u{202E}\n\t ", 16), "");
}

#[test]
fn badge_states_and_subtitles_cover_checking_missing_active_agent_only_and_standby() {
    let rep_active = sample_report(true, true, true, true);
    let rep_agent = sample_report(false, true, false, false);
    let rep_idle = sample_report(false, false, true, false);

    assert_eq!(
        ssh_badge_state(&rep_idle, None, UiLocale::EnUs),
        (BadgeKind::Neutral, "Checking…")
    );
    assert_eq!(
        ssh_badge_state(&rep_idle, Some(false), UiLocale::EnUs),
        (BadgeKind::Warn, "Not installed")
    );
    assert_eq!(
        ssh_badge_state(&rep_active, Some(true), UiLocale::ZhCn),
        (BadgeKind::Ok, "运行中")
    );
    assert_eq!(
        ssh_badge_state(&rep_agent, Some(true), UiLocale::EnUs),
        (BadgeKind::Neutral, "Agent Only")
    );
    assert_eq!(
        ssh_badge_state(&rep_idle, Some(true), UiLocale::ZhCn),
        (BadgeKind::Neutral, "待机")
    );

    assert_eq!(
        tailscale_badge_state(&rep_active, UiLocale::EnUs),
        (BadgeKind::Ok, "Active")
    );
    assert_eq!(
        tailscale_badge_state(&rep_agent, UiLocale::ZhCn),
        (BadgeKind::Warn, "未安装")
    );
    assert_eq!(
        tailscale_badge_state(&rep_idle, UiLocale::EnUs),
        (BadgeKind::Neutral, "Standby")
    );

    assert_eq!(
        portal_badge_state(None, UiLocale::EnUs),
        (BadgeKind::Neutral, "Checking…")
    );
    assert_eq!(
        portal_badge_state(Some(false), UiLocale::ZhCn),
        (BadgeKind::Warn, "未激活")
    );
    assert_eq!(
        portal_badge_state(Some(true), UiLocale::EnUs),
        (BadgeKind::Ok, "Active")
    );

    assert!(ssh_subtitle(&rep_idle, Some(false), UiLocale::EnUs).contains("openssh"));
    assert!(ssh_subtitle(&rep_active, Some(true), UiLocale::ZhCn).contains("运行中"));
    assert!(tailscale_subtitle(&rep_agent, UiLocale::EnUs).contains("Not Installed"));
    assert!(tailscale_subtitle(&rep_active, UiLocale::ZhCn).contains("已在线"));
}

#[test]
fn remote_service_copy_and_toasts_pass_single_language_audit() {
    for (ipc_loc, des_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        for svc in RemoteServiceKind::ALL {
            for enable in [true, false] {
                assert_eq!(
                    validate_single_language_copy(
                        des_loc,
                        remote_service_tooltip(svc, enable, ipc_loc)
                    ),
                    Ok(())
                );
                let (h, b, a) = remote_service_confirm_copy(svc, enable, ipc_loc);
                for s in [h, b, a] {
                    assert_eq!(validate_single_language_copy(des_loc, s), Ok(()));
                }
                assert_eq!(
                    validate_single_language_copy(
                        des_loc,
                        remote_service_toggled_toast(svc, enable, ipc_loc)
                    ),
                    Ok(())
                );
            }
        }
    }
}

#[test]
fn error_formatters_sanitize_embedded_bidi_and_control_sequences() {
    let err = SystemOpsError::CommandFailed("systemctl: unit\u{202E}\n\x1b[31mfailed\x1b[0m".into());
    let toggle_zh = format_remote_toggle_error(&err, UiLocale::ZhCn);
    let portal_en = format_portal_restart_error(&err, UiLocale::EnUs);

    assert!(toggle_zh.starts_with("切换远程服务失败："));
    assert!(portal_en.starts_with("Failed restarting desktop portal: "));
    for msg in [toggle_zh, portal_en] {
        assert!(!msg.contains('\u{202E}'));
        assert!(!msg.contains('\n'));
        assert!(!msg.contains('\x1b'));
    }

    assert_eq!(sanitize_error_or_unknown(" \u{202E}\n\t ", UiLocale::ZhCn), "未知错误");
    assert_eq!(
        sanitize_error_or_unknown("\t\u{0007}\u{2066}", UiLocale::EnUs),
        "unknown error"
    );
}
