//! Unit tests for `surfaces::power` and `surfaces::power::inhibitors`.
//!
//! Responsibilities:
//! - Covers hotkey mapping, destructive confirmation/countdown state transitions, `/proc/uptime`
//!   parsing & single-language formatting, `systemd-inhibit` JSON/plain parsing, EFI firmware
//!   directory detection, inhibitor banner formatting, and bounded subprocess execution.
//! - Verifies [`resolve_system_bin`] lookup order, non-executable/directory skipping, symlink
//!   following, path-traversal rejection, missing-binary fallback, and graceful degradation when
//!   binaries are unavailable or the parent process has `PATH=/nonexistent`.
//!
//! Explicit non-responsibilities / isolation:
//! - Uses isolated per-test temporary directories cleaned up on drop; never mutates process-global
//!   environment variables (`PATH`, etc.) and never triggers real power actions.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::inhibitors::{
    CountdownState, CountdownTick, PowerInhibitor, fetch_inhibitors_bounded_from,
    format_inhibitor_banner, format_uptime_localized, has_efi_firmware_at, parse_inhibitors_output,
    parse_proc_uptime_secs, resolve_system_bin, run_bounded_command,
    trigger_uefi_firmware_reboot_from,
};
use super::state_shared::read_proc_uptime_bounded;
use super::{
    PowerEntry, UEFI_CARD_IDX, format_countdown_prompt, power_action_for_key, power_card_badge,
    power_entry_badge, power_entry_for_key,
};
use crate::state::PowerActionKind;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let unique = format!(
            "niridesk-power-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_mode_file(path: &Path, body: &[u8], mode: u32) {
    std::fs::write(path, body).expect("write test file");
    let mut perms = std::fs::metadata(path).expect("stat test file").permissions();
    perms.set_mode(mode);
    std::fs::set_permissions(path, perms).expect("chmod test file");
}

#[test]
fn power_menu_numeric_hotkeys_1_to_5_map_cleanly_with_destructive_safety() {
    let cases = [
        (gdk4::Key::_1, gdk4::Key::KP_1, 0, PowerActionKind::Lock, false),
        (
            gdk4::Key::_2,
            gdk4::Key::KP_2,
            1,
            PowerActionKind::Suspend,
            false,
        ),
        (
            gdk4::Key::_3,
            gdk4::Key::KP_3,
            2,
            PowerActionKind::Logout,
            true,
        ),
        (
            gdk4::Key::_4,
            gdk4::Key::KP_4,
            3,
            PowerActionKind::Reboot,
            true,
        ),
        (
            gdk4::Key::_5,
            gdk4::Key::KP_5,
            4,
            PowerActionKind::PowerOff,
            true,
        ),
    ];
    for (k, kp, idx, kind, destructive) in cases {
        assert_eq!(power_action_for_key(k), Some((idx, kind)));
        assert_eq!(power_action_for_key(kp), Some((idx, kind)));
        assert_eq!(kind.requires_confirmation(), destructive);
        assert_eq!(
            power_card_badge(idx, kind, UiLocale::ZhCn),
            format!("{}", idx + 1)
        );
    }
    assert_eq!(power_action_for_key(gdk4::Key::a), None);
}

