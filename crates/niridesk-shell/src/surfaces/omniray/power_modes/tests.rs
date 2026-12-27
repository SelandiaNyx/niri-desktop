//! Unit tests for Omni-Ray `power_modes` file quick-jump, `/proc` list sanitization, and CJK-fair scoring.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_sys::{NiriWindow, NiriWindowLayout};

use super::file_jump::{
    build_open_path_attempts, is_safe_file_search_root, resolve_opener_in_path,
    search_home_files_bounded, should_skip_dir_name,
};
use super::fuzzy_score::{extract_acronym, score_text_fuzzy, score_window_fuzzy};
use super::proc_list::{
    MAX_PROC_SCAN_ENTRIES, MAX_PROC_SNAPSHOT_ITEMS, UserProcessEntry,
    filter_cached_user_processes, format_rss_human, is_safe_target_pid, list_user_processes_in,
    sanitize_proc_text,
};
use crate::surfaces::omniray::sanitize::is_bidi_format_char;

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory unique per process and sequence counter.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-al20-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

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

    assert_eq!(format_rss_human(512), "512KiB");
    assert_eq!(format_rss_human(2048), "2.0MiB");
    assert_eq!(format_rss_human(2 * 1024 * 1024), "2.0GiB");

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

#[test]
fn sanitize_proc_text_exhaustive_bidi_17_controls_65_and_unicode_ws_18() {
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_proc_text(&format!("a{ch}b")), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_proc_text(&ch.to_string()), "", "bidi solo {ch:?}");
    }

    let mut ctrl_count = 0usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        // Check `is_whitespace()` before `is_control()` so `\t`, `\n`, `\x0B`, `\x0C`, `\r`,
        // and `\u{0085}` collapse to `' '` instead of fusing adjacent words.
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(sanitize_proc_text(&format!("a{ch}b")), expected, "ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    let ws_18: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    // All 18 non-ASCII non-control Unicode whitespace chars (including U+2028 and U+2029)
    // collapse to `' '` between tokens and trim at edges.
    for ws in ws_18 {
        assert!(ws.is_whitespace() && !ws.is_control());
        assert_eq!(sanitize_proc_text(&format!("a{ws}b")), "a b", "ws {ws:?}");
        assert_eq!(sanitize_proc_text(&ws.to_string()), "", "ws solo {ws:?}");
    }

    assert_eq!(sanitize_proc_text(""), "");
    assert_eq!(sanitize_proc_text("   \t\r\n  "), "");
    assert_eq!(sanitize_proc_text("  foo   \t\n  bar  "), "foo bar");
}

#[test]
fn safe_target_pid_and_format_rss_human_boundaries() {
    assert!(!is_safe_target_pid(i32::MIN, 500, 1000, 1000));
    assert!(!is_safe_target_pid(-1, 500, 1000, 1000));
    assert!(!is_safe_target_pid(0, 500, 1000, 1000));
    assert!(!is_safe_target_pid(1, 500, 1000, 1000));
    assert!(is_safe_target_pid(2, 500, 1000, 1000));
    assert!(is_safe_target_pid(2, 1, 0, 0));
    assert!(is_safe_target_pid(i32::MAX, 500, 1000, 1000));
    assert!(!is_safe_target_pid(i32::MAX, i32::MAX as u32, 1000, 1000));
    assert!(!is_safe_target_pid(700, 500, u32::MAX, 1000));

    assert_eq!(format_rss_human(0), "0KiB");
    assert_eq!(format_rss_human(1023), "1023KiB");
    assert_eq!(format_rss_human(1024), "1.0MiB");
    assert_eq!(format_rss_human(1536), "1.5MiB");
    assert_eq!(format_rss_human(1024 * 1024 - 1), "1024.0MiB");
    assert_eq!(format_rss_human(1024 * 1024), "1.0GiB");
    assert!(format_rss_human(u64::MAX).ends_with("GiB"));
}

