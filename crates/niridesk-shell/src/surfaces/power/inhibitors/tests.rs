//! Focused unit tests for `surfaces::power::inhibitors` edge cases and facade constants.
//!
//! Responsibilities:
//! - Verifies uptime parsing/formatting edge boundaries, JSON/plain inhibitor sanitization,
//!   banner `comm` fallback and 3-item capping, multi-step countdown fractions, and subprocess
//!   path/empty-dir guardrails.
//! - Exercises every re-exported constant and helper on the `inhibitors` facade so refactors
//!   cannot silently drift.
//!
//! Explicit non-responsibilities / isolation:
//! - Complementary to `surfaces::power::tests`, which covers widget/hotkey integration and temp-dir
//!   subprocess execution.
//! - Zero GTK/GLib dependencies, zero filesystem mutations, and zero environment mutations.

use std::path::Path;
use std::time::Duration;

use niridesk_ipc::UiLocale;

use super::{
    CountdownState, CountdownTick, EFI_FIRMWARE_PATH, INHIBITOR_MAX_BYTES, INHIBITOR_TIMEOUT,
    PROC_UPTIME_PATH, PowerInhibitor, SYSTEM_BIN_DIRS, UEFI_REBOOT_TIMEOUT,
    fetch_inhibitors_bounded_from, format_inhibitor_banner, format_uptime_localized,
    has_efi_firmware_at, parse_inhibitors_output, parse_proc_uptime_secs, resolve_system_bin,
    run_bounded_command, trigger_uefi_firmware_reboot_from,
};

#[test]
fn facade_constants_stay_within_safe_bounds() {
    assert_eq!(PROC_UPTIME_PATH, "/proc/uptime");
    assert_eq!(EFI_FIRMWARE_PATH, "/sys/firmware/efi");
    assert!(INHIBITOR_TIMEOUT >= Duration::from_millis(500));
    assert!(INHIBITOR_TIMEOUT <= Duration::from_secs(5));
    assert!(UEFI_REBOOT_TIMEOUT >= INHIBITOR_TIMEOUT);
    assert_eq!(INHIBITOR_MAX_BYTES, 32 * 1024);
    assert_eq!(SYSTEM_BIN_DIRS, ["/usr/bin", "/bin", "/usr/local/bin"]);
}

#[test]
fn parse_proc_uptime_handles_leading_whitespace_tabs_and_invalid_signs() {
    assert_eq!(parse_proc_uptime_secs("   00042.00\t123.45\n"), Some(42));
    assert_eq!(parse_proc_uptime_secs("\t0.0 0.0"), Some(0));
    assert_eq!(parse_proc_uptime_secs(".5 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("+10.0 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("10.2.3 1.0"), None);
}

#[test]
fn format_uptime_localized_exact_unit_boundaries() {
    assert_eq!(format_uptime_localized(59, UiLocale::ZhCn), "已运行 不足 1 分");
    assert_eq!(format_uptime_localized(59, UiLocale::EnUs), "Up <1m");
    assert_eq!(format_uptime_localized(60, UiLocale::ZhCn), "已运行 1分");
    assert_eq!(format_uptime_localized(60, UiLocale::EnUs), "Up 1m");
    assert_eq!(format_uptime_localized(3_599, UiLocale::ZhCn), "已运行 59分");
    assert_eq!(format_uptime_localized(3_599, UiLocale::EnUs), "Up 59m");
    assert_eq!(format_uptime_localized(3_600, UiLocale::ZhCn), "已运行 1时 00分");
    assert_eq!(format_uptime_localized(3_600, UiLocale::EnUs), "Up 1h 00m");
    assert_eq!(format_uptime_localized(86_399, UiLocale::ZhCn), "已运行 23时 59分");
    assert_eq!(format_uptime_localized(86_399, UiLocale::EnUs), "Up 23h 59m");
    assert_eq!(
        format_uptime_localized(86_400, UiLocale::ZhCn),
        "已运行 1天 00时 00分"
    );
    assert_eq!(format_uptime_localized(86_400, UiLocale::EnUs), "Up 1d 00h 00m");
}

#[test]
fn parse_inhibitors_json_trims_fields_defaults_missing_and_keeps_block_weak() {
    let raw = r#"  [
        {"who":"  rsync  ","comm":" rsync ","what":"sleep","mode":"block-weak"},
        {"who":"net","comm":"nm","what":"sleep","why":"pause","mode":"delay"},
        {"who":"player","comm":"mpv","what":"idle","why":"video","mode":"block"}
    ]  "#;
    let got = parse_inhibitors_output(raw);
    assert_eq!(
        got,
        vec![PowerInhibitor {
            who: "rsync".to_string(),
            comm: "rsync".to_string(),
            what: "sleep".to_string(),
            why: String::new(),
            mode: "block-weak".to_string(),
        }]
    );
    assert!(parse_inhibitors_output("[]").is_empty());
    assert!(parse_inhibitors_output("  [{}]  ").is_empty());
}

