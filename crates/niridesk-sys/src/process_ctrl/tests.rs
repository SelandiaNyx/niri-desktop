//! Unit tests for `/proc` process inspection parsers and guarded process controls.
//!
//! Covers pure parsing edge cases, protected-PID/self-PID rejection, priority range
//! validation, and live unprivileged control over an ephemeral owned child process.

use std::process::Stdio;

use super::*;
use crate::system_ops::SystemOpsError;

#[test]
fn parses_proc_status_fields_cleanly() {
    let sample = "\
Name:\tfirefox
Umask:\t0022
State:\tS (sleeping)
Tgid:\t4242
Pid:\t4242
PPid:\t1337
Uid:\t1000\t1000\t1000\t1000
VmRSS:\t  512040 kB
Threads:\t37
Cpus_allowed_list:\t0-7,12-15
";
    let fields = parse_proc_status_fields(sample);
    assert_eq!(fields.ppid, 1337);
    assert_eq!(fields.uid, 1000);
    assert_eq!(fields.euid, 1000);
    assert!(fields.has_uid);
    assert_eq!(fields.threads, 37);
    assert_eq!(fields.state, "S (sleeping)");
    assert_eq!(fields.cpus_allowed_list, "0-7,12-15");
    assert_eq!(fields.vm_rss_kib, 512_040);

    let empty = parse_proc_status_fields("");
    assert_eq!(empty.ppid, 0);
    assert!(!empty.has_uid);
    assert_eq!(empty.threads, 0);
    assert!(empty.state.is_empty());
}

#[test]
fn parses_proc_status_single_uid_and_ignores_malformed_lines() {
    let sample = "\
PPid:\tnot-a-number
Uid:\t1001
Threads:\tbad
State:\t   
Cpus_allowed_list:\t
VmRSS:\tabc kB
";
    let fields = parse_proc_status_fields(sample);
    assert_eq!(fields.ppid, 0);
    assert!(fields.has_uid);
    assert_eq!(fields.uid, 1001);
    assert_eq!(fields.euid, 1001);
    assert_eq!(fields.threads, 0);
    assert!(fields.state.is_empty());
    assert!(fields.cpus_allowed_list.is_empty());
    assert_eq!(fields.vm_rss_kib, 0);
}

#[test]
fn parses_proc_stat_nice_including_spaces_and_parens_in_comm() {
    // Synthetic /proc/<pid>/stat with comm = "(Web Content (GPU) 1)" and nice = -5 (index 16 after ") ")
    let stat_line = "9876 (Web Content (GPU) 1) S 1000 9876 9876 0 -1 4194304 100 0 0 0 120 45 0 0 15 -5 12 0 123456 99999 42 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(stat_line), Some(-5));

    let stat_positive =
        "1024 (Web Content) R 1 1024 1024 0 -1 4194304 10 0 0 0 1 2 0 0 39 19 1 0 99 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(stat_positive), Some(19));

    assert_eq!(parse_proc_stat_nice("malformed stat"), None);
}

#[test]
fn parses_proc_stat_nice_rejects_malformed_delimiters_and_short_lines() {
    assert_eq!(parse_proc_stat_nice("123 () S 1 2 3"), None);
    assert_eq!(parse_proc_stat_nice("123 (app) S 1 2 3"), None);
    assert_eq!(parse_proc_stat_nice("123 ) (app"), None);
    assert_eq!(parse_proc_stat_nice("123 (unterminated S 1 2 3"), None);
}

#[test]
fn parses_cgroup_v2_and_hybrid_fallback() {
    assert_eq!(
        parse_proc_cgroup_path(
            "12:pids:/user.slice\n0::/user.slice/user-1000.slice/session-1.scope\n"
        ),
        "/user.slice/user-1000.slice/session-1.scope"
    );
    assert_eq!(
        parse_proc_cgroup_path("1:name=systemd:/init.scope\n"),
        "/init.scope"
    );
    assert_eq!(parse_proc_cgroup_path(""), "");
}

#[test]
fn inspects_current_process_detail_live() {
    let self_pid = std::process::id() as i32;
    let info = inspect_process_detail(self_pid).expect("self process should be inspectable");
    assert_eq!(info.pid, self_pid);
    assert!(info.cmdline.is_empty());
    assert!(info.ppid > 0);
    assert!(info.threads >= 1);
    assert!(!info.state.is_empty());
    assert!(!info.cpus_allowed_list.is_empty());
    assert!(info.exe_path.is_some());
    assert!(inspect_process_detail(0).is_err());
    assert!(inspect_process_detail(-1).is_err());
}