#[test]
fn fuzzy_score_boundaries_cjk_fairness_and_unicode_expansion() {
    assert_eq!(extract_acronym(""), "");
    assert_eq!(extract_acronym("---...  \u{202E}\x07"), "");
    assert_eq!(extract_acronym("foo_bar-baz.qux"), "fbbq");
    assert_eq!(extract_acronym("HTTPServer"), "h");
    assert_eq!(extract_acronym("v2Beta"), "v");
    assert_eq!(extract_acronym("CaféLatte"), "cl");
    assert_eq!(extract_acronym("a\u{202E}b\x07c"), "abc");

    assert_eq!(score_text_fuzzy("", "a"), 0.0);
    assert_eq!(score_text_fuzzy("alpha", ""), 0.0);
    assert_eq!(score_text_fuzzy("AlPhA", "alpha"), 245.0);
    assert_eq!(score_text_fuzzy("ab", "z"), 0.0);
    assert_eq!(score_text_fuzzy("abcdef", "zy"), 0.0);

    let p40 = format!("ab{}", "x".repeat(40));
    let p60 = format!("ab{}", "x".repeat(60));
    assert!((score_text_fuzzy(&p40, "ab") - 179.0).abs() < 1e-9);
    assert_eq!(score_text_fuzzy(&p40, "ab"), score_text_fuzzy(&p60, "ab"));

    let wb40 = format!("{} hit", "w".repeat(39));
    let wb60 = format!("{} hit", "w".repeat(59));
    assert!((score_text_fuzzy(&wb40, "hit") - 153.0).abs() < 1e-9);
    assert_eq!(score_text_fuzzy(&wb40, "hit"), score_text_fuzzy(&wb60, "hit"));

    let mid40 = format!("{}hit", "w".repeat(40));
    let mid60 = format!("{}hit", "w".repeat(60));
    assert!((score_text_fuzzy(&mid40, "hit") - 100.0).abs() < 1e-9);
    assert_eq!(score_text_fuzzy(&mid40, "hit"), score_text_fuzzy(&mid60, "hit"));

    // CJK character-count fairness for word-boundary and mid-word offsets.
    assert!((score_text_fuzzy("甲乙 丙丁", "丙丁") - score_text_fuzzy("ab cd", "cd")).abs() < 1e-9);
    assert!((score_text_fuzzy("甲乙丙丁", "丙丁") - score_text_fuzzy("abcd", "cd")).abs() < 1e-9);
    // Long contiguous subsequence clamps at 82.0.
    assert_eq!(score_text_fuzzy("a_b_c_d_e_f_g_h", "abcdefgh"), 82.0);
    // Case expansion (İ -> i\u{307}, ẞ -> ß) must never panic on slicing.
    assert!(score_text_fuzzy("İstanbul", "i\u{307}").is_finite());
    assert!(score_text_fuzzy("ẞtest", "ß").is_finite());

    let empty_win = NiriWindow {
        id: 99,
        title: None,
        app_id: None,
        pid: None,
        workspace_id: None,
        is_focused: false,
        is_floating: false,
        is_urgent: false,
        focus_timestamp: None,
        layout: NiriWindowLayout::default(),
    };
    assert_eq!(score_window_fuzzy(&empty_win, "  \t\n "), Some(1.0));
    assert_eq!(score_window_fuzzy(&empty_win, "code"), None);

    let vsc_off = mk_win(20, "Visual Studio Code", "code-oss", false);
    let vsc_on = mk_win(21, "Visual Studio Code", "code-oss", true);
    assert!(score_window_fuzzy(&vsc_off, "vsc nope").is_none());
    assert!((score_window_fuzzy(&vsc_on, "vsc").unwrap() - score_window_fuzzy(&vsc_off, "vsc").unwrap() - 8.0).abs() < 1e-9);
}

#[test]
fn file_jump_root_skip_dirs_symlinks_hidden_and_non_utf8_paths() {
    for bad in [
        "",
        ".",
        "docs",
        "./docs",
        "/",
        "/.",
        "/..",
        "/./..",
        "/home/user/..",
    ] {
        assert!(!is_safe_file_search_root(Path::new(bad)), "bad root {bad:?}");
    }
    assert!(is_safe_file_search_root(Path::new("/tmp/safe-root")));

    for skip in [
        ".git", "target", "node_modules", ".cache", ".cargo", ".rustup", "__pycache__", ".venv",
        ".npm", ".gradle", ".m2", "Trash",
    ] {
        assert!(should_skip_dir_name(skip), "expected skip for {skip}");
    }
    for keep in [".GIT", "Target", "trash", "docs", ""] {
        assert!(!should_skip_dir_name(keep), "expected keep for {keep}");
    }

    let cancel = AtomicU64::new(3);
    let tmp = TempDir::new("filejump");
    assert!(search_home_files_bounded(tmp.path(), "a", &cancel, 3, 0).is_empty());
    assert!(search_home_files_bounded(&tmp.path().join("missing"), "a", &cancel, 3, 10).is_empty());

    let plain_file = tmp.path().join("not_a_dir.txt");
    fs::write(&plain_file, "abc").unwrap();
    assert!(search_home_files_bounded(&plain_file, "a", &cancel, 3, 10).is_empty());

    fs::create_dir_all(tmp.path().join(".hidden_dir")).unwrap();
    fs::write(tmp.path().join(".hidden_dir/secret_note.txt"), "12345").unwrap();
    fs::create_dir_all(tmp.path().join("alpha")).unwrap();
    fs::write(tmp.path().join("alpha/report.txt"), "hello!").unwrap();
    let _ = symlink(&plain_file, tmp.path().join("link_report.txt"));
    let _ = symlink(tmp.path(), tmp.path().join("loop_dir"));

    let empty_q = search_home_files_bounded(tmp.path(), "", &cancel, 3, 10);
    assert!(empty_q.iter().all(|r| !r.name.starts_with("link_") && r.name != "loop_dir"));
    assert!(empty_q.iter().all(|r| !r.name.starts_with('.')));
    assert_eq!(empty_q.iter().find(|r| r.name == "alpha").unwrap().size_bytes, 0);
    assert_eq!(empty_q.iter().find(|r| r.name == "not_a_dir.txt").unwrap().size_bytes, 3);

    let hidden_hits = search_home_files_bounded(tmp.path(), "secret_note", &cancel, 3, 10);
    assert_eq!(hidden_hits.len(), 1);
    assert_eq!(hidden_hits[0].rel_display, ".hidden_dir/secret_note.txt");
    assert_eq!(hidden_hits[0].size_bytes, 5);

    let limited = search_home_files_bounded(tmp.path(), "report", &cancel, 3, 1);
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].rel_display, "alpha/report.txt");

    let non_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"-bad\xff"));
    let att = build_open_path_attempts(non_utf8);
    assert_eq!(att[0].1[1], OsString::from("--"));
    assert_eq!(att[1].1[0].as_os_str().as_bytes(), b"./-bad\xff");
    let empty_att = build_open_path_attempts(Path::new(""));
    assert_eq!(empty_att[1].1[0], OsString::from(""));
}

