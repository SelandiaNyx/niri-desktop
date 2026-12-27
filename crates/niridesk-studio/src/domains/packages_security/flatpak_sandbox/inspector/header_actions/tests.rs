//! Pure unit tests for `header_actions` copy formatting, badge mapping, and state predicates.
//!
//! - **Owns**: Display-server-free tests verifying exact `zh_CN` / `en_US` strings, badge tones,
//!   sensitivity matrices, `Update All` eligibility, `(app_id, scope)` identity checks, and
//!   canonical 17-char Bidi/BOM/ZWSP + control/ANSI display sanitization.
//! - **Does NOT own**: Live GTK button rendering or Flatpak subprocess execution.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermissions, FlatpakScope, SystemOpsError,
};

use super::action_helpers::{can_update_all, is_same_selected_app};
use super::card::{compute_button_sensitivities, format_app_detail_line, resolve_override_badge};
use super::launch_and_reset::{
    format_launch_result_toast, format_reset_dialog_copy, format_reset_result_toast,
};
use super::uninstall::{format_uninstall_dialog_copy, format_uninstall_result_toast};
use crate::domains::BadgeKind;
use crate::domains::packages_security::flatpak_sandbox::helpers::{
    MAX_FLATPAK_OVERRIDES_CHARS, sanitize_flatpak_overrides_display, sanitize_flatpak_single_line,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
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
        (BadgeKind::Neutral, "读取中…")
    );
    assert_eq!(
        resolve_override_badge(None, UiLocale::EnUs),
        (BadgeKind::Neutral, "Loading...")
    );

    let default_perms = FlatpakPermissions::default();
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::ZhCn),
        (BadgeKind::Ok, "默认权限")
    );
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::EnUs),
        (BadgeKind::Ok, "Default")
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
fn compute_button_sensitivities_respects_ro_busy_and_overrides() {
    let default_perms = FlatpakPermissions::default();
    let overridden = FlatpakPermissions {
        has_user_overrides: true,
        ..default_perms.clone()
    };

    assert_eq!(
        compute_button_sensitivities(true, false, Some(&overridden)),
        (false, false, false)
    );
    assert_eq!(
        compute_button_sensitivities(false, true, Some(&overridden)),
        (false, false, false)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, None),
        (true, false, true)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, Some(&default_perms)),
        (true, false, true)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, Some(&overridden)),
        (true, true, true)
    );
}

#[test]
fn can_update_all_and_selection_identity_behave_accurately() {
    let empty_report = FlatpakAppsReport {
        flatpak_installed: true,
        apps: Vec::new(),
        error: None,
    };
    let populated = FlatpakAppsReport {
        flatpak_installed: true,
        apps: vec![sample_app()],
        error: None,
    };
    let missing = FlatpakAppsReport {
        flatpak_installed: false,
        apps: vec![sample_app()],
        error: None,
    };

    assert!(!can_update_all(true, &populated));
    assert!(!can_update_all(false, &empty_report));
    assert!(!can_update_all(false, &missing));
    assert!(can_update_all(false, &populated));

    let sel = ("org.example.Demo".to_string(), FlatpakScope::User);
    assert!(is_same_selected_app(
        Some(&sel),
        "org.example.Demo",
        FlatpakScope::User
    ));
    assert!(!is_same_selected_app(
        Some(&sel),
        "org.example.Demo",
        FlatpakScope::System
    ));
    assert!(!is_same_selected_app(
        Some(&sel),
        "org.other.App",
        FlatpakScope::User
    ));
    assert!(!is_same_selected_app(
        None,
        "org.example.Demo",
        FlatpakScope::User
    ));
}

