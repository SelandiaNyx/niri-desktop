//! Pure unit tests for `autostart_and_pacman::helpers`.
//!
//! - **Owns**: Exhaustive boundary tests for whitespace-first Bidi(17)/control(65)/Unicode-ws
//!   sanitization, scalar truncation limits, autostart and package filtering/sorting/ranking,
//!   tooltip/subtext/toast formatting, and package origin badge descriptors.
//! - **Does NOT own**: Live GTK rendering, `env::set_var`, or `niridesk-sys` filesystem mutations.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AutostartEntry, InstalledPackageInfo};

use super::super::super::shared::{PkgBrowserTab, PkgSortMode};
use super::helpers::{
    MAX_DESKTOP_ID_CHARS, MAX_ENTRY_NAME_CHARS, MAX_PKG_DESC_CHARS, MAX_PKG_NAME_CHARS,
    MAX_PKG_VERSION_CHARS, MAX_SUBTEXT_CHARS, MAX_TOOLTIP_FIELD_CHARS, autostart_subtext,
    autostart_toggle_toast, autostart_tooltip, filter_and_sort_autostart_entries,
    filter_and_sort_packages, package_origin_badge_spec, package_tooltip, sanitize_display_text,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative 18 Unicode whitespace characters spanning ASCII, C1, and General Punctuation.
const UNICODE_WS_18: [char; 18] = [
    '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2002}', '\u{2003}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

fn sample_autostart(
    desktop_id: &str,
    name: &str,
    comment: &str,
    exec: &str,
    override_path: Option<&str>,
) -> AutostartEntry {
    AutostartEntry {
        desktop_id: desktop_id.to_string(),
        name: name.to_string(),
        comment: comment.to_string(),
        icon: None,
        exec: exec.to_string(),
        enabled: true,
        is_system_provided: false,
        restriction: None,
        review: None,
        can_undo: false,
        user_override_path: override_path.map(PathBuf::from),
        source_path: PathBuf::from(format!("/xdg/sys/autostart/{desktop_id}")),
    }
}

fn sample_pkg(
    name: &str,
    version: &str,
    description: &str,
    size: u64,
    explicit: bool,
    foreign: bool,
    orphan: bool,
) -> InstalledPackageInfo {
    InstalledPackageInfo {
        name: name.to_string(),
        version: version.to_string(),
        description: description.to_string(),
        installed_size_bytes: size,
        explicit,
        foreign,
        orphan,
    }
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_chars() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("pre{ch}post");
        assert_eq!(sanitize_display_text(&wrapped, 64), "prepost", "ch={ch:?}");
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 64),
            "",
            "only ch={ch:?}"
        );
    }

    let mut all_bidi = String::from("Alpha");
    all_bidi.extend(ALL_17_BIDI);
    all_bidi.push_str("Beta");
    assert_eq!(sanitize_display_text(&all_bidi, 64), "AlphaBeta");
}

#[test]
fn sanitize_display_text_handles_all_65_c0_del_c1_controls() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let wrapped = format!("a{ch}b");
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(sanitize_display_text(&wrapped, 16), expected, "ch={ch:?}");
    }
    assert_eq!(seen, 65);
}

#[test]
fn sanitize_display_text_collapses_all_18_unicode_whitespace_chars() {
    for ch in UNICODE_WS_18 {
        assert!(ch.is_whitespace(), "expected whitespace for {ch:?}");
        let wrapped = format!("tok1{ch}{ch}tok2");
        assert_eq!(
            sanitize_display_text(&wrapped, 32),
            "tok1 tok2",
            "ws={ch:?}"
        );
        let leading_trailing = format!("{ch}only{ch}");
        assert_eq!(
            sanitize_display_text(&leading_trailing, 32),
            "only",
            "trim ws={ch:?}"
        );
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 32),
            "",
            "ws-only={ch:?}"
        );
    }
}