#[test]
fn parse_proc_uptime_handles_valid_edge_and_malformed_inputs() {
    assert_eq!(
        parse_proc_uptime_secs("172860.87 3937100.81\n"),
        Some(172_860)
    );
    assert_eq!(parse_proc_uptime_secs("0.50 1.25"), Some(0));
    assert_eq!(parse_proc_uptime_secs("42"), Some(42));
    assert_eq!(parse_proc_uptime_secs(""), None);
    assert_eq!(parse_proc_uptime_secs("   \n"), None);
    assert_eq!(parse_proc_uptime_secs("-12.0 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("abc 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("12.3x 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("12. 1.0"), None);
    assert_eq!(parse_proc_uptime_secs("99999999999999999999999999"), None);
}

#[test]
fn format_uptime_localized_renders_zh_and_en_cleanly() {
    assert_eq!(format_uptime_localized(18, UiLocale::ZhCn), "已运行 不足 1 分");
    assert_eq!(format_uptime_localized(18, UiLocale::EnUs), "Up <1m");
    assert_eq!(format_uptime_localized(7 * 60, UiLocale::ZhCn), "已运行 7分");
    assert_eq!(format_uptime_localized(7 * 60, UiLocale::EnUs), "Up 7m");
    assert_eq!(
        format_uptime_localized(3 * 3_600 + 5 * 60, UiLocale::ZhCn),
        "已运行 3时 05分"
    );
    assert_eq!(
        format_uptime_localized(3 * 3_600 + 5 * 60, UiLocale::EnUs),
        "Up 3h 05m"
    );
    assert_eq!(
        format_uptime_localized(172_860, UiLocale::ZhCn),
        "已运行 2天 00时 01分"
    );
    assert_eq!(
        format_uptime_localized(172_860, UiLocale::EnUs),
        "Up 2d 00h 01m"
    );
    for secs in [0, 59, 60, 3_600, 172_860] {
        validate_single_language_copy(UiLocale::ZhCn, &format_uptime_localized(secs, UiLocale::ZhCn))
            .expect("ZhCn uptime copy must stay strictly single-language");
        validate_single_language_copy(UiLocale::EnUs, &format_uptime_localized(secs, UiLocale::EnUs))
            .expect("EnUs uptime copy must stay strictly single-language");
    }
}

#[test]
fn parse_inhibitors_plain_filters_active_blockers_and_handles_multiword_who() {
    let sample = "\
NetworkManager 0    root        975  NetworkManager sleep            Network pause   delay
Google Chrome  1000 niridesk    6856 chrome         shutdown         Saving state    delay
niri           1000 niridesk    1728 niri           handle-power-key Power key       block
System Update  0    root        4242 pacman         shutdown         Upgrading pkgs  block
Backup Runner  1000 niridesk    5500 rsync          sleep:idle       Nightly sync    block-weak
";
    let got = parse_inhibitors_output(sample);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].who, "System Update");
    assert_eq!(got[0].comm, "pacman");
    assert_eq!(got[0].what, "shutdown");
    assert_eq!(got[0].why, "Upgrading pkgs");
    assert_eq!(got[0].mode, "block");
    assert_eq!(got[1].who, "Backup Runner");
    assert_eq!(got[1].what, "sleep:idle");
    assert_eq!(got[1].mode, "block-weak");
}

#[test]
fn parse_inhibitors_json_handles_active_blockers_and_compound_what() {
    let json = r#"[
        {"who":"NetworkManager","uid":0,"user":"root","pid":975,"comm":"NetworkManager","what":"sleep","why":"Pause net","mode":"delay"},
        {"who":"niri","uid":1000,"user":"user","pid":1728,"comm":"niri","what":"handle-power-key","why":"Power key","mode":"block"},
        {"who":"pacman","uid":0,"user":"root","pid":8888,"comm":"pacman","what":"shutdown:sleep","why":"Installing linux-zen","mode":"block"}
    ]"#;
    let got = parse_inhibitors_output(json);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].who, "pacman");
    assert_eq!(got[0].why, "Installing linux-zen");
}

#[test]
fn parse_inhibitors_empty_malformed_and_delay_only_return_empty() {
    assert!(parse_inhibitors_output("").is_empty());
    assert!(parse_inhibitors_output("   \n\t\n").is_empty());
    assert!(parse_inhibitors_output("not valid output at all\nfoo bar").is_empty());
    assert!(parse_inhibitors_output("[{broken json").is_empty());
    let delay_only = "UPower 0 root 984 upowerd sleep Pause polling delay\n";
    assert!(parse_inhibitors_output(delay_only).is_empty());
}

#[test]
fn parse_inhibitors_ignores_non_shutdown_sleep_blockers() {
    let sample = "\
niri   1000 user 1728 niri handle-power-key:handle-lid-switch Power keys block
mpv    1000 user 3333 mpv  idle                               Playing    block
";
    assert!(parse_inhibitors_output(sample).is_empty());
}

