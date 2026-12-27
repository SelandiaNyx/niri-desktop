//! Focused unit tests for `surfaces::power::inhibitors` edge cases, security/unicode audits,
//! and subprocess execution guardrails.
//!
//! Responsibilities:
//! - Verifies uptime parsing/formatting edge boundaries, overflow/Unicode/single-language
//!   invariants, JSON/plain inhibitor parsing and `what`/`mode` edge cases, banner `comm`
//!   fallback / 3-item capping, countdown state clamping and `u8::MAX`, binary resolution
//!   (symlinks, mode bits, precedence, bad names), and bounded subprocess timeout/truncation.
//! - Covers regression assertions for trimmed JSON `mode`/`what` filtering and empty-slice
//!   banner guarding alongside raw-parser Unicode/control passthrough invariants.
//!
//! Explicit non-responsibilities / isolation:
//! - Complementary to `surfaces::power::tests`, which covers widget/hotkey integration.
//! - Zero GTK/GLib dependencies, zero `env::set_var`, zero hardcoded host paths; uses a clean
//!   RAII `TempDir` keyed by PID + `AtomicU64`.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use niridesk_ipc::UiLocale;

use super::{
    CountdownState, CountdownTick, EFI_FIRMWARE_PATH, INHIBITOR_MAX_BYTES, INHIBITOR_TIMEOUT,
    PROC_UPTIME_PATH, PowerInhibitor, SYSTEM_BIN_DIRS, UEFI_REBOOT_TIMEOUT,
    fetch_inhibitors_bounded_from, format_inhibitor_banner, format_uptime_localized,
    has_efi_firmware_at, parse_inhibitors_output, parse_proc_uptime_secs, resolve_system_bin,
    run_bounded_command, trigger_uefi_firmware_reboot_from,
};

/// All 17 Bidi override/isolate/mark and invisible format codepoints.
const BIDI_AND_FORMAT_CHARS: [char; 17] = [
    '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}', '\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}',
    '\u{2060}',
];