#[test]
fn sanitize_display_text_collapses_whitespace_and_truncates_at_scalar_boundaries() {
    let dirty = "  Alpha\r\n\t\u{202E}Beta\u{0007}\u{2066}  \u{00A0}Gamma\u{061C}\u{200F}\n ";
    assert_eq!(sanitize_display_text(dirty, 64), "Alpha Beta Gamma");

    assert_eq!(sanitize_display_text("Hello   World", 7), "Hello…");
    assert_eq!(sanitize_display_text("Hi there", 4), "Hi…");
    assert_eq!(
        sanitize_display_text("Hello World  \r\n\t\u{202E}", 11),
        "Hello World"
    );
    assert_eq!(sanitize_display_text("Anything", 0), "");
    assert_eq!(sanitize_display_text("", 0), "");
    assert_eq!(sanitize_display_text("", 16), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");

    // Multi-byte UTF-8 scalars (CJK + emoji) must never panic or split a code point.
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");

    // `usize::MAX` capacity calculation must not overflow.
    assert_eq!(sanitize_display_text("safe", usize::MAX), "safe");
}

#[test]
fn filter_and_sort_autostart_entries_ranks_search_and_sorts_case_insensitively() {
    let entries = vec![
        sample_autostart("z.desktop", "zeta", "sync daemon", "zeta --daemon", None),
        sample_autostart("a2.desktop", "Alpha", "second", "alpha2", None),
        sample_autostart("a1.desktop", "alpha", "first", "alpha1", None),
        sample_autostart("b.desktop", "Beta", "helper for alpha", "beta", None),
    ];

    let all = filter_and_sort_autostart_entries(&entries, "");
    let all_ids: Vec<&str> = all.iter().map(|(_, e)| e.desktop_id.as_str()).collect();
    assert_eq!(
        all_ids,
        vec!["a1.desktop", "a2.desktop", "b.desktop", "z.desktop"]
    );

    // Whitespace-only query behaves identically to empty query (no score ranking).
    let ws = filter_and_sort_autostart_entries(&entries, " \t\n\u{00A0} ");
    let ws_ids: Vec<&str> = ws.iter().map(|(_, e)| e.desktop_id.as_str()).collect();
    assert_eq!(ws_ids, all_ids);

    let searched = filter_and_sort_autostart_entries(&entries, "alpha");
    let searched_ids: Vec<&str> = searched.iter().map(|(_, e)| e.desktop_id.as_str()).collect();
    assert_eq!(searched_ids.len(), 3);
    assert_eq!(searched_ids.last(), Some(&"b.desktop"));

    assert!(filter_and_sort_autostart_entries(&entries, "no-such-match-xyz").is_empty());
    assert!(filter_and_sort_autostart_entries(&[], "alpha").is_empty());
}

#[test]
fn filter_and_sort_autostart_entries_matches_exec_and_desktop_id_fields() {
    let entries = vec![
        sample_autostart("org.example.sync.desktop", "Sync", "desc", "run-sync", None),
        sample_autostart("tool.desktop", "Tool", "other", "my-custom-flag", None),
    ];

    let by_id = filter_and_sort_autostart_entries(&entries, "example.sync");
    assert_eq!(by_id.len(), 1);
    assert_eq!(by_id[0].1.desktop_id, "org.example.sync.desktop");

    let by_exec = filter_and_sort_autostart_entries(&entries, "custom-flag");
    assert_eq!(by_exec.len(), 1);
    assert_eq!(by_exec[0].1.desktop_id, "tool.desktop");
}

#[test]
fn filter_and_sort_packages_respects_tab_filters_sort_modes_and_u64_size_extremes() {
    let pkgs = vec![
        sample_pkg("ripgrep", "14.0", "fast grep", 4_000, true, false, false),
        sample_pkg("yay-bin", "12.3", "aur helper", 9_000, true, true, false),
        sample_pkg("old-lib", "1.0", "unused dep", 2_000, false, false, true),
        sample_pkg("glibc", "2.40", "core c lib", u64::MAX, false, false, false),
        sample_pkg("empty-meta", "0.1", "virtual pkg", 0, true, false, false),
        sample_pkg("alpha-meta", "0.1", "virtual pkg", 0, true, false, false),
    ];

    assert!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::DesktopApps, PkgSortMode::Name, "")
            .is_empty()
    );
    assert!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Autostart, PkgSortMode::Name, "").is_empty()
    );

    let orphans: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Orphans, PkgSortMode::Name, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(orphans, vec!["old-lib"]);

    let foreign: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Foreign, PkgSortMode::Name, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(foreign, vec!["yay-bin"]);

    let explicit: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Explicit, PkgSortMode::Size, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    // Equal-size tie breaks ascending by package name.
    assert_eq!(
        explicit,
        vec!["yay-bin", "ripgrep", "alpha-meta", "empty-meta"]
    );

    let by_size: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Size, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(
        by_size,
        vec![
            "glibc",
            "yay-bin",
            "ripgrep",
            "old-lib",
            "alpha-meta",
            "empty-meta"
        ]
    );

    let by_name: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Name, " \n ")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(
        by_name,
        vec![
            "alpha-meta",
            "empty-meta",
            "glibc",
            "old-lib",
            "ripgrep",
            "yay-bin"
        ]
    );
}

