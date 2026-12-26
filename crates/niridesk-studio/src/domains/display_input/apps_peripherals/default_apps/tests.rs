//! Pure-Rust unit tests for `default_apps` sanitization, locale purity, and candidate assembly.
//!
//! Covers compile-time invariants, all 17 canonical Bidi/invisible format characters, C0/C1
//! controls, Unicode whitespace collapsing, scalar truncation bounds, desktop-ID validation edge
//! cases, role filtering/capping, and single-language copy purity without initializing GTK,
//! reading host-specific paths, or mutating process environment variables.
//!
//! Note: Existing `extended_mime_role_copy_passes_single_language_validation` remains verbatim in
//! the parent `apps_peripherals/tests.rs` module.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DefaultAppRole, DesktopAppEntry, ExtendedMimeRole};

use super::candidates::{
    CORE_DEFAULT_APP_ROLES, assemble_extended_candidate_labels, build_initial_extended_candidates,
    extended_mime_role_copy, filter_apps_for_core_role,
};
use super::sanitize::{
    BADGE_DESKTOP_ID_MAX_CHARS, DISPLAY_LABEL_MAX_CHARS, ERROR_TEXT_MAX_CHARS,
    format_default_app_err_feedback, format_default_app_ok_feedback, sanitize_display_text,
};

type CandidatePair = (String, String);
type FeedbackPair = (String, String);
type RoleCopy = (&'static str, &'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const CORE_ROLE_CAP: usize = 12;
const EXTENDED_SEED_CAP: usize = 12;
const EXTENDED_ASSEMBLE_CAP: usize = 14;

const _: () = {
    assert!(DISPLAY_LABEL_MAX_CHARS > 0 && DISPLAY_LABEL_MAX_CHARS <= 256);
    assert!(BADGE_DESKTOP_ID_MAX_CHARS > 0 && BADGE_DESKTOP_ID_MAX_CHARS <= DISPLAY_LABEL_MAX_CHARS);
    assert!(ERROR_TEXT_MAX_CHARS >= BADGE_DESKTOP_ID_MAX_CHARS && ERROR_TEXT_MAX_CHARS <= 256);
    assert!(CORE_DEFAULT_APP_ROLES.len() == 4);
    assert!(ExtendedMimeRole::ALL.len() == 5);
    assert!(CORE_ROLE_CAP <= EXTENDED_ASSEMBLE_CAP);
    assert!(EXTENDED_SEED_CAP <= EXTENDED_ASSEMBLE_CAP);
    assert!(ALL_17_BIDI_CHARS.len() == 17);

    // Confirm all 17 canonical Bidi code points are unique and strictly ascending.
    let mut bi = 1;
    while bi < ALL_17_BIDI_CHARS.len() {
        assert!((ALL_17_BIDI_CHARS[bi - 1] as u32) < (ALL_17_BIDI_CHARS[bi] as u32));
        bi += 1;
    }

    // Confirm core role table contains no duplicates and every role owns non-empty MIME lists.
    let mut i = 0;
    while i < CORE_DEFAULT_APP_ROLES.len() {
        assert!(!CORE_DEFAULT_APP_ROLES[i].mime_types().is_empty());
        let mut j = i + 1;
        while j < CORE_DEFAULT_APP_ROLES.len() {
            assert!(CORE_DEFAULT_APP_ROLES[i] as u8 != CORE_DEFAULT_APP_ROLES[j] as u8);
            j += 1;
        }
        i += 1;
    }

    let mut k = 0;
    while k < ExtendedMimeRole::ALL.len() {
        let role = ExtendedMimeRole::ALL[k];
        assert!(!role.mime_types().is_empty());
        assert!(!role.fallback_categories().is_empty());
        k += 1;
    }
};

fn design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn contains_bidi_or_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

fn mock_app(id: &str, name_en: &str, categories: &[&str]) -> DesktopAppEntry {
    mock_app_bilingual(id, name_en, None, categories)
}

fn mock_app_bilingual(
    id: &str,
    name_en: &str,
    name_zh: Option<&str>,
    categories: &[&str],
) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: name_en.to_string(),
        name_zh: name_zh.map(str::to_string),
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: String::new(),
        exec_argv: Vec::new(),
        working_dir: None,
        terminal: false,
        categories: categories.iter().map(|s| (*s).to_string()).collect(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_strips_bidi() {
    // `\r`, `\n`, `\t`, NBSP, and ideographic space must collapse to single ASCII spaces before
    // `is_control()` runs; Bidi marks/overrides/isolates and C0/C1 controls must vanish.
    let nasty =
        " \t\nFirefox\r\n\u{00A0}\u{202E}\u{2066}\u{200F}\u{061C}\u{0007}Browser\u{3000}Nightly\u{0085} ";
    assert_eq!(sanitize_display_text(nasty, 64), "Firefox Browser Nightly");

    // Trailing whitespace immediately before the ellipsis must be trimmed.
    assert_eq!(sanitize_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_display_text("Alpha Beta", 6), "Alpha…");
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Empty/control-only error payloads fall back to pure single-language unknown-error copy.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);
        let (safe_err, toast): FeedbackPair =
            format_default_app_err_feedback("\u{202E}\r\n\u{0007}", loc, false);
        assert_eq!(validate_single_language_copy(d_loc, &safe_err), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &toast), Ok(()));

        let (ext_err, ext_toast): FeedbackPair =
            format_default_app_err_feedback("\u{2066}\t\u{009B}", loc, true);
        assert_eq!(validate_single_language_copy(d_loc, &ext_err), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &ext_toast), Ok(()));

        let (safe_id, ok_toast): FeedbackPair =
            format_default_app_ok_feedback("mpv\u{202E}\n.desktop", loc, true);
        assert_eq!(safe_id, "mpv .desktop");
        assert!(ok_toast.contains(&safe_id));
        assert!(!ok_toast.contains('\n') && !ok_toast.contains('\u{202E}'));

        for role in ExtendedMimeRole::ALL {
            let (title, sub, _icon): RoleCopy = extended_mime_role_copy(role, loc);
            assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
        }
    }
}

