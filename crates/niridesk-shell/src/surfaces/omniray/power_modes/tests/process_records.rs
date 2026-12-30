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
    let tmp = PrivateStage::in_runtime("proc").unwrap();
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
    assert!(!format!("{all:?}").contains("private-window"));
    assert!(filter_cached_user_processes(&all, "private-window", 10).is_empty());
    assert!(list_user_processes_in(base, 42, 1000, "private-window", 20).is_empty());
    assert_eq!(all[1].pid, 300);

    let by_pid = list_user_processes_in(base, 42, 1000, "300", 20);
    assert_eq!(by_pid.len(), 1);
    assert_eq!(by_pid[0].name, "alacritty");

    assert_eq!(format_rss_human(Some(512)), "512KiB");
    assert_eq!(format_rss_human(Some(2048)), "2.0MiB");
    assert_eq!(format_rss_human(Some(2 * 1024 * 1024)), "2.0GiB");
}

#[test]
fn proc_list_sanitizes_bidi_control_chars_and_bounds_oversized_status() {
    let tmp = PrivateStage::in_runtime("proc-san").unwrap();
    let base = tmp.path();
    let d = base.join("250");
    fs::create_dir_all(&d).unwrap();
    let padded_status = format!(
        "Name:\tspoof\u{202E}txt\x07\nState:\tR (running)\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t4096 kB\n{}",
        "Z".repeat(32 * 1024)
    );
    fs::write(d.join("status"), &padded_status).unwrap();
    assert!(list_user_processes_in(base, 42, 1000, "", 10).is_empty());
    fs::write(d.join("status"), padded_status.split("ZZ").next().unwrap()).unwrap();
    fs::write(d.join("cmdline"), "evil\u{202E}cmd\x1b\0--flag\t\nval").unwrap();

    let hits = list_user_processes_in(base, 42, 1000, "", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "spooftxt");
    assert!(!format!("{hits:?}").contains("--flag"));
    assert_eq!(hits[0].rss_kib, Some(4096));
}

#[test]
fn proc_list_enforces_snapshot_cap_and_strips_all_17_bidi_format_chars() {
    assert_eq!(MAX_PROC_SCAN_ENTRIES, 8_192);
    assert_eq!(MAX_PROC_SNAPSHOT_ITEMS, 2_048);
    const { assert!(MAX_PROC_SNAPSHOT_ITEMS < MAX_PROC_SCAN_ENTRIES) };

    let all_bidi: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    for ch in all_bidi {
        assert!(
            is_bidi_format_char(ch),
            "expected {ch:?} to be flagged as Bidi"
        );
    }
    assert!(!is_bidi_format_char('a'));
    assert!(!is_bidi_format_char('中'));
    let mut dirty = String::from("alpha");
    dirty.extend(all_bidi);
    dirty.push_str("\t\n  beta\x07中");
    assert_eq!(sanitize_proc_text(&dirty), "alpha beta中");

    let tmp = PrivateStage::in_runtime("proc-cap").unwrap();
    let base = tmp.path();
    let total = MAX_PROC_SNAPSHOT_ITEMS + 25;
    for idx in 0..total {
        let pid = 1_000 + idx;
        let d = base.join(pid.to_string());
        fs::create_dir_all(&d).unwrap();
        let rss = if idx == total - 1 {
            999_999
        } else if idx < 25 {
            1
        } else {
            100 + idx
        };
        let status = format!(
            "Name:\tproc{idx}\u{202E}\u{2066}\nState:\tS (sleeping)\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t{rss} kB\n"
        );
        fs::write(d.join("status"), status).unwrap();
        fs::write(d.join("cmdline"), format!("proc{idx}\0--arg")).unwrap();
    }

    let capped_empty = list_user_processes_in(base, 42, 1000, "", usize::MAX);
    assert_eq!(capped_empty.len(), MAX_PROC_SNAPSHOT_ITEMS);
    assert_eq!(capped_empty[0].pid, (1_000 + total - 1) as i32);
    assert_eq!(capped_empty[0].rss_kib, Some(999_999));
    assert!(!capped_empty[0].name.chars().any(is_bidi_format_char));
    assert!(
        capped_empty.iter().all(|p| p.rss_kib > Some(1)),
        "lowest-RSS entries must be evicted when snapshot exceeds MAX_PROC_SNAPSHOT_ITEMS"
    );

    let capped_query = list_user_processes_in(base, 42, 1000, "proc", usize::MAX);
    assert_eq!(capped_query.len(), MAX_PROC_SNAPSHOT_ITEMS);
    assert!(
        capped_query
            .iter()
            .all(|p| !p.name.chars().any(is_bidi_format_char))
    );

    // A low-RSS match must survive the worker cap on an explicit query.
    assert!(!capped_empty.iter().any(|p| p.pid == 1000));
    assert_eq!(
        list_user_processes_in(base, 42, 1000, "1000", 1)[0].pid,
        1000
    );
}