#[test]
fn has_efi_firmware_at_detects_directory_presence_and_absence() {
    let guard = TempDirGuard::new("efi");
    let efi_dir = guard.path().join("efi");
    assert!(!has_efi_firmware_at(&efi_dir));
    std::fs::create_dir_all(&efi_dir).expect("create temp efi dir");
    assert!(has_efi_firmware_at(&efi_dir));
    let file_path = efi_dir.join("not-a-dir");
    std::fs::write(&file_path, b"x").expect("create temp file");
    assert!(!has_efi_firmware_at(&file_path));
}

#[test]
fn countdown_state_ticks_down_and_completes_exactly() {
    let mut st = CountdownState::new(3);
    assert_eq!(st.remaining_secs(), 3);
    assert!((st.fraction() - 1.0).abs() < f64::EPSILON);

    match st.tick() {
        CountdownTick::Running {
            remaining_secs,
            fraction,
        } => {
            assert_eq!(remaining_secs, 2);
            assert!((fraction - (2.0 / 3.0)).abs() < 1e-6);
        }
        CountdownTick::Complete => panic!("expected Running at 2s"),
    }
    match st.tick() {
        CountdownTick::Running {
            remaining_secs,
            fraction,
        } => {
            assert_eq!(remaining_secs, 1);
            assert!((fraction - (1.0 / 3.0)).abs() < 1e-6);
        }
        CountdownTick::Complete => panic!("expected Running at 1s"),
    }
    assert_eq!(st.tick(), CountdownTick::Complete);
    assert_eq!(st.remaining_secs(), 0);
    // Repeated ticks after completion remain safely Complete.
    assert_eq!(st.tick(), CountdownTick::Complete);
}

#[test]
fn countdown_state_clamps_zero_duration_to_one_second() {
    let mut st = CountdownState::new(0);
    assert_eq!(st.remaining_secs(), 1);
    assert!((st.fraction() - 1.0).abs() < f64::EPSILON);
    assert_eq!(st.tick(), CountdownTick::Complete);
}

#[test]
fn power_entry_key_mapping_respects_uefi_availability() {
    assert_eq!(power_entry_for_key(gdk4::Key::u, false), None);
    assert_eq!(power_entry_for_key(gdk4::Key::_6, false), None);
    assert_eq!(power_entry_for_key(gdk4::Key::KP_6, false), None);
    assert_eq!(
        power_entry_for_key(gdk4::Key::u, true),
        Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
    );
    assert_eq!(
        power_entry_for_key(gdk4::Key::_6, true),
        Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
    );
    assert_eq!(
        power_entry_for_key(gdk4::Key::KP_6, true),
        Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
    );
    assert!(PowerEntry::UefiFirmware.requires_confirmation());
    assert!(PowerEntry::UefiFirmware.uses_countdown());
    assert!(PowerEntry::Standard(PowerActionKind::Reboot).uses_countdown());
    assert!(PowerEntry::Standard(PowerActionKind::PowerOff).uses_countdown());
    assert!(!PowerEntry::Standard(PowerActionKind::Logout).uses_countdown());
}

#[test]
fn power_entry_badges_and_copy_obey_single_language_in_zh_and_en() {
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (idx, entry) in PowerEntry::ALL.into_iter().enumerate() {
            validate_single_language_copy(locale, entry.title(locale))
                .expect("card title must obey single-language policy");
            validate_single_language_copy(locale, &power_entry_badge(idx, entry, locale))
                .expect("card badge must obey single-language policy");
            if entry.uses_countdown() {
                validate_single_language_copy(locale, &format_countdown_prompt(entry, 3, locale))
                    .expect("countdown prompt must obey single-language policy");
            }
        }
    }
}