#[test]
fn filter_and_sort_packages_ranks_search_matches_and_notes_case_sensitive_name_sort() {
    let pkgs = vec![
        sample_pkg("zstd", "1.5", "fast compression", 5_000, true, false, false),
        sample_pkg("AlphaPkg", "1.0", "upper name", 1_000, true, false, false),
        sample_pkg("alpha-lib", "2.0", "mentions zstd", 9_000, true, false, false),
    ];

    let search = filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Size, "zstd");
    let names: Vec<&str> = search.iter().map(|(_, p)| p.name.as_str()).collect();
    assert_eq!(names, vec!["zstd", "alpha-lib"]);

    let by_version =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Name, "2.0");
    assert_eq!(by_version.len(), 1);
    assert_eq!(by_version[0].1.name, "alpha-lib");

    // NOTE: Unlike `filter_and_sort_autostart_entries` (which lowercases `entry.name`),
    // `filter_and_sort_packages` with `PkgSortMode::Name` uses raw `str::cmp`, so uppercase
    // ASCII names sort before lowercase ASCII names.
    let by_name: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Name, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(by_name, vec!["AlphaPkg", "alpha-lib", "zstd"]);
}

#[test]
fn autostart_subtext_tooltip_and_toast_sanitize_untrusted_fields() {
    let with_comment = sample_autostart(
        "bad\u{202E}.desktop",
        "App\nName",
        "  desc\t\u{2066}text ",
        "ignored-exec",
        Some("/xdg/cfg/autostart/bad\u{200F}.desktop"),
    );
    assert_eq!(autostart_subtext(&with_comment), "desc text · bad.desktop");
    assert_eq!(
        autostart_tooltip(&with_comment),
        "App Name\ndesc text\nbad.desktop — ignored-exec\n/xdg/cfg/autostart/bad.desktop"
    );

    let no_comment = sample_autostart("exec.desktop", "Runner", "  \t\u{202E} ", "run\n--bg", None);
    assert_eq!(autostart_subtext(&no_comment), "run · exec.desktop");
    assert_eq!(
        autostart_tooltip(&no_comment),
        "Runner\nexec.desktop — run\n/xdg/sys/autostart/exec.desktop"
    );

    let empty_meta = sample_autostart("bare.desktop", "Bare", "\u{202E}\x07", " \n ", None);
    assert_eq!(autostart_subtext(&empty_meta), "bare.desktop");

    assert_eq!(
        autostart_toggle_toast(true, "Runner", UiLocale::ZhCn),
        "已开启开机自启：Runner"
    );
    assert_eq!(
        autostart_toggle_toast(false, "Runner", UiLocale::ZhCn),
        "已关闭开机自启：Runner"
    );
    assert_eq!(
        autostart_toggle_toast(true, "Runner", UiLocale::EnUs),
        "Enabled autostart for Runner"
    );
    assert_eq!(
        autostart_toggle_toast(false, "Runner", UiLocale::EnUs),
        "Disabled autostart for Runner"
    );
}