#[test]
fn verify_user_controllable_pid_rejects_protected_and_self_pids() {
    for bad in [-10, 0, 1, std::process::id() as i32] {
        let err = verify_user_controllable_pid(bad).expect_err("must reject protected PID");
        assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    }
    assert!(matches!(
        suspend_or_resume_process(1, true),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        suspend_or_resume_process(std::process::id() as i32, true),
        Err(SystemOpsError::PermissionDenied(_))
    ));
}

#[tokio::test]
async fn set_process_nice_rejects_protected_pids_and_out_of_range_values() {
    for bad_pid in [-5, 0, 1] {
        assert!(matches!(
            set_process_nice(bad_pid, 0).await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
    for bad_nice in [-21, 20] {
        assert!(matches!(
            set_process_nice(4321, bad_nice).await,
            Err(SystemOpsError::Validation(_))
        ));
    }
}

#[tokio::test]
async fn controls_ephemeral_child_process_safely() {
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut child = match std::process::Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => ChildGuard(c),
        Err(_) => return,
    };
    let pid = child.0.id() as i32;

    verify_user_controllable_pid(pid).expect("child owned by current user must be controllable");
    let detail = inspect_process_detail(pid).expect("child should be inspectable");
    assert_eq!(detail.pid, pid);
    assert!(detail.cmdline.is_empty());
    let target = ProcessTarget::observe(pid).expect("verified test process");
    assert_eq!(inspect_process_arguments(target).unwrap(), "sleep 30");
    assert!(matches!(
        inspect_argument_preview(target, || false).await,
        Err(TargetError::Changed)
    ));
    let mut preview = inspect_argument_preview(target, || true).await.unwrap();
    assert_eq!(preview.text, "sleep 30");
    assert!(!preview.truncated);
    assert!(matches!(
        preview.exited.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));

    suspend_or_resume_process(pid, true).expect("SIGSTOP should succeed on owned child");
    suspend_or_resume_process(pid, false).expect("SIGCONT should succeed on owned child");

    // Raise or keep nice >= current_nice (works unprivileged even under `nice -n 19` test runners).
    let target_nice = detail.nice.max(19);
    set_process_nice(pid, target_nice)
        .await
        .expect("unprivileged setpriority >= current_nice should succeed");
    let updated = inspect_process_detail(pid).expect("child detail after renice");
    assert_eq!(updated.nice, target_nice);

    assert!(matches!(
        set_process_nice(1, 0).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        set_process_nice(pid, 25).await,
        Err(SystemOpsError::Validation(_))
    ));
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), preview.exited)
        .await
        .expect("pidfd exit signal")
        .expect("watcher notified");
    assert!(inspect_process_arguments(target).is_err());
}

#[test]
fn sanitizes_canonical_17_bidi_and_rejects_malformed_uid_nice_and_cgroup_traversal() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_display_text(&format!("  app\t{bidi_all}name\n\x1b[31m  ")),
        "app name [31m"
    );
    assert_eq!(
        sanitize_multiline_text(&format!("line1\n\t{bidi_all}line2\r\x07")),
        "line1\n\tline2"
    );

    let bad_euid = parse_proc_status_fields("Uid:\t1000\tnot-a-uid\n");
    assert!(!bad_euid.has_uid);
    let dup_uid = parse_proc_status_fields("Uid:\t1000\t1000\nUid:\t0\t0\n");
    assert!(dup_uid.has_uid);
    assert_eq!((dup_uid.uid, dup_uid.euid), (1000, 1000));

    let bad_nice_low = "123 (app) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 -21 1 0 0 0 0\n";
    let bad_nice_high = "123 (app) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 20 1 0 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(bad_nice_low), None);
    assert_eq!(parse_proc_stat_nice(bad_nice_high), None);

    for bad_cg in [
        "0::relative/path.scope\n",
        "0::/user.slice/../../etc/shadow\n",
        "0::/user.slice/./evil.scope\n",
        "0::/user.slice/evil\u{202E}.scope\n",
        "0::/user.slice/evil\x07.scope\n",
    ] {
        assert_eq!(parse_proc_cgroup_path(bad_cg), "", "must reject {bad_cg:?}");
    }
    assert_eq!(
        parse_proc_cgroup_path("0::/user.slice/../bad.scope\n1:name=systemd:/fallback.scope\n"),
        "",
        "invalid v2 line must fail closed instead of falling back"
    );
}

