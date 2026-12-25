//! Focused unit tests for `default_apps` display sanitization and candidate assembly.
//!
//! Note: Existing `extended_mime_role_copy_passes_single_language_validation` remains verbatim in
//! the parent `apps_peripherals/tests.rs` module.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DefaultAppRole, DesktopAppEntry, ExtendedMimeRole};

use super::candidates::{
    assemble_extended_candidate_labels, extended_mime_role_copy, filter_apps_for_core_role,
};
use super::sanitize::{
    format_default_app_err_feedback, format_default_app_ok_feedback, sanitize_display_text,
};

fn mock_app(id: &str, name_en: &str, categories: &[&str]) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: name_en.to_string(),
        name_zh: None,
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
    let nasty = " \t\nFirefox\r\n\u{00A0}\u{202E}\u{2066}\u{200F}\u{061C}\u{0007}Browser\u{3000}Nightly\u{0085} ";
    assert_eq!(sanitize_display_text(nasty, 64), "Firefox Browser Nightly");

    // Trailing whitespace immediately before the ellipsis must be trimmed.
    assert_eq!(sanitize_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_display_text("Alpha Beta", 6), "Alpha…");
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Empty/control-only error payloads fall back to pure single-language unknown-error copy.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
        let (safe_err, toast) = format_default_app_err_feedback("\u{202E}\r\n\u{0007}", loc, false);
        assert_eq!(validate_single_language_copy(d_loc, &safe_err), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &toast), Ok(()));

        let (ext_err, ext_toast) =
            format_default_app_err_feedback("\u{2066}\t\u{009B}", loc, true);
        assert_eq!(validate_single_language_copy(d_loc, &ext_err), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &ext_toast), Ok(()));

        let (safe_id, ok_toast) =
            format_default_app_ok_feedback("mpv\u{202E}\n.desktop", loc, true);
        assert_eq!(safe_id, "mpv .desktop");
        assert!(ok_toast.contains(&safe_id));
        assert!(!ok_toast.contains('\n') && !ok_toast.contains('\u{202E}'));

        for role in ExtendedMimeRole::ALL {
            let (title, sub, _icon) = extended_mime_role_copy(role, loc);
            assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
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

    let core = filter_apps_for_core_role(
        &apps,
        DefaultAppRole::Browser,
        Some("invalid-without-suffix"),
        UiLocale::EnUs,
    );
    assert_eq!(core.len(), 2);
    assert_eq!(core[0].0, raw_id);
    assert!(!core[0].1.contains('\n') && !core[0].1.contains('\r') && !core[0].1.contains('\u{202E}'));
    assert!(!core[0].1.contains('\u{0007}') && !core[0].1.contains('\t'));
    assert_eq!(core[0].1, "Evil App Viewer (org.example.evil.desktop)");

    let mut many_ids: Vec<String> = (0..18).map(|i| format!("app-{i}.desktop")).collect();
    many_ids.insert(0, raw_id.to_string());
    let extended = assemble_extended_candidate_labels(
        &apps,
        &many_ids,
        Some(raw_id),
        UiLocale::EnUs,
    );
    assert_eq!(extended.len(), 14);
    assert_eq!(extended[0].0, raw_id);
    assert_eq!(extended.iter().filter(|(id, _)| id == raw_id).count(), 1);
    assert!(!extended[0].1.contains('\u{202E}') && !extended[0].1.contains('\n'));
}
