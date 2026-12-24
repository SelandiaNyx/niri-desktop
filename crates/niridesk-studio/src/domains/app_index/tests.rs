//! Pure-Rust regression tests for `app_index/` search ranking, wrapper stripping, and isolation.

use std::path::PathBuf;

use niridesk_sys::{DesktopAppEntry, ProcessEntry};

use super::exec_parsing::extract_desktop_exec_binary;
use super::{DesktopAppIndex, score_search_match};

fn make_app(id: &str, name_en: &str, exec_argv: &[&str], icon: Option<&str>) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: name_en.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: icon.map(str::to_string),
        exec_raw: exec_argv.join(" "),
        exec_argv: exec_argv.iter().map(|s| (*s).to_string()).collect(),
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn make_proc(pid: i32, name: &str, cmdline: &str) -> ProcessEntry {
    ProcessEntry {
        pid,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: name.to_string(),
        cmdline: cmdline.to_string(),
        cpu_percent: 0.0,
        rss_kib: 0,
        pss_kib: None,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    }
}

#[test]
fn search_scoring_ranks_exact_prefix_boundary_substring_and_rejects_missing_tokens() {
    assert_eq!(score_search_match("   ", &["Chrome"], &[]), Some(0));

    let exact = score_search_match("chrome", &["chrome"], &[]).unwrap();
    let prefix = score_search_match("chrome", &["chromium"], &[]).unwrap_or(0);
    let prefix_real = score_search_match("chr", &["chrome"], &[]).unwrap();
    let boundary = score_search_match("chr", &["google-chrome"], &[]).unwrap();
    let substring = score_search_match("rom", &["google-chrome"], &[]).unwrap();
    let secondary = score_search_match("rom", &["browser"], &["google-chrome"]).unwrap();

    assert_eq!(exact, 120);
    assert_eq!(prefix, 0);
    assert!(prefix_real > boundary);
    assert!(boundary > substring);
    assert!(substring > secondary);
    assert_eq!(
        score_search_match("chrome missing", &["google-chrome"], &["browser"]),
        None
    );
}

#[test]
fn exec_parsing_strips_wrappers_and_cli_utilities_never_hijack_desktop_apps() {
    let argv = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "igpu", "--", "/usr/bin/alacritty"])),
        Some(("alacritty".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "dgpu", "/usr/bin/steam"])),
        Some(("steam".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&[
            "env",
            "FOO=bar",
            "gamemoderun",
            "libreoffice",
            "--writer",
            "%U"
        ])),
        Some(("libreoffice".to_string(), true))
    );

    let apps = vec![
        make_app("waydroid.desktop", "Waydroid", &["waydroid"], Some("waydroid")),
        make_app(
            "waydroid.com.android.chrome.desktop",
            "Android Chrome",
            &["waydroid", "app", "launch", "com.android.chrome"],
            Some("android-chrome"),
        ),
        make_app(
            "google-chrome.desktop",
            "Google Chrome",
            &["/usr/bin/google-chrome-stable"],
            Some("google-chrome"),
        ),
    ];
    let idx = DesktopAppIndex::from_apps(&apps);

    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(10, "waydroid", "/usr/bin/waydroid")),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            11,
            "google-chrome",
            "/opt/google/chrome/chrome"
        )),
        Some("google-chrome.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            12,
            "chrome",
            "com.android.chrome --flag"
        )),
        Some("waydroid.com.android.chrome.desktop")
    );
    // CLI utilities mentioning app paths in their arguments MUST NOT match desktop apps.
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(20, "rg", "rg waydroid /var/lib/waydroid")),
        None
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            21,
            "nvim",
            "nvim /opt/google/chrome/chrome.conf"
        )),
        None
    );
}