#[test]
fn read_proc_cmdline_rejects_symlinks_and_strips_bidi() {
    let dir = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let base = dir.path();
    let reg = base.join("cmdline");
    let link = base.join("cmdline-link");
    std::fs::write(&reg, b"/usr/bin/app\0--flag=\xE2\x80\xAEok\x07\0").unwrap();
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    assert_eq!(
        proc_inspect::display_arguments(&proc_inspect::read_proc_cmdline(&reg).unwrap()).0,
        "/usr/bin/app --flag=ok"
    );
    assert!(proc_inspect::read_proc_cmdline(&link).is_err());
    assert!(proc_inspect::read_proc_cmdline(base).is_err());
}

#[test]
fn empty_argument_preview_is_bounded_and_never_crosses_identities() {
    use super::proc_inspect::argument_preview;
    use niridesk_process::TargetError;
    use std::cell::Cell;
    let reads = Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Ok(if reads.get() == 1 {
            Vec::new()
        } else {
            b"available".to_vec()
        })
    };
    assert_eq!(argument_preview(|| Ok(()), read).unwrap(), b"available");
    assert_eq!(reads.get(), 2);
    for changed in 1..=4 {
        reads.set(0);
        let mut step = 0;
        let verify = || {
            step += 1;
            if step == changed {
                Err(TargetError::Changed)
            } else {
                Ok(())
            }
        };
        assert!(matches!(
            argument_preview(verify, read),
            Err(TargetError::Changed)
        ));
        assert_eq!(reads.get(), [0, 1, 1, 2][changed - 1]);
    }
    reads.set(0);
    let denied = || {
        reads.set(reads.get() + 1);
        Err(std::io::Error::from_raw_os_error(libc::EACCES))
    };
    assert!(matches!(
        argument_preview(|| Ok(()), denied),
        Err(TargetError::Denied)
    ));
    assert_eq!(reads.get(), 1);
    reads.set(0);
    assert_eq!(
        argument_preview(
            || Ok(()),
            || {
                reads.set(reads.get() + 1);
                Ok(Vec::new())
            }
        )
        .unwrap(),
        b""
    );
    assert_eq!(reads.get(), 2);
}

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn parses_proc_stat_nice_utf8_empty_comm_and_exact_bounds() {
    // Full-length stat line with empty `comm` (`()`) is structurally valid when `nice` is present.
    let empty_comm = "123 () S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 -5 1 0 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(empty_comm), Some(-5));

    // Multi-byte UTF-8 `comm` containing nested parens and embedded `") "` delimiter.
    let utf8_comm = "42 (火狐 (浏览器) 🦀) 后台) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 -20 1 0 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(utf8_comm), Some(-20));

    // Exact trailing `')'` inside `comm` before real `") "`.
    let trailing_paren = "7 (foo)) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0\n";
    assert_eq!(parse_proc_stat_nice(trailing_paren), Some(0));

    // Exact boundary values (-20, 0, 19) and exact 17-field tail ending on nice.
    let exact_tail_min = "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 -20";
    let exact_tail_max = "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 19";
    let one_field_short = "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0";
    assert_eq!(parse_proc_stat_nice(exact_tail_min), Some(-20));
    assert_eq!(parse_proc_stat_nice(exact_tail_max), Some(19));
    assert_eq!(parse_proc_stat_nice(one_field_short), None);

    // Malformed delimiters, missing open paren, inverted parens, non-integer/overflow/OOB nice.
    for bad in [
        "",
        "   ",
        "42 foo) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0\n",
        "42 ) (foo S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0\n",
        "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 -21 1\n",
        "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 20 1\n",
        "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 99999999999999999999 1\n",
        "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 1.5 1\n",
        "9 (x) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 abc 1\n",
    ] {
        assert_eq!(
            parse_proc_stat_nice(bad),
            None,
            "expected None for stat {bad:?}"
        );
    }
}

#[test]
fn parses_malformed_proc_status_uid_overflow_and_bidi_fields() {
    // Invalid first `Uid:` line must be skipped so a subsequent valid `Uid:` line is parsed.
    let recovered = parse_proc_status_fields(
        "Uid:\t1000\tbad\r\nUid:\t4294967296\t0\r\nUid:\t1001\t0\t0\t0\r\n",
    );
    assert!(recovered.has_uid);
    assert_eq!((recovered.uid, recovered.euid), (1001, 0));

    // Empty / negative / overflow numeric fields stay at graceful defaults.
    let malformed = parse_proc_status_fields(
        "\
PPid:\t99999999999999\r\n\
Uid:\t-1\t0\r\n\
Threads:\t-5\r\n\
VmRSS:\t9999999999999999999999999 kB\r\n\
State:\t\u{202E}\x07\x1b   \r\n\
Cpus_allowed_list:\t\u{200B}\u{FEFF}\x00\r\n\
",
    );
    assert_eq!(malformed.ppid, 0);
    assert!(!malformed.has_uid);
    assert_eq!(malformed.threads, 0);
    assert_eq!(malformed.vm_rss_kib, 0);
    assert!(malformed.state.is_empty());
    assert!(malformed.cpus_allowed_list.is_empty());

    // Extreme valid integer bounds and Bidi-stripped text fields.
    let extremes = parse_proc_status_fields(&format!(
        "PPid:\t123 junk\nThreads:\t{}\nVmRSS:\t{} kB\nState:\tR\u{202E} (running)\nCpus_allowed_list:\t0-3\u{200B},8\n",
        u32::MAX,
        u64::MAX
    ));
    assert_eq!(extremes.ppid, 0);
    assert_eq!(extremes.threads, u32::MAX);
    assert_eq!(extremes.vm_rss_kib, u64::MAX);
    assert_eq!(extremes.state, "R (running)");
    assert_eq!(extremes.cpus_allowed_list, "0-3,8");
}

