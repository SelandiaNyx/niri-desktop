//! Unit tests for Omni-Ray `power_modes` file quick-jump, `/proc` list sanitization, and CJK-fair scoring.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicU64;

use niridesk_sys::{NiriWindow, NiriWindowLayout};

use super::file_jump::{
    build_open_path_attempts, is_safe_file_search_root, search_home_files_bounded,
};
use super::fuzzy_score::{extract_acronym, score_text_fuzzy, score_window_fuzzy};
use super::proc_list::{
    MAX_PROC_SCAN_ENTRIES, MAX_PROC_SNAPSHOT_ITEMS, UserProcessEntry,
    filter_cached_user_processes, format_rss_human, is_safe_target_pid, list_user_processes_in,
    sanitize_proc_text,
};
use crate::surfaces::omniray::sanitize::is_bidi_format_char;

fn mk_win(id: u64, title: &str, app_id: &str, focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some(title.to_string()),
        app_id: Some(app_id.to_string()),
        pid: Some(1234),
        workspace_id: Some(1),
        is_focused: focused,
        is_floating: false,
        is_urgent: false,
        focus_timestamp: None,
        layout: NiriWindowLayout::default(),
    }
}

#[test]
fn fuzzy_window_scoring_matches_acronyms_subseq_and_multi_tokens() {
    let vsc = mk_win(1, "Visual Studio Code - main.rs", "code-oss", false);
    let gcr = mk_win(2, "Google Chrome", "google-chrome", false);
    let term = mk_win(3, "Alacritty", "Alacritty", true);

    assert!(score_window_fuzzy(&vsc, "vsc").is_some());
    assert!(score_window_fuzzy(&vsc, "vs main").is_some());
    assert!(score_window_fuzzy(&gcr, "gc").is_some());
    assert!(score_window_fuzzy(&term, "alcr").is_some());
    assert!(score_window_fuzzy(&gcr, "firefox").is_none());

    let exact = score_window_fuzzy(&term, "Alacritty").unwrap();
    let sub = score_window_fuzzy(&term, "alcr").unwrap();
    assert!(exact > sub);
    assert_eq!(extract_acronym("Visual Studio Code"), "vsc");
}