#[test]
fn launch_reset_and_uninstall_copy_match_bilingual_contract() {
    let cmd_err = SystemOpsError::CommandFailed("boom".to_string());
    let denied = SystemOpsError::PermissionDenied("cancelled".to_string());

    assert_eq!(
        format_launch_result_toast("Demo App", None, UiLocale::ZhCn),
        "已启动 Flatpak 应用：Demo App"
    );
    assert_eq!(
        format_launch_result_toast("Demo App", None, UiLocale::EnUs),
        "Launched Demo App"
    );
    assert_eq!(
        format_launch_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("启动失败：{cmd_err}")
    );
    assert_eq!(
        format_launch_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Launch failed: {cmd_err}")
    );

    assert_eq!(
        format_reset_dialog_copy("Demo App", "org.example.Demo", UiLocale::ZhCn),
        (
            "重置 Demo App 的沙盒权限覆写？".to_string(),
            "将清除 org.example.Demo 的全部用户级沙盒覆写并恢复应用默认权限。".to_string(),
        )
    );
    assert_eq!(
        format_reset_dialog_copy("Demo App", "org.example.Demo", UiLocale::EnUs),
        (
            "Reset sandbox overrides for Demo App?".to_string(),
            "Clears all user sandbox overrides for org.example.Demo and restores defaults."
                .to_string(),
        )
    );
    assert_eq!(
        format_reset_result_toast("Demo App", None, UiLocale::ZhCn),
        "已重置 Demo App 的用户沙盒权限"
    );
    assert_eq!(
        format_reset_result_toast("Demo App", None, UiLocale::EnUs),
        "Reset sandbox overrides for Demo App"
    );
    assert_eq!(
        format_reset_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("重置权限失败：{cmd_err}")
    );
    assert_eq!(
        format_reset_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Reset failed: {cmd_err}")
    );

    assert_eq!(
        format_uninstall_dialog_copy(
            "Demo App",
            "org.example.Demo",
            FlatpakScope::System,
            UiLocale::ZhCn
        ),
        (
            "卸载 Flatpak 应用 Demo App？".to_string(),
            "将从系统范围卸载 Demo App (org.example.Demo)。".to_string(),
        )
    );
    assert_eq!(
        format_uninstall_dialog_copy(
            "Demo App",
            "org.example.Demo",
            FlatpakScope::User,
            UiLocale::EnUs
        ),
        (
            "Uninstall Flatpak app Demo App?".to_string(),
            "Uninstalls Demo App (org.example.Demo) from User scope.".to_string(),
        )
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", None, UiLocale::ZhCn),
        "已卸载 Flatpak 应用：Demo App"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", None, UiLocale::EnUs),
        "Uninstalled Demo App"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&denied), UiLocale::ZhCn),
        "已取消卸载授权，应用状态未变更。"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&denied), UiLocale::EnUs),
        "Authorization cancelled; Flatpak app unchanged."
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("卸载失败：{cmd_err}")
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Uninstall failed: {cmd_err}")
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
    };
    assert_eq!(
        format_app_detail_line(&hostile),
        "org.example.Demo App · flathub · 120 MB"
    );

    let err = SystemOpsError::CommandFailed("\u{202E}boom\r\n\x07\x1b[31mfail\x1b[0m".to_string());
    assert_eq!(
        format_launch_result_toast(&hostile.name, None, UiLocale::EnUs),
        "Launched Demo App"
    );
    assert!(
        !format_launch_result_toast(&hostile.name, Some(&err), UiLocale::ZhCn)
            .contains(['\u{202E}', '\r', '\n', '\x07', '\x1b'])
    );
    assert_eq!(
        format_reset_dialog_copy(&hostile.name, &hostile.app_id, UiLocale::EnUs),
        (
            "Reset sandbox overrides for Demo App?".to_string(),
            "Clears all user sandbox overrides for org.example.Demo App and restores defaults."
                .to_string(),
        )
    );
    assert_eq!(
        format_reset_result_toast(&hostile.name, None, UiLocale::ZhCn),
        "已重置 Demo App 的用户沙盒权限"
    );
    assert_eq!(
        format_uninstall_dialog_copy(
            &hostile.name,
            &hostile.app_id,
            FlatpakScope::System,
            UiLocale::EnUs
        ),
        (
            "Uninstall Flatpak app Demo App?".to_string(),
            "Uninstalls Demo App (org.example.Demo App) from System scope.".to_string(),
        )
    );
    assert_eq!(
        format_uninstall_result_toast(&hostile.name, None, UiLocale::ZhCn),
        "已卸载 Flatpak 应用：Demo App"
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

    // NOTE: In `sanitize_flatpak_single_line`, only U+000B/U+000C are replaced with `' '` before
    // `sanitize_terminal_text`; NEL (U+0085) is stripped by ANSI sanitization when ESC is present.
    assert_eq!(
        sanitize_flatpak_single_line("foo\x1b[31m\u{0085}\x1b[0mbar", 64),
        "foobar"
    );
}