#[test]
fn sanitize_display_text_strips_all_17_canonical_bidi_and_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "");
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), "ab");
        assert_eq!(sanitize_display_text(&format!("a {ch} b"), 16), "a b");
        assert_eq!(sanitize_display_text(&format!("a\n{ch}\tb"), 16), "a b");
    }

    let mut combined = String::from("  start");
    for ch in ALL_17_BIDI_CHARS {
        combined.push(ch);
    }
    combined.push_str("mid\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{1680}\u{2000}\u{200A}");
    combined.push_str("\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\x00\x07\x1B\x7F\u{009B}end  ");
    let cleaned = sanitize_display_text(&combined, 64);
    assert_eq!(cleaned, "startmid end");
    assert!(!contains_bidi_or_control(&cleaned));
}

#[test]
fn sanitize_display_text_enforces_scalar_bounds_and_multibyte_ellipsis() {
    assert_eq!(sanitize_display_text("", 16), "");
    assert_eq!(sanitize_display_text("abc", 0), "");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("ab", 2), "ab");
    assert_eq!(sanitize_display_text("abc", 2), "a…");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("🦀🚀🎯🎨", 3), "🦀🚀…");
    assert_eq!(sanitize_display_text("alpha \x07", 5), "alpha");

    for (raw, cap) in [
        ("x".repeat(DISPLAY_LABEL_MAX_CHARS + 20), DISPLAY_LABEL_MAX_CHARS),
        (
            "中 ".repeat(BADGE_DESKTOP_ID_MAX_CHARS),
            BADGE_DESKTOP_ID_MAX_CHARS,
        ),
        ("err\n".repeat(ERROR_TEXT_MAX_CHARS), ERROR_TEXT_MAX_CHARS),
    ] {
        let out = sanitize_display_text(&raw, cap);
        assert!(out.chars().count() <= cap, "exceeded cap {cap}");
        assert!(out.ends_with('…'));
        assert!(!out.ends_with(" …"));
        assert!(!contains_bidi_or_control(&out));
    }
}