#[test]
fn score_text_fuzzy_treats_cjk_and_ascii_character_lengths_fairly() {
    let cjk_score = score_text_fuzzy("桌面设置面板", "桌面");
    let ascii_score = score_text_fuzzy("deskto", "de");
    assert!(
        (cjk_score - ascii_score).abs() < 1e-9,
        "CJK prefix score ({cjk_score}) must equal ASCII prefix score ({ascii_score}) for identical char counts"
    );

    let procs = vec![
        UserProcessEntry {
            pid: 200,
            name: "firefox".into(),
            cmdline: "firefox".into(),
            rss_kib: 500_000,
            state: 'S',
        },
        UserProcessEntry {
            pid: 300,
            name: "alacritty".into(),
            cmdline: "alacritty".into(),
            rss_kib: 40_000,
            state: 'S',
        },
    ];
    let fuzzy_hits = filter_cached_user_processes(&procs, "ffx", 10);
    assert_eq!(fuzzy_hits.len(), 1);
    assert_eq!(fuzzy_hits[0].name, "firefox");
}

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
    let base = std::env::temp_dir().join(format!("niridesk-omniray-proc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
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

    let all = list_user_processes_in(&base, 42, 1000, "", 20);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].pid, 200);
    assert_eq!(all[0].cmdline, "firefox --private-window");
    assert_eq!(all[1].pid, 300);

    let by_pid = list_user_processes_in(&base, 42, 1000, "300", 20);
    assert_eq!(by_pid.len(), 1);
    assert_eq!(by_pid[0].name, "alacritty");

    assert_eq!(format_rss_human(512), "512 KiB");
    assert_eq!(format_rss_human(2048), "2.0 MiB");
    assert_eq!(format_rss_human(2 * 1024 * 1024), "2.0 GiB");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn proc_list_sanitizes_bidi_control_chars_and_bounds_oversized_status() {
    let base =
        std::env::temp_dir().join(format!("niridesk-omniray-proc-san-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let d = base.join("250");
    fs::create_dir_all(&d).unwrap();
    let padded_status = format!(
        "Name:\tspoof\u{202E}txt\x07\nState:\tR (running)\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t4096 kB\n{}",
        "Z".repeat(32 * 1024)
    );
    fs::write(d.join("status"), padded_status).unwrap();
    fs::write(
        d.join("cmdline"),
        "evil\u{202E}cmd\x1b\0--flag\t\nval",
    )
    .unwrap();

    let hits = list_user_processes_in(&base, 42, 1000, "", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "spooftxt");
    assert_eq!(hits[0].cmdline, "evilcmd --flag val");
    assert_eq!(hits[0].rss_kib, 4096);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn bounded_home_file_search_skips_heavy_dirs_refuses_root_and_honors_cancel() {
    let cancel = AtomicU64::new(7);
    assert!(!is_safe_file_search_root(Path::new("/")));
    assert!(search_home_files_bounded(Path::new("/"), "etc", &cancel, 7, 10).is_empty());

    let base =
        std::env::temp_dir().join(format!("niridesk-omniray-files-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("docs")).unwrap();
    fs::create_dir_all(base.join("node_modules/pkg")).unwrap();
    fs::create_dir_all(base.join("target/debug")).unwrap();
    fs::create_dir_all(base.join(".git/objects")).unwrap();
    fs::write(base.join("docs/notes.md"), "hello").unwrap();
    fs::write(base.join("node_modules/pkg/notes.md"), "skip").unwrap();
    fs::write(base.join("target/debug/notes.md"), "skip").unwrap();
    fs::write(base.join(".git/objects/notes.md"), "skip").unwrap();

    let hits = search_home_files_bounded(&base, "notes", &cancel, 7, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].rel_display, "docs/notes.md");

    let cancelled = search_home_files_bounded(&base, "notes", &cancel, 99, 10);
    assert!(cancelled.is_empty());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn file_search_empty_query_hides_dotfiles_and_respects_max_depth() {
    let cancel = AtomicU64::new(1);
    let base =
        std::env::temp_dir().join(format!("niridesk-omniray-depth-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("a/b/c/d/e/f")).unwrap();
    fs::write(base.join(".hidden"), "h").unwrap();
    fs::write(base.join("visible.txt"), "v").unwrap();
    fs::write(base.join("a/b/c/d/shallow.txt"), "ok").unwrap();
    fs::write(base.join("a/b/c/d/e/f/too_deep.txt"), "no").unwrap();

    let top = search_home_files_bounded(&base, "", &cancel, 1, 10);
    assert!(top.iter().any(|r| r.name == "visible.txt"));
    assert!(!top.iter().any(|r| r.name == ".hidden"));

    let shallow = search_home_files_bounded(&base, "shallow", &cancel, 1, 10);
    assert_eq!(shallow.len(), 1);
    let deep = search_home_files_bounded(&base, "too_deep", &cancel, 1, 10);
    assert!(deep.is_empty());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn fuzzy_window_scoring_handles_empty_query_and_camel_case_acronyms() {
    let focused = mk_win(10, "NiriDeskStudio", "niridesk-studio", true);
    let unfocused = mk_win(11, "NiriDeskStudio", "niridesk-studio", false);
    assert!(
        score_window_fuzzy(&focused, "").unwrap() > score_window_fuzzy(&unfocused, "").unwrap()
    );
    assert_eq!(extract_acronym("NiriDeskStudio"), "nds");
    assert!(score_window_fuzzy(&focused, "nds").is_some());
}

#[test]
fn open_path_attempts_prefer_gio_and_protect_leading_dash_paths() {
    let abs_dash = Path::new("/tmp/-rf --evil");
    let attempts = build_open_path_attempts(abs_dash);
    assert_eq!(attempts[0].0, "gio");
    assert_eq!(
        attempts[0].1,
        vec![
            OsString::from("open"),
            OsString::from("--"),
            abs_dash.as_os_str().to_os_string(),
        ]
    );
    assert_eq!(attempts[1].0, "xdg-open");
    assert_eq!(attempts[1].1, vec![abs_dash.as_os_str().to_os_string()]);

    let rel_dash = Path::new("-rf --evil");
    let rel_attempts = build_open_path_attempts(rel_dash);
    assert_eq!(rel_attempts[0].0, "gio");
    assert_eq!(
        rel_attempts[0].1,
        vec![
            OsString::from("open"),
            OsString::from("--"),
            rel_dash.as_os_str().to_os_string(),
        ]
    );
    assert_eq!(rel_attempts[1].0, "xdg-open");
    assert_eq!(rel_attempts[1].1, vec![OsString::from("./-rf --evil")]);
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
        assert!(is_bidi_format_char(ch), "expected {ch:?} to be flagged as Bidi");
    }
    assert!(!is_bidi_format_char('a'));
    assert!(!is_bidi_format_char('中'));
    let mut dirty = String::from("alpha");
    dirty.extend(all_bidi);
    dirty.push_str("\t\n  beta\x07中");
    assert_eq!(sanitize_proc_text(&dirty), "alpha beta中");

    let base =
        std::env::temp_dir().join(format!("niridesk-omniray-proc-cap-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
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

    let capped_empty = list_user_processes_in(&base, 42, 1000, "", usize::MAX);
    assert_eq!(capped_empty.len(), MAX_PROC_SNAPSHOT_ITEMS);
    assert_eq!(capped_empty[0].pid, (1_000 + total - 1) as i32);
    assert_eq!(capped_empty[0].rss_kib, 999_999);
    assert!(!capped_empty[0].name.chars().any(is_bidi_format_char));
    assert!(
        capped_empty.iter().all(|p| p.rss_kib > 1),
        "lowest-RSS entries must be evicted when snapshot exceeds MAX_PROC_SNAPSHOT_ITEMS"
    );

    let capped_query = list_user_processes_in(&base, 42, 1000, "proc", usize::MAX);
    assert_eq!(capped_query.len(), MAX_PROC_SNAPSHOT_ITEMS);
    assert!(
        capped_query
            .iter()
            .all(|p| !p.name.chars().any(is_bidi_format_char))
    );

    let _ = fs::remove_dir_all(&base);
}