#[test]
fn proc_list_handles_malformed_entries_truncation_and_ranking_tiers() {
    let tmp = PrivateStage::in_runtime("proc-malformed").unwrap();
    assert!(list_user_processes_in(tmp.path(), 42, 1000, "", 0).is_empty());
    assert!(list_user_processes_in(&tmp.path().join("nope"), 42, 1000, "", 10).is_empty());

    for bad_dir in ["self", "123x", "99999999999999999999"] {
        let d = tmp.path().join(bad_dir);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("status"), "Name:\tbad\nUid:\t1000\n").unwrap();
    }
    let write_proc = |pid: &str, status: &[u8], cmdline: Option<&[u8]>| {
        let d = tmp.path().join(pid);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("status"), status).unwrap();
        if let Some(cmd) = cmdline {
            fs::write(d.join("cmdline"), cmd).unwrap();
        }
    };
    write_proc("50", b"", None);
    write_proc("51", b"Name:\tno_uid\nState:\tS\n", None);
    write_proc("52", b"Uid:\t1000\nState:\tS\n", None);
    write_proc("53", "Name:\t\u{202E}\x07\nUid:\t1000\n".as_bytes(), None);
    write_proc(
        "60",
        b"Name:\tvalid\xff\nUid:\t1000\nVmRSS:\tabc kB\n",
        None,
    );
    let long_cmd = "x".repeat(600);
    write_proc(
        "61",
        b"Name:\tlongcmd\nState:\tR\nUid:\t1000\nVmRSS:\t2048 kB\n",
        Some(long_cmd.as_bytes()),
    );

    let list = list_user_processes_in(tmp.path(), 42, 1000, "", 10);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].pid, 61);
    assert_eq!(list[0].rss_kib, Some(2048));
    assert_eq!(list[1].pid, 60);
    assert_eq!(list[1].state, '?');
    assert_eq!(list[1].rss_kib, None);

    let mk = |pid, name: &str, rss_kib| UserProcessEntry {
        target: None,
        pid,
        name: name.into(),
        rss_kib: Some(rss_kib),
        state: 'S',
    };
    let snap = vec![
        mk(100, "z_cmd", 9999),
        mk(101, "xfooy", 9999),
        mk(102, "foobar", 9999),
        mk(103, "foo", 9999),
        mk(10, "exact_pid_win", 1),
        mk(104, "prefix_pid", 1),
        mk(105, "tie_high", 500),
        mk(104, "tie_low", 500),
    ];
    assert!(filter_cached_user_processes(&snap, "", 0).is_empty());
    assert!(filter_cached_user_processes(&[], "foo", 10).is_empty());
    let by_foo = filter_cached_user_processes(&snap, "  FOO  ", 10);
    let names: Vec<&str> = by_foo.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["foo", "foobar", "xfooy"]);
    let by_pid = filter_cached_user_processes(&snap, "10", 10);
    assert_eq!(by_pid[0].pid, 10);
    let tied = filter_cached_user_processes(&snap[6..], "tie", 10);
    assert_eq!(tied[0].pid, 104);
}

#[test]
fn missing_unknown_and_measured_zero_rss_are_not_interchangeable() {
    let tmp = PrivateStage::in_runtime("proc-rss").unwrap();
    for (pid, field) in [
        ("301", "VmRSS:\t0 kB\n"),
        ("302", "VmRSS:\t1 MB\n"),
        ("303", "VmRSS:\t1 kB plus\n"),
        ("304", "VmRSS:\t1 kB\nVmRSS:\t0 kB\n"),
        ("305", "Uid:\t1000\n"),
        ("306", ""),
    ] {
        let dir = tmp.path().join(pid);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("status"),
            format!("Name:\tname\nUid:\t1000\n{field}"),
        )
        .unwrap();
    }
    let list = list_user_processes_in(tmp.path(), 42, 1000, "", 10);
    assert_eq!(
        list.iter().map(|row| row.pid).collect::<Vec<_>>(),
        [301, 302, 303, 306]
    );
    assert_eq!(list[0].rss_kib, Some(0));
    assert!(list[1..].iter().all(|row| row.rss_kib.is_none()));
    assert_eq!(format_rss_human(None), "-");
}

#[test]
fn cancellation_discards_partial_results_and_never_follows_swapped_status() {
    use std::{cell::Cell, os::unix::fs::symlink};
    let tmp = PrivateStage::in_runtime("proc-cancel").unwrap();
    for id in ["31", "32", "33"] {
        let dir = tmp.path().join(id);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("status"), "Name:\tfixture\nUid:\t1000\n").unwrap();
    }
    let steps = Cell::new(0);
    let rows = super::super::proc_list::scan(tmp.path(), 42, 1000, "31", 10, || {
        steps.set(steps.get() + 1);
        steps.get() <= 2
    });
    assert!(rows.is_empty());
    assert_eq!(steps.get(), 3);
    fs::remove_file(tmp.path().join("31/status")).unwrap();
    symlink("../32/status", tmp.path().join("31/status")).unwrap();
    assert!(list_user_processes_in(tmp.path(), 42, 1000, "31", 10).is_empty());
}