#[test]
fn autostart_and_package_formatters_enforce_field_char_bounds() {
    let long_id = format!("{}.desktop", "d".repeat(MAX_DESKTOP_ID_CHARS + 20));
    let long_name = "n".repeat(MAX_ENTRY_NAME_CHARS + 20);
    let long_comment = "c".repeat(MAX_TOOLTIP_FIELD_CHARS + 40);
    let long_exec = "e".repeat(MAX_TOOLTIP_FIELD_CHARS + 40);
    let long_override = format!("/xdg/{}", "p".repeat(MAX_TOOLTIP_FIELD_CHARS + 40));

    let entry = sample_autostart(
        &long_id,
        &long_name,
        &long_comment,
        &long_exec,
        Some(&long_override),
    );
    let subtext = autostart_subtext(&entry);
    let (primary, did) = subtext.split_once(" · ").expect("subtext separator");
    assert_eq!(primary.chars().count(), MAX_SUBTEXT_CHARS);
    assert_eq!(did.chars().count(), MAX_DESKTOP_ID_CHARS);
    assert!(primary.ends_with('…'));
    assert!(did.ends_with('…'));

    let tip = autostart_tooltip(&entry);
    let tip_lines: Vec<&str> = tip.split('\n').collect();
    assert_eq!(tip_lines.len(), 4);
    assert_eq!(tip_lines[0].chars().count(), MAX_ENTRY_NAME_CHARS);
    assert_eq!(tip_lines[1].chars().count(), MAX_TOOLTIP_FIELD_CHARS);
    let (tip_did, tip_exec) = tip_lines[2].split_once(" — ").expect("tooltip separator");
    assert_eq!(tip_did.chars().count(), MAX_DESKTOP_ID_CHARS);
    assert_eq!(tip_exec.chars().count(), MAX_TOOLTIP_FIELD_CHARS);
    assert_eq!(tip_lines[3].chars().count(), MAX_TOOLTIP_FIELD_CHARS);

    let pkg = sample_pkg(
        &"p".repeat(MAX_PKG_NAME_CHARS + 20),
        &"v".repeat(MAX_PKG_VERSION_CHARS + 20),
        &"x".repeat(MAX_PKG_DESC_CHARS + 20),
        1,
        false,
        false,
        false,
    );
    let pkg_tip = package_tooltip(&pkg);
    let (head, desc) = pkg_tip.split_once('\n').expect("pkg tooltip newline");
    let (p_name, p_ver) = head.split_once(' ').expect("pkg name version space");
    assert_eq!(p_name.chars().count(), MAX_PKG_NAME_CHARS);
    assert_eq!(p_ver.chars().count(), MAX_PKG_VERSION_CHARS);
    assert_eq!(desc.chars().count(), MAX_PKG_DESC_CHARS);
}

#[test]
fn package_tooltip_and_origin_badge_spec_handle_all_states_and_locales() {
    let foreign = sample_pkg("aur\u{202E}-pkg", "1.0\nrel", "Line1\tLine2", 1, true, true, true);
    assert_eq!(package_tooltip(&foreign), "aur-pkg 1.0 rel\nLine1 Line2");
    assert_eq!(
        package_origin_badge_spec(&foreign, UiLocale::EnUs),
        ("Foreign / AUR", Some("nd-badge-accent"))
    );
    assert_eq!(
        package_origin_badge_spec(&foreign, UiLocale::ZhCn),
        ("外部 / AUR", Some("nd-badge-accent"))
    );

    let orphan = sample_pkg("orphan", "2.0", "  \u{202E} ", 1, false, false, true);
    assert_eq!(package_tooltip(&orphan), "orphan 2.0");
    assert_eq!(
        package_origin_badge_spec(&orphan, UiLocale::EnUs),
        ("Orphan", Some("nd-badge-warn"))
    );
    assert_eq!(
        package_origin_badge_spec(&orphan, UiLocale::ZhCn),
        ("孤立", Some("nd-badge-warn"))
    );

    let orphan_and_explicit = sample_pkg("both", "2.1", "", 1, true, false, true);
    assert_eq!(
        package_origin_badge_spec(&orphan_and_explicit, UiLocale::EnUs),
        ("Orphan", Some("nd-badge-warn"))
    );

    let explicit = sample_pkg("exp", "3.0", "", 1, true, false, false);
    assert_eq!(
        package_origin_badge_spec(&explicit, UiLocale::EnUs),
        ("Explicit", Some("nd-badge-ok"))
    );
    assert_eq!(
        package_origin_badge_spec(&explicit, UiLocale::ZhCn),
        ("显式", Some("nd-badge-ok"))
    );

    let dep = sample_pkg("dep", "4.0", "", 1, false, false, false);
    assert_eq!(package_origin_badge_spec(&dep, UiLocale::EnUs), ("Dep", None));
    assert_eq!(package_origin_badge_spec(&dep, UiLocale::ZhCn), ("依赖", None));
}