#[test]
fn inhibitor_banner_summary_formats_single_and_multiple_blockers() {
    let one = vec![PowerInhibitor {
        who: "pacman".to_string(),
        comm: "pacman".to_string(),
        what: "shutdown".to_string(),
        why: "System upgrade".to_string(),
        mode: "block".to_string(),
    }];
    let (p_zh, d_zh) = format_inhibitor_banner(&one, UiLocale::ZhCn);
    assert_eq!(p_zh, "检测到活跃阻塞：");
    assert_eq!(d_zh, "pacman (System upgrade)");
    validate_single_language_copy(UiLocale::ZhCn, &p_zh).expect("zh prefix valid");

    let (p_en, d_en) = format_inhibitor_banner(&one, UiLocale::EnUs);
    assert_eq!(p_en, "Active blocker:");
    assert_eq!(d_en, "pacman (System upgrade)");
    validate_single_language_copy(UiLocale::EnUs, &p_en).expect("en prefix valid");

    let two = vec![
        one[0].clone(),
        PowerInhibitor {
            who: "rsync".to_string(),
            comm: "rsync".to_string(),
            what: "sleep".to_string(),
            why: "Backup".to_string(),
            mode: "block".to_string(),
        },
    ];
    let (p2_zh, d2_zh) = format_inhibitor_banner(&two, UiLocale::ZhCn);
    assert_eq!(p2_zh, "检测到 2 项活跃阻塞：");
    assert_eq!(d2_zh, "pacman, rsync");
    validate_single_language_copy(UiLocale::ZhCn, &p2_zh).expect("zh multi prefix valid");
}

#[test]
fn bounded_command_enforces_timeout_output_cap_and_env_clear() {
    // 1. Timeout reaps subprocess cleanly.
    let started = Instant::now();
    let res = run_bounded_command(
        Path::new("/bin/sh"),
        &["-c", "sleep 5"],
        Duration::from_millis(120),
        1024,
    );
    assert!(res.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));

    // 2. Output cap trims stdout memory strictly to max_output_bytes.
    let (ok, out) = run_bounded_command(
        Path::new("/bin/sh"),
        &["-c", "head -c 20000 /dev/zero | tr '\\0' 'A'"],
        Duration::from_secs(2),
        1024,
    )
    .expect("bounded stdout command succeeds");
    assert!(ok);
    assert_eq!(out.len(), 1024);

    // 3. env_clear() strips ambient environment variables, keeping only PATH and LC_ALL.
    let (ok, env_out) = run_bounded_command(
        Path::new("/bin/sh"),
        &["-c", "env"],
        Duration::from_secs(2),
        4096,
    )
    .expect("env command succeeds");
    assert!(ok);
    let env_text = String::from_utf8_lossy(&env_out);
    for line in env_text.lines() {
        if let Some((k, _)) = line.split_once('=') {
            assert!(
                matches!(k, "PATH" | "LC_ALL" | "PWD" | "SHLVL" | "_"),
                "unexpected leaked env var: {k}"
            );
        }
    }

    // 4. Bare relative executable names are rejected before spawning under env_clear().
    assert!(run_bounded_command(Path::new("sh"), &["-c", "true"], Duration::from_secs(1), 64).is_err());
}

#[test]
fn resolve_system_bin_finds_executable_skips_non_exec_and_handles_missing() {
    let guard = TempDirGuard::new("resolve-bin");
    let first = guard.path().join("first");
    let second = guard.path().join("second");
    let third = guard.path().join("third");
    let missing_dir = guard.path().join("does-not-exist");
    std::fs::create_dir_all(&first).expect("create first dir");
    std::fs::create_dir_all(&second).expect("create second dir");
    std::fs::create_dir_all(&third).expect("create third dir");

    // Non-executable regular file in `first` must be skipped.
    let non_exec = first.join("my-tool");
    write_mode_file(&non_exec, b"#!/bin/sh\nexit 0\n", 0o644);

    // Directory with matching name in `second` must be skipped.
    let fake_dir = second.join("my-tool");
    std::fs::create_dir_all(&fake_dir).expect("create fake dir");

    // Executable regular file in `third` must be returned.
    let real_exec = third.join("my-tool");
    write_mode_file(&real_exec, b"#!/bin/sh\nexit 0\n", 0o755);

    let search = [missing_dir.as_path(), first.as_path(), second.as_path(), third.as_path()];
    assert_eq!(resolve_system_bin("my-tool", &search), Some(real_exec.clone()));

    // Missing executable returns None cleanly.
    assert_eq!(resolve_system_bin("absent-tool", &search), None);

    // Symlink pointing to an executable resolves cleanly (e.g. Arch `/bin -> /usr/bin`).
    let link_path = second.join("linked-tool");
    std::os::unix::fs::symlink(&real_exec, &link_path).expect("create symlink");
    assert_eq!(resolve_system_bin("linked-tool", &search), Some(link_path));

    // Path traversal or separator names are rejected unconditionally.
    for bad in ["", ".", "..", "../my-tool", "third/my-tool", "bad\0name"] {
        assert_eq!(resolve_system_bin(bad, &search), None, "must reject {bad:?}");
    }
}