/// Sampled 18 Unicode whitespace codepoints (matching `char::is_whitespace()`).
const UNICODE_WHITESPACE_CHARS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-inhibitors-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write_script(&self, name: &str, body: &str, mode: u32) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, body).expect("write stub script");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod stub");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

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
fn parse_proc_uptime_handles_whitespace_overflow_unicode_and_invalid_forms() {
    assert_eq!(parse_proc_uptime_secs("   00042.00\t123.45\n"), Some(42));
    assert_eq!(parse_proc_uptime_secs("\t0.0 0.0"), Some(0));
    assert_eq!(parse_proc_uptime_secs("42"), Some(42));
    assert_eq!(parse_proc_uptime_secs("42 1.0"), Some(42));
    assert_eq!(parse_proc_uptime_secs("18446744073709551615.0 0.0"), Some(u64::MAX));
    assert_eq!(parse_proc_uptime_secs("18446744073709551616.0 0.0"), None);

    assert_eq!(parse_proc_uptime_secs(""), None);
    assert_eq!(parse_proc_uptime_secs("   \n\t "), None);
    assert_eq!(parse_proc_uptime_secs(".5 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("42. 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("+10.0 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("-10.0 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("10.2.3 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("٤٢.0 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("42\0.0 1.0"), None);

    for ws in UNICODE_WHITESPACE_CHARS {
        let sample = format!("{ws}77.25{ws}10.0");
        assert_eq!(parse_proc_uptime_secs(&sample), Some(77), "ws={ws:?}");
    }
}

#[test]
fn format_uptime_localized_exact_unit_boundaries_and_single_language() {
    assert_eq!(format_uptime_localized(0, UiLocale::ZhCn), "已运行 不足 1 分");
    assert_eq!(format_uptime_localized(0, UiLocale::EnUs), "Up <1m");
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
    assert_eq!(
        format_uptime_localized(90_060, UiLocale::ZhCn),
        "已运行 1天 01时 01分"
    );
    assert_eq!(format_uptime_localized(90_060, UiLocale::EnUs), "Up 1d 01h 01m");

    for secs in [0, 60, 3_600, 86_400, u64::MAX] {
        let zh = format_uptime_localized(secs, UiLocale::ZhCn);
        let en = format_uptime_localized(secs, UiLocale::EnUs);
        assert!(!zh.chars().any(|c| c.is_ascii_alphabetic()), "zh={zh}");
        assert!(!has_cjk(&en), "en={en}");
    }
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
fn parse_inhibitors_json_edge_cases_malformed_and_unicode_passthrough() {
    // Padded valid `mode`/`what` values are trimmed before filtering so they are kept and
    // returned trimmed; padded non-blocking entries remain dropped.
    let padded = r#"[
        {"who":"a","comm":"b","what":" shutdown ","why":" busy ","mode":" block "},
        {"who":"c","comm":"d","what":"\tidle:sleep\n","why":" sync ","mode":"\tblock-weak\n"},
        {"who":"e","comm":"f","what":" sleep ","why":" skip ","mode":" delay "},
        {"who":"g","comm":"h","what":" idle ","why":" skip ","mode":" block "}
    ]"#;
    assert_eq!(
        parse_inhibitors_output(padded),
        vec![
            PowerInhibitor {
                who: "a".to_string(),
                comm: "b".to_string(),
                what: "shutdown".to_string(),
                why: "busy".to_string(),
                mode: "block".to_string(),
            },
            PowerInhibitor {
                who: "c".to_string(),
                comm: "d".to_string(),
                what: "idle:sleep".to_string(),
                why: "sync".to_string(),
                mode: "block-weak".to_string(),
            },
        ]
    );

    // Compound `what` strings: `idle:sleep` kept, key hooks ignored.
    let compound = r#"[
        {"who":"a","comm":"b","what":"idle:sleep","why":"w","mode":"block"},
        {"who":"c","comm":"d","what":"handle-power-key:handle-lid-switch","why":"k","mode":"block"}
    ]"#;
    let got = parse_inhibitors_output(compound);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].what, "idle:sleep");

    // Non-array, truncated, and type-mismatched JSON all degrade safely to empty.
    for bad in ["{}", "\"str\"", "123", "null", "[{\"who\":\"a\"", "[{\"who\":123}]"] {
        assert!(parse_inhibitors_output(bad).is_empty(), "bad={bad}");
    }

    // Control (65) and Bidi/format (17) chars pass through raw parser because sanitization lives
    // upstream in `surfaces::power::state_shared` via `sanitize_mpris_text`.
    let bidi: String = BIDI_AND_FORMAT_CHARS.iter().collect();
    let controls: String = ('\u{0000}'..='\u{009F}')
        .filter(|c| c.is_control())
        .collect();
    assert_eq!(controls.chars().count(), 65);
    let payload = serde_json::json!([{
        "who": format!("app{bidi}"),
        "comm": "cmd",
        "what": "shutdown",
        "why": format!("busy{controls}"),
        "mode": "block"
    }])
    .to_string();
    let parsed = parse_inhibitors_output(&payload);
    assert_eq!(parsed.len(), 1);
    assert!(parsed[0].who.contains('\u{202E}'));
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
fn parse_inhibitors_plain_anchors_uid_pid_bounds_and_compound_what() {
    let raw = format!(
        "\
MaxBounds {max} root {max} updater sleep:handle-lid-switch Syncing block-weak
OverflowUid 4294967296 root 100 updater shutdown Over block
OverflowPid 0 root 4294967296 updater shutdown Over block
TrailingColon 0 root 100 updater shutdown: Bad block
LeadingColon 0 root 100 updater :sleep Bad block
UnknownWhat 0 root 100 updater shutdown:bogus Bad block
DelayMode 0 root 100 updater shutdown Busy delay
KeyOnly 0 root 100 updater idle:handle-power-key Busy block
TwoWord App 0 root 10 pacman shutdown block
",
        max = u32::MAX
    );
    let got = parse_inhibitors_output(&raw);
    assert_eq!(
        got,
        vec![
            PowerInhibitor {
                who: "MaxBounds".to_string(),
                comm: "updater".to_string(),
                what: "sleep:handle-lid-switch".to_string(),
                why: "Syncing".to_string(),
                mode: "block-weak".to_string(),
            },
            PowerInhibitor {
                who: "TwoWord App".to_string(),
                comm: "pacman".to_string(),
                what: "shutdown".to_string(),
                why: String::new(),
                mode: "block".to_string(),
            },
        ]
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

    let single_why = vec![PowerInhibitor {
        who: String::new(),
        comm: "pacman".to_string(),
        what: "shutdown".to_string(),
        why: "upgrading".to_string(),
        mode: "block".to_string(),
    }];
    assert_eq!(
        format_inhibitor_banner(&single_why, UiLocale::EnUs).1,
        "pacman (upgrading)"
    );

    // Empty slice returns `("", "")` so callers never emit a zero-blocker header.
    let (p0_zh, d0_zh) = format_inhibitor_banner(&[], UiLocale::ZhCn);
    let (p0_en, d0_en) = format_inhibitor_banner(&[], UiLocale::EnUs);
    assert_eq!((p0_zh.as_str(), d0_zh.as_str()), ("", ""));
    assert_eq!((p0_en.as_str(), d0_en.as_str()), ("", ""));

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

    // Zero duration clamps to 1s so callers never divide by zero.
    let mut zero = CountdownState::new(0);
    assert_eq!(zero.remaining_secs(), 1);
    assert!((zero.fraction() - 1.0).abs() < f64::EPSILON);
    assert_eq!(zero.tick(), CountdownTick::Complete);
    assert_eq!(zero.tick(), CountdownTick::Complete);

    // u8::MAX starts cleanly and ticks without overflow.
    let mut max = CountdownState::new(u8::MAX);
    assert_eq!(max.remaining_secs(), u8::MAX);
    assert_eq!(
        max.tick(),
        CountdownTick::Running {
            remaining_secs: 254,
            fraction: 254.0 / 255.0,
        }
    );
}

#[test]
fn empty_search_dirs_and_invalid_paths_degrade_safely() {
    assert!(!has_efi_firmware_at(Path::new("/nonexistent/niridesk-efi-probe")));
    for bad in ["", ".", "..", "a/b", "a\0b", "/bin/sh"] {
        assert_eq!(resolve_system_bin(bad, &[]), None);
    }
    assert!(
        run_bounded_command(Path::new("relative/bin"), &[], Duration::from_millis(50), 64)
            .is_err()
    );
    assert!(fetch_inhibitors_bounded_from(&[]).is_empty());
    assert!(trigger_uefi_firmware_reboot_from(&[]).is_err());
}

#[test]
fn resolve_system_bin_validates_modes_symlinks_precedence_and_efi_dir() {
    let dir1 = TempDir::new("bin1");
    let dir2 = TempDir::new("bin2");

    // Non-executable file and directory are skipped.
    dir1.write_script("noexec", "#!/bin/sh\n", 0o644);
    fs::create_dir_all(dir1.path().join("adir")).expect("mkdir");
    assert_eq!(resolve_system_bin("noexec", &[dir1.path()]), None);
    assert_eq!(resolve_system_bin("adir", &[dir1.path()]), None);

    // Dangling symlink is skipped; valid symlink to executable resolves cleanly.
    symlink(dir1.path().join("missing-target"), dir1.path().join("dangling")).expect("symlink");
    assert_eq!(resolve_system_bin("dangling", &[dir1.path()]), None);
    let real_bin = dir2.write_script("target-bin", "#!/bin/sh\n", 0o755);
    symlink(&real_bin, dir1.path().join("linked-bin")).expect("symlink");
    assert_eq!(
        resolve_system_bin("linked-bin", &[dir1.path()]),
        Some(dir1.path().join("linked-bin"))
    );

    // Earlier search directory takes precedence; empty/relative dirs are skipped.
    let first = dir1.write_script("tool", "#!/bin/sh\n", 0o755);
    dir2.write_script("tool", "#!/bin/sh\n", 0o755);
    assert_eq!(
        resolve_system_bin("tool", &[Path::new(""), Path::new("rel"), dir1.path(), dir2.path()]),
        Some(first)
    );

    // `has_efi_firmware_at` requires a directory, not a regular file.
    assert!(has_efi_firmware_at(dir1.path()));
    assert!(!has_efi_firmware_at(&real_bin));
}

#[test]
fn run_bounded_command_enforces_exit_truncation_timeout_and_fallbacks() {
    let dir = TempDir::new("exec");

    // Non-zero exit and stdout cap.
    let noisy = dir.write_script(
        "noisy",
        "#!/bin/sh\nprintf '0123456789abcdefXYZ'\nexit 0\n",
        0o755,
    );
    let (ok, out) = run_bounded_command(&noisy, &[], Duration::from_secs(2), 16).expect("run");
    assert!(ok);
    assert_eq!(out, b"0123456789abcdef");

    let fail = dir.write_script("fail", "#!/bin/sh\nprintf 'err'\nexit 3\n", 0o755);
    let (ok, out) = run_bounded_command(&fail, &[], Duration::from_secs(2), 64).expect("run");
    assert!(!ok);
    assert_eq!(out, b"err");

    // Timeout kills process group and returns error.
    let slow = dir.write_script("slow", "#!/bin/sh\nsleep 5\n", 0o755);
    let err = run_bounded_command(&slow, &[], Duration::from_millis(120), 64).unwrap_err();
    assert!(err.contains("timed out"), "err={err}");

    // `fetch_inhibitors_bounded_from` falls back from `--json=short` to plain text.
    dir.write_script(
        "systemd-inhibit",
        "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = \"--json=short\" ] && exit 1; done\n\
         echo 'Backup 0 root 42 rsync shutdown Copying block'\n",
        0o755,
    );
    let got = fetch_inhibitors_bounded_from(&[dir.path()]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].who, "Backup");

    // `trigger_uefi_firmware_reboot_from` maps exit 0 -> Ok and non-zero -> Err.
    dir.write_script("systemctl", "#!/bin/sh\nexit 0\n", 0o755);
    assert!(trigger_uefi_firmware_reboot_from(&[dir.path()]).is_ok());
    dir.write_script("systemctl", "#!/bin/sh\nexit 1\n", 0o755);
    assert!(trigger_uefi_firmware_reboot_from(&[dir.path()]).is_err());
}
