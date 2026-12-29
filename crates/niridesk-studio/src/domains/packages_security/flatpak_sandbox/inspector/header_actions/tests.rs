//! Offline copy and policy tests. Identifiers remain untrusted plain text.
//! The confirmation must show the same deployment that the user selected.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAction as Action, FlatpakAppInfo, FlatpakAppsReport, FlatpakError as Error,
    FlatpakPermission, FlatpakPermissions, FlatpakScope,
};

use super::super::error_text;
use super::card::{format_app_detail_line, resolve_override_badge};
use super::{launch_and_reset, uninstall};
use crate::domains::BadgeKind;
use crate::domains::packages_security::flatpak_sandbox::helpers::{
    MAX_FLATPAK_OVERRIDES_CHARS, filter_flatpak_apps, same_target,
    sanitize_flatpak_overrides_display, sanitize_flatpak_single_line,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-ASCII, non-control Unicode whitespace scalar values (`char::is_whitespace`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn sample_app() -> FlatpakAppInfo {
    FlatpakAppInfo {
        app_id: "org.example.Demo".to_string(),
        name: "Demo App".to_string(),
        version: "1.2.3".to_string(),
        branch: "stable".to_string(),
        origin: "flathub".to_string(),
        scope: FlatpakScope::User,
        size: "120 MB".to_string(),
        arch: "x86_64".into(),
        active: "abcdef012345".into(),
    }
}

#[test]
fn format_app_detail_line_joins_non_empty_fields() {
    let full = sample_app();
    assert_eq!(
        format_app_detail_line(&full),
        "org.example.Demo · 1.2.3 · flathub · 120 MB"
    );

    let minimal = FlatpakAppInfo {
        version: String::new(),
        origin: String::new(),
        size: String::new(),
        ..full
    };
    assert_eq!(format_app_detail_line(&minimal), "org.example.Demo");

    let partial = FlatpakAppInfo {
        version: String::new(),
        size: String::new(),
        ..sample_app()
    };
    assert_eq!(
        format_app_detail_line(&partial),
        "org.example.Demo · flathub"
    );
}

#[test]
fn resolve_override_badge_maps_all_states_bilingually() {
    assert_eq!(
        resolve_override_badge(None, UiLocale::ZhCn),
        (BadgeKind::Neutral, "仅查看")
    );
    assert_eq!(
        resolve_override_badge(None, UiLocale::EnUs),
        (BadgeKind::Neutral, "View only")
    );

    let default_perms = FlatpakPermissions::default();
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::ZhCn),
        (BadgeKind::Ok, "未单独设置")
    );
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::EnUs),
        (BadgeKind::Ok, "Inherited")
    );

    let overridden = FlatpakPermissions {
        has_user_overrides: true,
        ..default_perms
    };
    assert_eq!(
        resolve_override_badge(Some(&overridden), UiLocale::ZhCn),
        (BadgeKind::Warn, "已覆写")
    );
    assert_eq!(
        resolve_override_badge(Some(&overridden), UiLocale::EnUs),
        (BadgeKind::Warn, "Overridden")
    );
}

#[test]
fn sanitize_flatpak_single_line_strips_all_17_bidi_bom_zwsp_ansi_and_collapses_ws_first() {
    let hostile = concat!(
        "  \u{202E}App\r\n\t\u{00A0}\u{3000}(v1\x07\x1b[31m2\x1b[0m)",
        "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}  "
    );
    assert_eq!(sanitize_flatpak_single_line(hostile, 64), "App (v12)");
    assert_eq!(
        sanitize_flatpak_single_line("foo\x1b[31m\x0b\x1b[0mbar", 64),
        "foo bar"
    );
    assert_eq!(
        sanitize_flatpak_single_line("  \r\n\t\u{202E}\u{200B}\u{FEFF}\u{061C}\x00\x07", 64),
        ""
    );
    assert_eq!(sanitize_flatpak_single_line("abc def", 5), "abc…");
    assert_eq!(sanitize_flatpak_single_line("中文应用名称", 4), "中文应…");
    assert_eq!(sanitize_flatpak_single_line("ab", 1), "…");
    assert_eq!(sanitize_flatpak_single_line("abc", 0), "");
}