#[test]
fn feedback_formatters_bound_payloads_and_preserve_locale_purity() {
    let overlong_id = format!("{}.desktop", "a".repeat(BADGE_DESKTOP_ID_MAX_CHARS + 40));
    let mut hostile_err = String::from("fail\r\n");
    for ch in ALL_17_BIDI_CHARS {
        hostile_err.push(ch);
    }
    hostile_err.push_str(&"错误".repeat(ERROR_TEXT_MAX_CHARS));

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);

        for extended in [false, true] {
            let (safe_id, ok_toast) = format_default_app_ok_feedback(&overlong_id, loc, extended);
            assert!(safe_id.chars().count() <= BADGE_DESKTOP_ID_MAX_CHARS);
            assert!(safe_id.ends_with('…'));
            assert!(!contains_bidi_or_control(&safe_id));
            assert!(!contains_bidi_or_control(&ok_toast));
            assert!(ok_toast.contains(&safe_id));

            let (safe_err, err_toast) =
                format_default_app_err_feedback(&hostile_err, loc, extended);
            assert!(safe_err.chars().count() <= ERROR_TEXT_MAX_CHARS);
            assert!(safe_err.ends_with('…'));
            assert!(!contains_bidi_or_control(&safe_err));
            assert!(!contains_bidi_or_control(&err_toast));
            assert!(err_toast.contains(&safe_err));

            for empty_like in ["", "   \r\n\t\u{0085}\u{3000} ", "\u{202E}\u{2066}\x07\x1B\u{FEFF}"] {
                let (fallback_err, fallback_toast) =
                    format_default_app_err_feedback(empty_like, loc, extended);
                assert!(!fallback_err.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, &fallback_err), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, &fallback_toast), Ok(()));
            }
        }
    }

    // Core vs extended wording diverges across both locales for ok and err toasts.
    let (_, zh_ok_core) = format_default_app_ok_feedback("a.desktop", UiLocale::ZhCn, false);
    let (_, zh_ok_ext) = format_default_app_ok_feedback("a.desktop", UiLocale::ZhCn, true);
    assert_ne!(zh_ok_core, zh_ok_ext);
    let (_, zh_err_core) = format_default_app_err_feedback("boom", UiLocale::ZhCn, false);
    let (_, zh_err_ext) = format_default_app_err_feedback("boom", UiLocale::ZhCn, true);
    assert_ne!(zh_err_core, zh_err_ext);
    let (_, en_ok_core) = format_default_app_ok_feedback("a.desktop", UiLocale::EnUs, false);
    let (_, en_ok_ext) = format_default_app_ok_feedback("a.desktop", UiLocale::EnUs, true);
    assert_ne!(en_ok_core, en_ok_ext);
    let (_, en_err_core) = format_default_app_err_feedback("boom", UiLocale::EnUs, false);
    let (_, en_err_ext) = format_default_app_err_feedback("boom", UiLocale::EnUs, true);
    assert_ne!(en_err_core, en_err_ext);
    assert_eq!(en_err_core, "Failed updating default app: boom");
    assert_eq!(en_err_ext, "Failed updating default association: boom");
    assert_eq!(
        validate_single_language_copy(DesignLocale::EnUs, &en_err_ext),
        Ok(())
    );
}