#[test]
fn parses_cgroup_boundaries_utf8_and_fails_closed_on_hostile_v2() {
    assert_eq!(parse_proc_cgroup_path("0::/\n"), "/");
    assert_eq!(
        parse_proc_cgroup_path("0::/user.slice/测试.scope\n"),
        "/user.slice/测试.scope"
    );
    // Double dots inside a segment name (not equal to `..`) remain valid.
    assert_eq!(
        parse_proc_cgroup_path("0::/user.slice/app..v2.scope\n"),
        "/user.slice/app..v2.scope"
    );

    // Exact length limit: 4096 accepted, 4097 rejected.
    let exact_ok = format!("/{}", "a".repeat(4095));
    assert_eq!(exact_ok.len(), 4096);
    assert_eq!(
        parse_proc_cgroup_path(&format!("0::{exact_ok}\n")),
        exact_ok
    );
    let too_long = format!("/{}", "a".repeat(4096));
    assert_eq!(too_long.len(), 4097);
    assert_eq!(parse_proc_cgroup_path(&format!("0::{too_long}\n")), "");

    // Empty v2 line fails closed even if a valid hybrid line follows.
    assert_eq!(
        parse_proc_cgroup_path("0::\n1:name=systemd:/fallback.scope\n"),
        ""
    );
    assert_eq!(
        parse_proc_cgroup_path("0::   \n1:name=systemd:/fallback.scope\n"),
        ""
    );

    // Every canonical Bidi char and control char in cgroup path must be rejected.
    for ch in ALL_17_BIDI {
        assert_eq!(
            parse_proc_cgroup_path(&format!("0::/user.slice/x{ch}y.scope\n")),
            "",
            "must reject Bidi char {ch:?}"
        );
    }
    for ctrl in ['\x00', '\t', '\x1b', '\x7f', '\u{0085}', '\u{009F}'] {
        assert_eq!(
            parse_proc_cgroup_path(&format!("0::/user.slice/x{ctrl}y.scope\n")),
            "",
            "must reject control char {ctrl:?}"
        );
    }

    // Hybrid fallback skips invalid/malformed earlier entries and selects first valid path.
    assert_eq!(
        parse_proc_cgroup_path("malformed\n1:only-two\n2:cpu:relative\n3:pids:/ok.slice\n"),
        "/ok.slice"
    );
    assert_eq!(parse_proc_cgroup_path("malformed\n1:only-two\n"), "");
}

#[test]
fn sanitizes_all_17_bidi_and_control_chars_individually() {
    for ch in ALL_17_BIDI {
        assert!(
            is_bidi_format_char(ch),
            "expected Bidi predicate for {ch:?}"
        );
        let wrapped = format!("proc{ch}name");
        assert_eq!(sanitize_display_text(&wrapped), "procname");
        assert_eq!(sanitize_multiline_text(&wrapped), "procname");
        assert_eq!(sanitize_display_text(&ch.to_string()), "");
        assert_eq!(sanitize_multiline_text(&ch.to_string()), "");
    }

    // Single-line collapses `\t`/`\n`/`\r` into single ASCII spaces and strips C0/C1/DEL.
    assert_eq!(
        sanitize_display_text("  \r\n\t火狐\t\r\n浏览器\u{000B}\u{000C}\u{0085}\x00\x7f🦀  "),
        "火狐 浏览器🦀"
    );
    // Multiline keeps `\n` and `\t` while stripping `\r`, bells, escapes, and C1 controls.
    assert_eq!(
        sanitize_multiline_text("a\r\n\tb\x00\x1b\x7f\u{0085}\u{009F}c"),
        "a\n\tbc"
    );
    // Only controls + whitespace collapses cleanly to empty string.
    assert_eq!(sanitize_display_text("\r\n\t \x00\x07\x1b\x7f\u{202E}"), "");
}