#[test]
fn sanitize_flatpak_overrides_display_preserves_lines_and_strips_hostile_chars() {
    let raw = "\n\u{202E}[Context]\r\n\tshared=network;\x07\x1b[32m\u{200B}\u{2066}\u{FEFF}\r\n";
    assert_eq!(
        sanitize_flatpak_overrides_display(raw),
        "[Context]\n\tshared=network;"
    );
    assert_eq!(
        sanitize_flatpak_overrides_display("\n\u{202E}\u{200B}\u{FEFF}\u{061C}\x00\x07\t  \r\n"),
        ""
    );
    let oversized = "a".repeat(MAX_FLATPAK_OVERRIDES_CHARS + 50);
    let capped = sanitize_flatpak_overrides_display(&oversized);
    assert_eq!(capped.chars().count(), MAX_FLATPAK_OVERRIDES_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn header_formatters_sanitize_hostile_metadata_and_omit_noise_only_parts() {
    let hostile = FlatpakAppInfo {
        app_id: "org.example.\u{202E}Demo\nApp".to_string(),
        name: "\u{202E}Demo\r\n\tApp\u{200B}\x07".to_string(),
        version: "\u{202E}\u{200B}\x07\r\n".to_string(),
        branch: "stable".to_string(),
        origin: "flat\x1b[31mhub\x1b[0m".to_string(),
        scope: FlatpakScope::User,
        size: "120\u{00A0}MB\u{FEFF}".to_string(),
        ..sample_app()
    };
    assert_eq!(
        format_app_detail_line(&hostile),
        "org.example.Demo App · flathub · 120 MB"
    );

    assert!(
        !launch_and_reset::identity(&hostile, UiLocale::EnUs)
            .contains(['\u{202E}', '\r', '\x07', '\x1b'])
    );
}
#[test]
fn sanitizers_strip_each_of_17_bidi_and_65_controls_individually() {
    let controls = all_65_c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);

    for ch in ALL_17_BIDI_CHARS {
        let input = format!("a{ch}b");
        let s = sanitize_flatpak_single_line(&input, 64);
        assert_eq!(s, "ab", "single_line failed for bidi {ch:?}");
        assert!(!s.chars().any(is_bidi_or_invisible_format));

        let m = sanitize_flatpak_overrides_display(&input);
        assert_eq!(m, "ab", "overrides_display failed for bidi {ch:?}");
        assert!(!m.chars().any(is_bidi_or_invisible_format));
    }

    for ch in controls {
        let input = format!("a{ch}b");
        let s = sanitize_flatpak_single_line(&input, 64);
        let expected_s = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(s, expected_s, "single_line failed for control {ch:?}");
        assert!(!s.chars().any(char::is_control));

        let m = sanitize_flatpak_overrides_display(&input);
        let expected_m = match ch {
            '\r' | '\n' => "a\nb",
            '\t' => "a\tb",
            _ => "ab",
        };
        assert_eq!(m, expected_m, "overrides_display failed for control {ch:?}");
        assert!(!m.chars().any(|c| c != '\n' && c != '\t' && c.is_control()));
    }
}

#[test]
fn sanitizers_handle_all_18_unicode_ws_and_ansi_boundary_cases() {
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !c.is_ascii())
    );
    for ws in UNICODE_WS_18 {
        let s = sanitize_flatpak_single_line(&format!("{ws}a{ws}{ws}b{ws}"), 64);
        assert_eq!(s, "a b", "single_line failed for unicode ws {ws:?}");
        assert!(!s.contains(ws));

        let m = sanitize_flatpak_overrides_display(&format!("{ws}line{ws}"));
        assert_eq!(m, "line", "overrides_display failed for outer ws {ws:?}");
        assert!(!m.contains(ws));
    }

    // Exact max_chars boundary must not append ellipsis; +1 must truncate to max_chars with '…'.
    assert_eq!(sanitize_flatpak_single_line("12345", 5), "12345");
    assert_eq!(sanitize_flatpak_single_line("123456", 5), "1234…");
    let exact_ovr = "x".repeat(MAX_FLATPAK_OVERRIDES_CHARS);
    assert_eq!(sanitize_flatpak_overrides_display(&exact_ovr), exact_ovr);

    // Multi-byte UTF-8 input exceeding the 64 KiB scan bound slices safely on a char boundary.
    let big_utf8 = "中".repeat(22_000);
    let big_out = sanitize_flatpak_overrides_display(&big_utf8);
    assert_eq!(big_out.chars().count(), MAX_FLATPAK_OVERRIDES_CHARS);
    assert!(big_out.ends_with('…'));

    // NEL (U+0085) is pre-replaced with `' '` alongside U+000B/U+000C before `sanitize_terminal_text`
    // so ESC-containing payloads preserve token separation.
    assert_eq!(
        sanitize_flatpak_single_line("foo\x1b[31m\u{0085}\x1b[0mbar", 64),
        "foo bar"
    );
}