#[test]
fn parse_inhibitors_plain_skips_short_lines_and_joins_multiword_why() {
    let raw = "\
too few tokens here block
Pkg Manager 0 root 100 pacman shutdown Updating core libs now block
";
    let got = parse_inhibitors_output(raw);
    assert_eq!(
        got,
        vec![PowerInhibitor {
            who: "Pkg Manager".to_string(),
            comm: "pacman".to_string(),
            what: "shutdown".to_string(),
            why: "Updating core libs now".to_string(),
            mode: "block".to_string(),
        }]
    );
}

#[test]
fn format_inhibitor_banner_falls_back_to_comm_and_caps_multi_list_at_three() {
    let single = vec![PowerInhibitor {
        who: String::new(),
        comm: "systemd-update".to_string(),
        what: "shutdown".to_string(),
        why: String::new(),
        mode: "block".to_string(),
    }];
    assert_eq!(
        format_inhibitor_banner(&single, UiLocale::ZhCn),
        ("检测到活跃阻塞：".to_string(), "systemd-update".to_string())
    );
    assert_eq!(
        format_inhibitor_banner(&single, UiLocale::EnUs),
        ("Active blocker:".to_string(), "systemd-update".to_string())
    );

    let mk = |who: &str, comm: &str| PowerInhibitor {
        who: who.to_string(),
        comm: comm.to_string(),
        what: "shutdown".to_string(),
        why: "busy".to_string(),
        mode: "block".to_string(),
    };
    let four = vec![
        mk("alpha", "a"),
        mk("", "beta"),
        mk("gamma", "c"),
        mk("delta", "d"),
    ];
    assert_eq!(
        format_inhibitor_banner(&four, UiLocale::ZhCn),
        (
            "检测到 4 项活跃阻塞：".to_string(),
            "alpha, beta, gamma".to_string()
        )
    );
    assert_eq!(
        format_inhibitor_banner(&four, UiLocale::EnUs),
        (
            "4 active blockers:".to_string(),
            "alpha, beta, gamma".to_string()
        )
    );
}

#[test]
fn countdown_state_tracks_multi_step_fractions_and_saturates_at_zero() {
    let mut st = CountdownState::new(4);
    assert_eq!(st.remaining_secs(), 4);
    assert!((st.fraction() - 1.0).abs() < f64::EPSILON);
    assert_eq!(
        st.tick(),
        CountdownTick::Running {
            remaining_secs: 3,
            fraction: 0.75,
        }
    );
    assert_eq!(
        st.tick(),
        CountdownTick::Running {
            remaining_secs: 2,
            fraction: 0.5,
        }
    );
    assert_eq!(
        st.tick(),
        CountdownTick::Running {
            remaining_secs: 1,
            fraction: 0.25,
        }
    );
    assert_eq!(st.tick(), CountdownTick::Complete);
    assert_eq!(st.remaining_secs(), 0);
    assert!((st.fraction() - 0.0).abs() < f64::EPSILON);
    assert_eq!(st.tick(), CountdownTick::Complete);
}

#[test]
fn empty_search_dirs_and_invalid_paths_degrade_safely() {
    assert!(!has_efi_firmware_at(Path::new("/nonexistent/niridesk-efi-probe")));
    for bad in ["", ".", "..", "a/b", "a\0b"] {
        assert_eq!(resolve_system_bin(bad, &[]), None);
    }
    assert!(
        run_bounded_command(Path::new("relative/bin"), &[], Duration::from_millis(50), 64)
            .is_err()
    );
    assert!(fetch_inhibitors_bounded_from(&[]).is_empty());
    assert!(trigger_uefi_firmware_reboot_from(&[]).is_err());
}
