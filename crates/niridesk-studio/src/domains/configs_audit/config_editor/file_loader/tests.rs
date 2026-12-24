//! Focused unit tests for `configs_audit::config_editor::file_loader`.

use std::path::Path;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::weak_and_load::{format_display_config_path, resolve_editor_access_tier_copy};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn format_display_config_path_strips_bidi_and_control_chars() {
    let clean = format_display_config_path(Path::new("/etc/niri/\u{202E}config\u{0007}.kdl"));
    assert_eq!(clean, "/etc/niri/config.kdl");

    let rel = format_display_config_path(Path::new("conf/input\u{2066}.kdl"));
    assert!(rel.starts_with('/'));
    assert!(rel.ends_with("conf/input.kdl"));
    assert!(!rel.contains('\u{2066}'));
}

#[test]
fn editor_access_tier_badges_and_messages_pass_single_language_audit() {
    let tiers = [
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (false, false, false),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
        for (entry_ro, global_ro, entry_polkit) in tiers {
            for exists in [false, true] {
                let copy = resolve_editor_access_tier_copy(
                    entry_ro,
                    global_ro,
                    entry_polkit,
                    exists,
                    2,
                    ro_tip,
                    loc,
                );
                assert_eq!(validate_single_language_copy(d_loc, copy.ro_label), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, copy.save_tooltip), Ok(()));
                if let Some(tip) = copy.undo_tooltip {
                    assert_eq!(validate_single_language_copy(d_loc, tip), Ok(()));
                }
                assert_eq!(validate_single_language_copy(d_loc, &copy.backup_label), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, copy.status_text), Ok(()));
            }
        }
    }
}