#[test]
fn proc_list_handles_malformed_entries_truncation_and_ranking_tiers() {
    let tmp = TempDir::new("proc-malformed");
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
    write_proc("60", b"Name:\tvalid\xff\nUid:\t1000\nVmRSS:\tabc kB\n", None);
    let long_cmd = "x".repeat(600);
    write_proc(
        "61",
        b"Name:\tlongcmd\nState:\tR\nUid:\t1000\nVmRSS:\t2048 kB\n",
        Some(long_cmd.as_bytes()),
    );

    let list = list_user_processes_in(tmp.path(), 42, 1000, "", 10);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].pid, 61);
    assert_eq!(list[0].cmdline.len(), 512);
    assert_eq!(list[1].pid, 60);
    assert_eq!(list[1].state, '?');
    assert_eq!(list[1].rss_kib, 0);
    assert_eq!(list[1].cmdline, "");

    let mk = |pid, name: &str, cmdline: &str, rss_kib| UserProcessEntry {
        pid,
        name: name.into(),
        cmdline: cmdline.into(),
        rss_kib,
        state: 'S',
    };
    let snap = vec![
        mk(100, "z_cmd", "foo-worker", 9999),
        mk(101, "xfooy", "none", 9999),
        mk(102, "foobar", "none", 9999),
        mk(103, "foo", "none", 9999),
        mk(10, "exact_pid_win", "none", 1),
        mk(104, "prefix_pid", "none", 1),
        mk(105, "tie_high", "none", 500),
        mk(104, "tie_low", "none", 500),
    ];
    assert!(filter_cached_user_processes(&snap, "", 0).is_empty());
    assert!(filter_cached_user_processes(&[], "foo", 10).is_empty());
    let by_foo = filter_cached_user_processes(&snap, "  FOO  ", 10);
    let names: Vec<&str> = by_foo.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["foo", "foobar", "xfooy", "z_cmd"]);
    let by_pid = filter_cached_user_processes(&snap, "10", 10);
    assert_eq!(by_pid[0].pid, 10);
    let tied = filter_cached_user_processes(&snap[6..], "tie", 10);
    assert_eq!(tied[0].pid, 104);
}

#[test]
fn opener_rejects_c1_and_bidi_and_proc_uses_euid_and_sanitizes_state() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("opener-euid");
    let exe_dir = tmp.path().join("bin");
    fs::create_dir_all(&exe_dir).unwrap();
    let exe = exe_dir.join("gio");
    fs::write(&exe, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(resolve_opener_in_path("gio", Some(exe_dir.as_os_str())), Some(exe));
    for ch in ALL_17_BIDI.into_iter().chain('\u{0080}'..='\u{009F}') {
        assert!(resolve_opener_in_path(&format!("gio{ch}"), Some(exe_dir.as_os_str())).is_none());
        let bad_dir = tmp.path().join(format!("b{ch}"));
        fs::create_dir_all(&bad_dir).unwrap();
        let bad_exe = bad_dir.join("gio");
        fs::write(&bad_exe, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&bad_exe, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(resolve_opener_in_path("gio", Some(bad_dir.as_os_str())).is_none());
    }
    let mixed = std::ffi::OsStr::from_bytes(b"/tmp/bad\xe2\x80\xae\xff");
    assert!(resolve_opener_in_path("gio", Some(mixed)).is_none());

    let p = tmp.path().join("proc");
    for (pid, status) in [
        ("70", "Name:\tsetuid\nState:\tR\nUid:\t1000\t0\t1000\t1000\n"),
        ("71", "Name:\tbad_euid\nState:\tR\nUid:\t1000\txxx\t1000\t1000\n"),
        ("72", "Name:\tclean_st\nState:\t\u{202E}\x07R (running)\nUid:\t1001\t1000\t1000\t1000\n"),
        ("73", "Name:\tempty_st\nState:\t\u{202E}\x07\nUid:\t1000\n"),
    ] {
        let d = p.join(pid);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("status"), status).unwrap();
    }
    let hits = list_user_processes_in(&p, 42, 1000, "", 10);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].pid, 72);
    assert_eq!(hits[0].state, 'R');
    assert_eq!(hits[1].pid, 73);
    assert_eq!(hits[1].state, '?');
}
