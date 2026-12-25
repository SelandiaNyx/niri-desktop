//! Pure unit tests for `autostart_and_pacman::helpers`.
//!
//! - **Owns**: Tests for whitespace-first Bidi/control sanitization, autostart/package filtering
//!   and sorting, tooltip/subtext/toast formatting, and package origin badge descriptors.
//! - **Does NOT own**: Live GTK rendering or `niridesk-sys` filesystem mutations.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AutostartEntry, InstalledPackageInfo};

use super::super::super::shared::{PkgBrowserTab, PkgSortMode};
use super::helpers::{
    autostart_subtext, autostart_toggle_toast, autostart_tooltip,
    filter_and_sort_autostart_entries, filter_and_sort_packages, package_origin_badge_spec,
    package_tooltip, sanitize_display_text,
};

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
        user_override_path: override_path.map(PathBuf::from),
        source_path: PathBuf::from(format!("/etc/xdg/autostart/{desktop_id}")),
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
fn sanitize_display_text_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    let dirty = "  Alpha\r\n\t\u{202E}Beta\u{0007}\u{2066}  \u{00A0}Gamma\u{061C}\u{200F}\n ";
    assert_eq!(sanitize_display_text(dirty, 64), "Alpha Beta Gamma");

    assert_eq!(sanitize_display_text("Hello   World", 7), "Hello…");
    assert_eq!(sanitize_display_text("Hi there", 4), "Hi…");
    assert_eq!(
        sanitize_display_text("Hello World  \r\n\t\u{202E}", 11),
        "Hello World"
    );
    assert_eq!(sanitize_display_text("Anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");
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

    let searched = filter_and_sort_autostart_entries(&entries, "alpha");
    let searched_ids: Vec<&str> = searched.iter().map(|(_, e)| e.desktop_id.as_str()).collect();
    assert_eq!(searched_ids.len(), 3);
    assert_eq!(searched_ids.last(), Some(&"b.desktop"));
}

#[test]
fn filter_and_sort_packages_respects_tab_filters_and_sort_modes() {
    let pkgs = vec![
        sample_pkg("ripgrep", "14.0", "fast grep", 4_000, true, false, false),
        sample_pkg("yay-bin", "12.3", "aur helper", 9_000, true, true, false),
        sample_pkg("old-lib", "1.0", "unused dep", 2_000, false, false, true),
        sample_pkg("glibc", "2.40", "core c lib", 50_000, false, false, false),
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
    assert_eq!(explicit, vec!["yay-bin", "ripgrep"]);

    let by_size: Vec<&str> =
        filter_and_sort_packages(&pkgs, PkgBrowserTab::AllPackages, PkgSortMode::Size, "")
            .into_iter()
            .map(|(_, p)| p.name.as_str())
            .collect();
    assert_eq!(by_size, vec!["glibc", "yay-bin", "ripgrep", "old-lib"]);
}

#[test]
fn autostart_subtext_tooltip_and_toast_sanitize_untrusted_fields() {
    let with_comment = sample_autostart(
        "bad\u{202E}.desktop",
        "App\nName",
        "  desc\t\u{2066}text ",
        "ignored-exec",
        Some("/home/user/.config/autostart/bad\u{200F}.desktop"),
    );
    assert_eq!(autostart_subtext(&with_comment), "desc text · bad.desktop");
    assert_eq!(
        autostart_tooltip(&with_comment),
        "App Name\ndesc text\nbad.desktop — ignored-exec\n/home/user/.config/autostart/bad.desktop"
    );

    let no_comment = sample_autostart("exec.desktop", "Runner", "  \t\u{202E} ", "run\n--bg", None);
    assert_eq!(autostart_subtext(&no_comment), "run --bg · exec.desktop");
    assert_eq!(
        autostart_tooltip(&no_comment),
        "Runner\nexec.desktop — run --bg\n/etc/xdg/autostart/exec.desktop"
    );

    assert_eq!(
        autostart_toggle_toast(true, "Runner", UiLocale::ZhCn),
        "已开启开机自启：Runner"
    );
    assert_eq!(
        autostart_toggle_toast(false, "Runner", UiLocale::EnUs),
        "Disabled autostart for Runner"
    );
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

    let explicit = sample_pkg("exp", "3.0", "", 1, true, false, false);
    assert_eq!(
        package_origin_badge_spec(&explicit, UiLocale::EnUs),
        ("Explicit", Some("nd-badge-ok"))
    );

    let dep = sample_pkg("dep", "4.0", "", 1, false, false, false);
    assert_eq!(
        package_origin_badge_spec(&dep, UiLocale::EnUs),
        ("Dep", None)
    );
}