#[test]
fn scope_branch_and_arch_are_distinct_and_searchable() {
    let user = sample_app();
    let other = FlatpakAppInfo {
        scope: FlatpakScope::Named("second-drive".into()),
        ..user.clone()
    };
    let beta = FlatpakAppInfo {
        branch: "beta".into(),
        ..user.clone()
    };
    let compat = FlatpakAppInfo {
        arch: "i386".into(),
        ..user.clone()
    };
    let apps = [user.clone(), other, beta, compat];
    for (i, query) in ["second-drive", "beta", "i386"].into_iter().enumerate() {
        assert!(!same_target(&apps[0], &apps[i + 1]));
        assert_eq!(filter_flatpak_apps(&apps, query)[0], &apps[i + 1]);
    }
    let updated = FlatpakAppInfo {
        active: "123456789abc".into(),
        ..user.clone()
    };
    assert!(same_target(&user, &updated));
}

#[test]
fn reviewed_actions_identify_scope_and_effects_bilingually() {
    let user = sample_app();
    let named = FlatpakAppInfo {
        scope: FlatpakScope::Named("secondary".into()),
        branch: "beta".into(),
        ..user.clone()
    };
    let peers = [user, named.clone()];
    let report = FlatpakAppsReport {
        apps: peers.to_vec(),
        flatpak_installed: true,
        error: None,
    };
    for loc in UiLocale::ALL {
        let removal = uninstall::uninstall(&named, loc);
        assert!(
            removal.destructive
                && removal.body.contains("secondary")
                && removal.body.contains("beta")
        );
        assert!(uninstall::update(&report, loc).body.contains("secondary"));
        for action in FlatpakPermission::ALL
            .into_iter()
            .flat_map(|perm| [Action::Set(perm, true), Action::Set(perm, false)])
            .chain([Action::Undo, Action::Reset, Action::Launch])
        {
            let dialog = launch_and_reset::confirmation(&named, &peers, action, false, loc);
            assert!(dialog.body.contains("org.example.Demo"));
            assert!(
                dialog.body.contains("secondary")
                    && dialog.body.contains("beta")
                    && dialog.body.contains("abcdef012345")
            );
            if action != Action::Launch {
                assert!(dialog.body.contains("stable"))
            }
            for copy in [dialog.title, dialog.accept] {
                validate_single_language_copy(to_design_locale(loc), copy).unwrap();
            }
        }
        for value in [true, false] {
            validate_single_language_copy(
                to_design_locale(loc),
                launch_and_reset::launch_message(value, loc),
            )
            .unwrap();
        }
    }
}

#[test]
fn failures_never_interpolate_raw_english_stderr() {
    use Error::*;
    for error in [
        Missing,
        Unsupported,
        Unavailable,
        Cancelled,
        Denied,
        Timeout,
        Failed,
        Changed,
        Busy,
        UnsafeOverride,
        CannotUndo,
        Readback,
        RolledBack,
        Partial,
    ] {
        for loc in UiLocale::ALL {
            validate_single_language_copy(to_design_locale(loc), error_text(error, loc)).unwrap();
        }
    }
}

#[test]
fn change_summary_is_derived_from_observed_values() {
    let before = FlatpakPermissions::default();
    let after = FlatpakPermissions {
        network: true,
        ..Default::default()
    };
    let changed = launch_and_reset::changed_permissions(Some(&before), &after, UiLocale::EnUs);
    assert!(changed.contains("Network Access") && changed.contains("Off → On"));
    let inherited = launch_and_reset::changed_permissions(Some(&after), &after, UiLocale::ZhCn);
    assert!(!inherited.contains("→"));
}
