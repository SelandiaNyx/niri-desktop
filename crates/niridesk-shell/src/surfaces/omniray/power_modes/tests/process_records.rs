//! Omni-Ray procfs fixtures exercise filtering and metadata bounds without trying
//! to control any real PIDs. Synthetic records must always remain read-only.
use super::*;

#[test]
fn safe_target_pid_guard_blocks_init_self_and_foreign_uid() {
    assert!(!is_safe_target_pid(0, 500, 1000, 1000));
    assert!(!is_safe_target_pid(-5, 500, 1000, 1000));
    assert!(!is_safe_target_pid(1, 500, 1000, 1000));
    assert!(!is_safe_target_pid(500, 500, 1000, 1000));
    assert!(!is_safe_target_pid(700, 500, 0, 1000));
    assert!(is_safe_target_pid(700, 500, 1000, 1000));
}

#[test]
fn list_user_processes_in_filters_mock_proc_by_uid_and_excludes_protected_pids() {
    let tmp = TempDir::new("proc");
    let base = tmp.path();
    let mk_proc = |pid: &str, name: &str, uid: u32, rss: u64, cmd: &str| {
        let d = base.join(pid);
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("status"),
            format!(
                "Name:\t{name}\nState:\tS (sleeping)\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmRSS:\t{rss} kB\n"
            ),
        )
        .unwrap();
        fs::write(d.join("cmdline"), cmd).unwrap();
    };

    mk_proc("1", "systemd", 1000, 20000, "/sbin/init");
    mk_proc("42", "niridesk-shell", 1000, 180000, "niridesk-shell");
    mk_proc("100", "root-daemon", 0, 50000, "/usr/bin/rootd");
    mk_proc("200", "firefox", 1000, 512000, "firefox\0--private-window");
    mk_proc("300", "alacritty", 1000, 48000, "alacritty");

    let all = list_user_processes_in(base, 42, 1000, "", 20);
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|entry| entry.target.is_none()));
    assert_eq!(all[0].pid, 200);
    assert_eq!(all[0].cmdline, "firefox --private-window");
    assert_eq!(all[1].pid, 300);

    let by_pid = list_user_processes_in(base, 42, 1000, "300", 20);
    assert_eq!(by_pid.len(), 1);
    assert_eq!(by_pid[0].name, "alacritty");

    assert_eq!(format_rss_human(512), "512KiB");
    assert_eq!(format_rss_human(2048), "2.0MiB");
    assert_eq!(format_rss_human(2 * 1024 * 1024), "2.0GiB");
}

#[test]
fn proc_list_sanitizes_bidi_control_chars_and_bounds_oversized_status() {
    let tmp = TempDir::new("proc-san");
    let base = tmp.path();
    let d = base.join("250");
    fs::create_dir_all(&d).unwrap();
    let padded_status = format!(
        "Name:\tspoof\u{202E}txt\x07\nState:\tR (running)\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t4096 kB\n{}",
        "Z".repeat(32 * 1024)
    );
    fs::write(d.join("status"), padded_status).unwrap();
    fs::write(d.join("cmdline"), "evil\u{202E}cmd\x1b\0--flag\t\nval").unwrap();

    let hits = list_user_processes_in(base, 42, 1000, "", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "spooftxt");
    assert_eq!(hits[0].cmdline, "evilcmd --flag val");
    assert_eq!(hits[0].rss_kib, 4096);
}