#[test]
fn sanitize_display_text_handles_combining_marks_rtl_and_bidi_spam() {
    assert_eq!(sanitize_display_text("cafe\u{0301}", 16), "cafe\u{0301}");
    assert_eq!(
        sanitize_display_text("שלום\u{202E} עולם\u{200F}", 16),
        "שלום עולם"
    );
    let spam = "\u{202E}\u{200B}  \u{2066}".repeat(32) + "ok" + &"\u{FEFF}\t".repeat(16);
    assert_eq!(sanitize_display_text(&spam, 16), "ok");
}

#[test]
fn filter_and_sort_autostart_entries_handles_unicode_query_and_empty_fields() {
    let entries = vec![
        sample_autostart("cjk.desktop", "输入法助手", "自动启动", "fcitx5", None),
        sample_autostart("empty.desktop", "", "", "", None),
        sample_autostart("accent.desktop", "Café Sync", "sync café", "cafe-sync", None),
    ];

    let cjk = filter_and_sort_autostart_entries(&entries, "输入法");
    assert_eq!(cjk.len(), 1);
    assert_eq!(cjk[0].1.desktop_id, "cjk.desktop");

    let accented = filter_and_sort_autostart_entries(&entries, "café");
    assert_eq!(accented.len(), 1);
    assert_eq!(accented[0].1.desktop_id, "accent.desktop");

    let all = filter_and_sort_autostart_entries(&entries, "");
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].1.desktop_id, "empty.desktop");
}

#[test]
fn filter_and_sort_packages_handles_empty_input_and_overlapping_flags() {
    let empty: Vec<InstalledPackageInfo> = Vec::new();
    for tab in [
        PkgBrowserTab::AllPackages,
        PkgBrowserTab::Explicit,
        PkgBrowserTab::Foreign,
        PkgBrowserTab::Orphans,
        PkgBrowserTab::DesktopApps,
        PkgBrowserTab::Autostart,
    ] {
        for mode in [PkgSortMode::Name, PkgSortMode::Size] {
            assert!(filter_and_sort_packages(&empty, tab, mode, "").is_empty());
        }
    }

    let pkgs = vec![sample_pkg(
        "aur-orphan",
        "1.0",
        "both foreign and orphan",
        512,
        false,
        true,
        true,
    )];
    assert_eq!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Foreign, PkgSortMode::Name, "").len(),
        1
    );
    assert_eq!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Orphans, PkgSortMode::Name, "").len(),
        1
    );
    assert!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::Explicit, PkgSortMode::Name, "").is_empty()
    );
    assert!(
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Name, "nope")
            .is_empty()
    );
}

#[test]
fn autostart_toggle_toast_handles_empty_and_dirty_names() {
    assert_eq!(
        autostart_toggle_toast(true, "", UiLocale::EnUs),
        "Enabled autostart for "
    );
    assert_eq!(
        autostart_toggle_toast(false, "", UiLocale::ZhCn),
        "已关闭开机自启："
    );
    assert_eq!(
        autostart_toggle_toast(true, "App\u{202E}\nName", UiLocale::EnUs),
        "Enabled autostart for App\u{202E}\nName"
    );
}

#[test]
fn exact_login_id_keeps_case_and_spaces_even_when_another_name_scores_equally() {
    let entries = [
        sample_autostart("my app.desktop", "My App.desktop", "", "other", None),
        sample_autostart("My App.desktop", "Demo", "", "app", None),
    ];
    let result = filter_and_sort_autostart_entries(&entries, "My App.desktop");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].1.exec, "app");
    assert_eq!(filter_and_sort_autostart_entries(&entries, "my app").len(),2);
}

#[test]
fn private_login_arguments_never_reach_search_subtitles_or_tooltips() {
    for (command, program) in [
        ("/opt/bin/app --password private-marker", "app"),
        ("\"/dir with space/tool\" --secret private-marker", "tool"),
        ("env KEY=private-marker sh -c code", "env"),
        ("/dir/helper\tprivate-marker", "helper"),
        ("%u private-marker", ""),
        ("\"broken private-marker", ""),
        ("VAR=private-marker other", ""),
    ] {
        let entry = sample_autostart("sample.desktop", "Sample", "", command, None);
        assert_eq!(entry.program_name().unwrap_or_default(), program);
        assert!(!autostart_subtext(&entry).contains("private-marker"));
        assert!(!autostart_tooltip(&entry).contains("private-marker"));
        assert!(filter_and_sort_autostart_entries(&[entry], "private-marker").is_empty());
    }
}