#[test]
fn extended_mime_role_copy_has_unique_symbolic_icons_and_valid_mimes() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);
        let mut titles = Vec::new();
        let mut icons = Vec::new();
        for role in ExtendedMimeRole::ALL {
            let (title, sub, icon) = extended_mime_role_copy(role, loc);
            assert!(!title.is_empty() && !sub.is_empty());
            assert!(icon.ends_with("-symbolic"), "unexpected icon {icon}");
            assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
            assert!(!titles.contains(&title), "duplicate title {title}");
            assert!(!icons.contains(&icon), "duplicate icon {icon}");
            titles.push(title);
            icons.push(icon);

            assert_eq!(role.primary_mime(), role.mime_types()[0]);
            for mime in role.mime_types() {
                assert!(mime.contains('/'), "invalid mime {mime}");
                if loc == UiLocale::EnUs {
                    assert!(
                        sub.contains(mime),
                        "EnUs caption for {role:?} missing mime {mime}: {sub:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn candidate_builders_preserve_raw_desktop_ids_while_sanitizing_labels() {
    let raw_id = "org.example.evil.desktop";
    let apps = vec![
        mock_app(
            raw_id,
            "Evil\r\n\u{202E}App\t\u{0007}Viewer",
            &["WebBrowser", "Graphics", "Viewer"],
        ),
        mock_app("clean.desktop", "Clean Browser", &["WebBrowser"]),
    ];

    let core: Vec<CandidatePair> = filter_apps_for_core_role(
        &apps,
        DefaultAppRole::Browser,
        Some("invalid-without-suffix"),
        UiLocale::EnUs,
    );
    assert_eq!(core.len(), 2);
    assert_eq!(core[0].0, raw_id);
    assert!(!contains_bidi_or_control(&core[0].1));
    assert!(!core[0].1.contains('\t'));
    assert_eq!(core[0].1, "Evil App Viewer (org.example.evil.desktop)");

    let mut many_ids: Vec<String> = (0..18).map(|i| format!("app-{i}.desktop")).collect();
    many_ids.insert(0, raw_id.to_string());
    let extended: Vec<CandidatePair> =
        assemble_extended_candidate_labels(&apps, &many_ids, Some(raw_id), UiLocale::EnUs);
    assert_eq!(extended.len(), EXTENDED_ASSEMBLE_CAP);
    assert_eq!(extended[0].0, raw_id);
    assert_eq!(extended.iter().filter(|(id, _)| id == raw_id).count(), 1);
    assert!(!contains_bidi_or_control(&extended[0].1));
}

#[test]
fn core_role_filtering_matches_all_roles_dedups_and_caps_at_12() {
    let role_needles = [
        (DefaultAppRole::Browser, "WebBrowser"),
        (DefaultAppRole::FileManager, "FileManager"),
        (DefaultAppRole::Terminal, "TerminalEmulator"),
        (DefaultAppRole::Editor, "TextEditor"),
        (DefaultAppRole::ImageViewer, "Viewer"),
        (DefaultAppRole::VideoPlayer, "Video"),
    ];

    let mut apps: Vec<DesktopAppEntry> = role_needles
        .iter()
        .map(|(_, needle)| mock_app(&format!("{needle}.desktop"), needle, &[needle]))
        .collect();
    // Add duplicate IDs and an unrelated app to verify dedup and category exclusion.
    apps.push(mock_app("WebBrowser.desktop", "Dup Browser", &["WebBrowser"]));
    apps.push(mock_app("other.desktop", "Other", &["Game"]));

    for (role, needle) in role_needles {
        let found = filter_apps_for_core_role(&apps, role, None, UiLocale::EnUs);
        assert_eq!(found.len(), 1, "role {role:?}");
        assert_eq!(found[0].0, format!("{needle}.desktop"));
    }

    let many_browsers: Vec<DesktopAppEntry> = (0..20)
        .map(|i| mock_app(&format!("browser-{i}.desktop"), &format!("B{i}"), &["WebBrowser"]))
        .collect();
    let capped_none =
        filter_apps_for_core_role(&many_browsers, DefaultAppRole::Browser, None, UiLocale::EnUs);
    assert_eq!(capped_none.len(), CORE_ROLE_CAP);

    let capped_cur = filter_apps_for_core_role(
        &many_browsers,
        DefaultAppRole::Browser,
        Some("custom-current.desktop"),
        UiLocale::EnUs,
    );
    assert_eq!(capped_cur.len(), CORE_ROLE_CAP);
    assert_eq!(capped_cur[0].0, "custom-current.desktop");
    assert_eq!(capped_cur[0].1, "custom-current.desktop");

    // Existing candidate promoted to index 0 exactly once.
    let promoted = filter_apps_for_core_role(
        &many_browsers,
        DefaultAppRole::Browser,
        Some("browser-15.desktop"),
        UiLocale::EnUs,
    );
    assert_eq!(promoted.len(), CORE_ROLE_CAP);
    assert_eq!(promoted[0].0, "browser-15.desktop");
    assert_eq!(
        promoted
            .iter()
            .filter(|(id, _)| id == "browser-15.desktop")
            .count(),
        1
    );
}

#[test]
fn current_id_uses_strict_desktop_entry_id_validation_in_both_builders() {
    let apps = vec![mock_app("alpha.desktop", "Alpha", &["WebBrowser"])];
    let matched = vec!["alpha.desktop".to_string()];
    let overlong = format!("{}.desktop", "a".repeat(250));

    let mut rejected = vec![
        "",
        "   ",
        "plain-name",
        "alpha.desktop.bak",
        "alpha.DESKTOP",
        ".desktop",
        "-evil.desktop",
        "../evil.desktop",
        "sub/app.desktop",
        "sub\\app.desktop",
        "bad\0.desktop",
        "bad\n\t\x07.desktop",
        "bad\u{0085}.desktop",
        "bad\u{009B}.desktop",
        overlong.as_str(),
    ];
    let bidi_ids: Vec<String> = ALL_17_BIDI_CHARS
        .iter()
        .map(|ch| format!("bad{ch}.desktop"))
        .collect();
    rejected.extend(bidi_ids.iter().map(String::as_str));

    for bad_cur in rejected {
        let core =
            filter_apps_for_core_role(&apps, DefaultAppRole::Browser, Some(bad_cur), UiLocale::EnUs);
        assert_eq!(core.len(), 1, "core leaked bad_cur={bad_cur:?}");
        assert_eq!(core[0].0, "alpha.desktop");

        let ext = assemble_extended_candidate_labels(&apps, &matched, Some(bad_cur), UiLocale::EnUs);
        assert_eq!(ext.len(), 1, "extended leaked bad_cur={bad_cur:?}");
        assert_eq!(ext[0].0, "alpha.desktop");
    }

    // Valid IDs with surrounding whitespace are trimmed cleanly into `.0`.
    let core_trimmed = filter_apps_for_core_role(
        &apps,
        DefaultAppRole::Browser,
        Some("  custom.app.desktop \t"),
        UiLocale::EnUs,
    );
    assert_eq!(core_trimmed[0].0, "custom.app.desktop");
    assert_eq!(core_trimmed[0].1, "custom.app.desktop");

    let ext_trimmed = assemble_extended_candidate_labels(
        &apps,
        &matched,
        Some("  custom.app.desktop \t"),
        UiLocale::EnUs,
    );
    assert_eq!(ext_trimmed[0].0, "custom.app.desktop");
    assert_eq!(ext_trimmed[0].1, "custom.app.desktop");
}

#[test]
fn extended_candidates_seed_dedup_case_insensitively_and_cap_at_14() {
    let apps: Vec<DesktopAppEntry> = (0..20)
        .map(|i| mock_app(&format!("img-{i}.desktop"), &format!("Img {i}"), &["viewer"]))
        .collect();

    // `build_initial_extended_candidates` takes 12 category matches before assembling.
    let seeded_none = build_initial_extended_candidates(
        &apps,
        ExtendedMimeRole::ImageViewer,
        None,
        UiLocale::EnUs,
    );
    assert_eq!(seeded_none.len(), EXTENDED_SEED_CAP);

    let seeded_cur = build_initial_extended_candidates(
        &apps,
        ExtendedMimeRole::ImageViewer,
        Some("external-viewer.desktop"),
        UiLocale::EnUs,
    );
    assert_eq!(seeded_cur.len(), EXTENDED_SEED_CAP + 1);
    assert_eq!(seeded_cur[0].0, "external-viewer.desktop");

    let mut dup_and_many = vec!["img-1.desktop".to_string(), "img-1.desktop".to_string()];
    dup_and_many.extend((0..18).map(|i| format!("ext-{i}.desktop")));
    let assembled =
        assemble_extended_candidate_labels(&apps, &dup_and_many, Some("no-suffix"), UiLocale::EnUs);
    assert_eq!(assembled.len(), EXTENDED_ASSEMBLE_CAP);
    assert_eq!(assembled[0].0, "img-1.desktop");
    assert_eq!(
        assembled
            .iter()
            .filter(|(id, _)| id == "img-1.desktop")
            .count(),
        1
    );
}

#[test]
fn candidate_labels_localize_and_bound_hostile_names() {
    let mut hostile_zh = String::from("浏览器");
    for ch in ALL_17_BIDI_CHARS {
        hostile_zh.push(ch);
    }
    hostile_zh.push_str("\r\n\u{0085}\u{3000}测试");
    let overlong_en = "VeryLongBrowserName".repeat(12);

    let apps = vec![
        mock_app_bilingual("bilingual.desktop", "Clean Browser", Some("火狐浏览器"), &["WebBrowser"]),
        mock_app_bilingual("hostile.desktop", &overlong_en, Some(&hostile_zh), &["WebBrowser"]),
    ];

    let zh_out = filter_apps_for_core_role(&apps, DefaultAppRole::Browser, None, UiLocale::ZhCn);
    assert_eq!(zh_out.len(), 2);
    assert_eq!(zh_out[0].1, "火狐浏览器 (bilingual.desktop)");
    assert!(!contains_bidi_or_control(&zh_out[1].1));
    assert!(zh_out[1].1.chars().count() <= DISPLAY_LABEL_MAX_CHARS);

    let en_out = filter_apps_for_core_role(&apps, DefaultAppRole::Browser, None, UiLocale::EnUs);
    assert_eq!(en_out.len(), 2);
    assert_eq!(en_out[0].1, "Clean Browser (bilingual.desktop)");
    assert!(en_out[1].1.chars().count() <= DISPLAY_LABEL_MAX_CHARS);
    assert!(en_out[1].1.ends_with('…'));
    assert!(!contains_bidi_or_control(&en_out[1].1));
}