#[test]
fn missing_or_nonexistent_path_degrades_gracefully_for_inhibitors_and_uefi() {
    let guard = TempDirGuard::new("degrade");
    let non_exec_dir = guard.path().join("non-exec");
    let nonexistent_dir = guard.path().join("nonexistent");
    std::fs::create_dir_all(&non_exec_dir).expect("create non-exec dir");
    write_mode_file(
        &non_exec_dir.join("systemd-inhibit"),
        b"#!/bin/sh\nexit 0\n",
        0o644,
    );

    // Missing or non-executable binaries degrade cleanly to empty list / Err without panic.
    let dirs = [nonexistent_dir.as_path(), non_exec_dir.as_path()];
    assert!(fetch_inhibitors_bounded_from(&dirs).is_empty());
    assert!(trigger_uefi_firmware_reboot_from(&dirs).is_err());

    // Simulate a process invoked with PATH=/nonexistent: resolved absolute executable still works.
    let stub_dir = guard.path().join("stub-bin");
    std::fs::create_dir_all(&stub_dir).expect("create stub dir");
    let stub_inhibit = stub_dir.join("systemd-inhibit");
    write_mode_file(
        &stub_inhibit,
        br#"#!/bin/sh
printf '[{"who":"pacman","uid":0,"user":"root","pid":4242,"comm":"pacman","what":"shutdown","why":"Upgrading","mode":"block"}]\n'
"#,
        0o755,
    );
    let got = fetch_inhibitors_bounded_from(&[stub_dir.as_path()]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].who, "pacman");

    // Verify a child process with PATH=/nonexistent can still execute our resolved absolute binary.
    let status = std::process::Command::new(&stub_inhibit)
        .env_clear()
        .env("PATH", "/nonexistent")
        .stdout(std::process::Stdio::null())
        .status()
        .expect("spawn resolved absolute stub with PATH=/nonexistent");
    assert!(status.success());
}

#[test]
fn read_proc_uptime_bounded_handles_valid_oversized_symlink_and_missing_paths() {
    let guard = TempDirGuard::new("proc-uptime-bounded");

    // Valid procfs-like content reads cleanly and parses uptime seconds.
    let valid_path = guard.path().join("uptime-valid");
    std::fs::write(&valid_path, b"172860.87 3937100.81\n").expect("write valid uptime");
    let valid = read_proc_uptime_bounded(&valid_path).expect("read valid uptime");
    assert_eq!(valid, "172860.87 3937100.81\n");
    assert_eq!(parse_proc_uptime_secs(&valid), Some(172_860));

    // Oversized file is strictly capped at 256 bytes without unbounded allocation.
    let oversized_path = guard.path().join("uptime-oversized");
    let mut payload = String::from("42.75 99.10 ");
    payload.push_str(&"x".repeat(2048));
    std::fs::write(&oversized_path, payload.as_bytes()).expect("write oversized uptime");
    let capped = read_proc_uptime_bounded(&oversized_path).expect("read oversized uptime");
    assert_eq!(capped.len(), 256);
    assert_eq!(parse_proc_uptime_secs(&capped), Some(42));

    // Symlink target must still be readable (no O_NOFOLLOW on procfs-style reads).
    let link_path = guard.path().join("uptime-link");
    std::os::unix::fs::symlink(&valid_path, &link_path).expect("create uptime symlink");
    let linked = read_proc_uptime_bounded(&link_path).expect("read symlinked uptime");
    assert_eq!(parse_proc_uptime_secs(&linked), Some(172_860));

    // Missing path and directory path degrade cleanly to None.
    assert_eq!(
        read_proc_uptime_bounded(&guard.path().join("does-not-exist")),
        None
    );
    assert_eq!(read_proc_uptime_bounded(guard.path()), None);
}