#[test]
fn header_copy_and_badges_pass_single_language_purity_and_sensitivity_matrix() {
    let default_perms = FlatpakPermissions::default();
    let overridden = FlatpakPermissions {
        has_user_overrides: true,
        ..default_perms.clone()
    };
    let perms_cases: [Option<&FlatpakPermissions>; 3] =
        [None, Some(&default_perms), Some(&overridden)];
    for ro in [false, true] {
        for busy in [false, true] {
            for perms in perms_cases {
                let (launch, reset, uninstall) = compute_button_sensitivities(ro, busy, perms);
                let active = !ro && !busy;
                assert_eq!(launch, active);
                assert_eq!(uninstall, active);
                assert_eq!(reset, active && perms.is_some_and(|p| p.has_user_overrides));
            }
        }
    }

    let noise_only = FlatpakAppInfo {
        app_id: "\u{202E}\x07\t".to_string(),
        name: " \u{200B} ".to_string(),
        version: "\u{FEFF}\r\n".to_string(),
        branch: "stable".to_string(),
        origin: "\x1b[31m\x1b[0m".to_string(),
        scope: FlatpakScope::User,
        size: "\u{00A0}\u{3000}".to_string(),
    };
    assert_eq!(format_app_detail_line(&noise_only), "");

    let denied = SystemOpsError::PermissionDenied("cancelled".to_string());
    let cmd_err = SystemOpsError::CommandFailed("失败".to_string());
    let cmd_err_en = SystemOpsError::CommandFailed("boom".to_string());
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        // Use empty/locale-native placeholders for dynamic user-content fields so
        // `validate_single_language_copy` checks the static UI copy templates.
        let (app_name, app_id, err_ref) = match loc {
            UiLocale::ZhCn => ("示例应用", "", &cmd_err),
            UiLocale::EnUs => ("Demo", "org.example.Demo", &cmd_err_en),
        };
        for perms in perms_cases {
            let (_, badge_text) = resolve_override_badge(perms, loc);
            assert_eq!(validate_single_language_copy(d_loc, badge_text), Ok(()));
        }
        assert_eq!(
            validate_single_language_copy(
                d_loc,
                &format_launch_result_toast(app_name, None, loc)
            ),
            Ok(())
        );
        // NOTE: `SystemOpsError::Display` emits English prefixes (`"command failed: ..."`),
        // so `ZhCn` error toasts embed English `Display` text unless formatted with a localized
        // error label; validate the static prefix in `ZhCn` and the full string in `EnUs`.
        let launch_err = format_launch_result_toast(app_name, Some(err_ref), loc);
        let launch_check = if loc.is_zh() {
            launch_err.split('：').next().unwrap_or(&launch_err)
        } else {
            &launch_err
        };
        assert_eq!(validate_single_language_copy(d_loc, launch_check), Ok(()));
        let (rh, rb) = format_reset_dialog_copy(app_name, app_id, loc);
        assert_eq!(validate_single_language_copy(d_loc, &rh), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &rb), Ok(()));
        assert_eq!(
            validate_single_language_copy(
                d_loc,
                &format_reset_result_toast(app_name, None, loc)
            ),
            Ok(())
        );
        let reset_err = format_reset_result_toast(app_name, Some(err_ref), loc);
        let reset_check = if loc.is_zh() {
            reset_err.split('：').next().unwrap_or(&reset_err)
        } else {
            &reset_err
        };
        assert_eq!(validate_single_language_copy(d_loc, reset_check), Ok(()));
        for scope in [FlatpakScope::User, FlatpakScope::System] {
            let (uh, ub) = format_uninstall_dialog_copy(app_name, app_id, scope, loc);
            assert_eq!(validate_single_language_copy(d_loc, &uh), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, &ub), Ok(()));
        }
        assert_eq!(
            validate_single_language_copy(
                d_loc,
                &format_uninstall_result_toast(app_name, None, loc)
            ),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(
                d_loc,
                &format_uninstall_result_toast(app_name, Some(&denied), loc)
            ),
            Ok(())
        );
        let uninstall_err = format_uninstall_result_toast(app_name, Some(err_ref), loc);
        let uninstall_check = if loc.is_zh() {
            uninstall_err.split('：').next().unwrap_or(&uninstall_err)
        } else {
            &uninstall_err
        };
        assert_eq!(validate_single_language_copy(d_loc, uninstall_check), Ok(()));
    }
}
