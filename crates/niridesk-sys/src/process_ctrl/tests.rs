//! Unit tests for `/proc` process inspection parsers and guarded process controls.
//!
//! Covers pure parsing edge cases, protected-PID/self-PID rejection, `pkexec renice` argv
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

#[test]
fn build_pkexec_renice_args_validates_pid_and_range() {
    assert_eq!(
        build_pkexec_renice_args(4321, -5).expect("valid args"),
        vec!["renice", "-n", "-5", "-p", "4321"]
    );
    assert_eq!(
        build_pkexec_renice_args(4321, 19).expect("valid max nice"),
        vec!["renice", "-n", "19", "-p", "4321"]
    );
    assert!(matches!(
        build_pkexec_renice_args(1, 0),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        build_pkexec_renice_args(0, 10),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        build_pkexec_renice_args(4321, -21),
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        build_pkexec_renice_args(4321, 20),
        Err(SystemOpsError::Validation(_))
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

    let child = match std::process::Command::new("sleep")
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
    let base = std::env::temp_dir().join(format!(
        "niridesk-proc-ctrl-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let reg = base.join("cmdline");
    let link = base.join("cmdline-link");
    std::fs::write(&reg, b"/usr/bin/app\0--flag=\xE2\x80\xAEok\x07\0").unwrap();
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    assert_eq!(proc_inspect::read_proc_cmdline(&reg), "/usr/bin/app --flag=ok");
    assert_eq!(proc_inspect::read_proc_cmdline(&link), "");

    let _ = std::fs::remove_dir_all(&base);
}
