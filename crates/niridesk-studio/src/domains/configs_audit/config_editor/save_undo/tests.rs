//! Unit tests for `config_editor::save_undo` mutation target classification,
//! async result gating, save/undo guard truth tables, error classification,
//! hostile-detail sanitization, and single-language copy purity.

use std::io;
use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory, ConfigSyntaxKind, SystemOpsError};

use super::super::helpers::{
    EDITOR_ERROR_MAX_CHARS, LiveReloadOutcome, UndoErrorKind, can_edit_editor_buffer,
    can_save_editor_buffer, can_undo_editor_buffer, can_validate_editor_buffer, category_label,
    classify_undo_error, format_backup_count_badge, format_count_badge,
    format_save_success_message, format_undo_success_message, sanitize_editor_display_text,
    should_apply_async_editor_result,
};
use super::ConfigMutationTargets;

fn entry(id: &str, category: ConfigCategory) -> ConfigCatalogEntry {
    ConfigCatalogEntry {
        id: id.to_string(),
        category,
        syntax: ConfigSyntaxKind::PlainText,
        path: PathBuf::from("/tmp/mock.conf"),
        read_only: false,
        requires_polkit: false,
        exists: true,
        title_zh: "mock".to_string(),
        title_en: "mock".to_string(),
        description_zh: "mock".to_string(),
        description_en: "mock".to_string(),
    }
}

fn entry_with_flags(
    id: &str,
    category: ConfigCategory,
    read_only: bool,
    requires_polkit: bool,
) -> ConfigCatalogEntry {
    let mut e = entry(id, category);
    e.read_only = read_only;
    e.requires_polkit = requires_polkit;
    e
}

fn assert_no_controls_or_bidi(text: &str) {
    for ch in text.chars() {
        assert!(!ch.is_control(), "unexpected control char {ch:?} in {text:?}");
        assert!(
            !matches!(
                ch,
                '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            ),
            "unexpected Bidi/format char {ch:?} in {text:?}"
        );
    }
}

#[test]
fn config_mutation_targets_classify_niri_fcitx_shell_and_tunables() {
    let niri = ConfigMutationTargets::from_entry(&entry(
        "niri.desktop_settings",
        ConfigCategory::NiriModules,
    ));
    assert!(niri.is_niri && !niri.is_fcitx && !niri.is_shell_state && !niri.needs_tunable_sync);

    let fcitx =
        ConfigMutationTargets::from_entry(&entry("app.fcitx5_profile", ConfigCategory::DesktopApps));
    assert!(!fcitx.is_niri && fcitx.is_fcitx && !fcitx.is_shell_state && !fcitx.needs_tunable_sync);

    let shell = ConfigMutationTargets::from_entry(&entry(
        "state.appearance",
        ConfigCategory::DesktopApps,
    ));
    assert!(!shell.is_niri && !shell.is_fcitx && shell.is_shell_state && !shell.needs_tunable_sync);

    let sysctl = ConfigMutationTargets::from_entry(&entry(
        "etc.sysctl_studio",
        ConfigCategory::ReadOnlySystemEtc,
    ));
    assert!(
        !sysctl.is_niri
            && !sysctl.is_fcitx
            && !sysctl.is_shell_state
            && sysctl.needs_tunable_sync
    );
}

#[test]
fn config_mutation_targets_cover_real_catalog_ids_prefixes_and_overlaps() {
    // `is_niri` tracks category strictly, not the `"niri."` ID prefix.
    let niri_by_cat =
        ConfigMutationTargets::from_entry(&entry("custom.file", ConfigCategory::NiriModules));
    assert!(niri_by_cat.is_niri && !niri_by_cat.is_fcitx && !niri_by_cat.is_shell_state);

    let niri_prefix_only = ConfigMutationTargets::from_entry(&entry(
        "niri.custom_binds",
        ConfigCategory::DesktopApps,
    ));
    assert!(!niri_prefix_only.is_niri);

    // `is_fcitx` is a case-sensitive substring match.
    assert!(
        ConfigMutationTargets::from_entry(&entry("app.fcitx5", ConfigCategory::DesktopApps))
            .is_fcitx
    );
    assert!(
        ConfigMutationTargets::from_entry(&entry(
            "custom.my_fcitx_override",
            ConfigCategory::DesktopApps
        ))
        .is_fcitx
    );
    assert!(
        !ConfigMutationTargets::from_entry(&entry("app.FCITX5", ConfigCategory::DesktopApps))
            .is_fcitx
    );

    // Every `is_shell_state` trigger branch.
    for shell_id in [
        "state.rail_layout",
        "app.appearance_custom",
        "app.language_prefs",
        "app.night_light",
        "app.power_profile",
        "app.performance_tune",
    ] {
        let t = ConfigMutationTargets::from_entry(&entry(shell_id, ConfigCategory::DesktopApps));
        assert!(t.is_shell_state, "expected shell_state for {shell_id}");
    }
    for non_shell_id in ["foo.state.bar", "app.Appearance", "STATE.foo"] {
        let t =
            ConfigMutationTargets::from_entry(&entry(non_shell_id, ConfigCategory::DesktopApps));
        assert!(!t.is_shell_state, "unexpected shell_state for {non_shell_id}");
    }

    // `needs_tunable_sync` uses exact ID matching only.
    for sync_id in ["etc.pacman", "etc.thp_madvise", "etc.sysctl_studio"] {
        let t =
            ConfigMutationTargets::from_entry(&entry(sync_id, ConfigCategory::ReadOnlySystemEtc));
        assert!(t.needs_tunable_sync, "expected tunable sync for {sync_id}");
    }
    for non_sync_id in [
        "etc.pacman.bak",
        "etc.sysctl",
        "etc.makepkg",
        "etc.mkinitcpio",
        "etc.zram",
        "etc.fstab",
    ] {
        let t = ConfigMutationTargets::from_entry(&entry(
            non_sync_id,
            ConfigCategory::ReadOnlySystemEtc,
        ));
        assert!(!t.needs_tunable_sync, "unexpected tunable sync for {non_sync_id}");
    }

    // Multi-flag overlaps are permitted (flags are independent booleans).
    let niri_perf = ConfigMutationTargets::from_entry(&entry(
        "niri.performance_rules",
        ConfigCategory::NiriModules,
    ));
    assert!(niri_perf.is_niri && !niri_perf.is_fcitx && niri_perf.is_shell_state);

    let fcitx_power = ConfigMutationTargets::from_entry(&entry(
        "state.fcitx_power",
        ConfigCategory::DesktopApps,
    ));
    assert!(!fcitx_power.is_niri && fcitx_power.is_fcitx && fcitx_power.is_shell_state);

    let pacman_in_niri =
        ConfigMutationTargets::from_entry(&entry("etc.pacman", ConfigCategory::NiriModules));
    assert!(pacman_in_niri.is_niri && pacman_in_niri.needs_tunable_sync);

    let fcitx_appearance = ConfigMutationTargets::from_entry(&entry(
        "app.fcitx_appearance",
        ConfigCategory::DesktopApps,
    ));
    assert!(fcitx_appearance.is_fcitx && fcitx_appearance.is_shell_state);

    // Unclassified real catalog entries keep all flags false.
    for (id, cat) in [
        ("app.alacritty", ConfigCategory::DesktopApps),
        ("app.gtk4", ConfigCategory::DesktopApps),
        ("app.fish", ConfigCategory::DesktopApps),
        ("app.mangohud", ConfigCategory::DesktopApps),
        ("etc.hosts", ConfigCategory::ReadOnlySystemEtc),
        ("etc.environment", ConfigCategory::ReadOnlySystemEtc),
        ("etc.fstab", ConfigCategory::ReadOnlySystemEtc),
        ("etc.greetd", ConfigCategory::ReadOnlySystemEtc),
        ("", ConfigCategory::DesktopApps),
    ] {
        let t = ConfigMutationTargets::from_entry(&entry(id, cat));
        assert_eq!(
            t,
            ConfigMutationTargets {
                is_niri: false,
                is_fcitx: false,
                is_shell_state: false,
                needs_tunable_sync: false,
            },
            "expected all-false targets for {id:?}"
        );
    }

    // `read_only` and `requires_polkit` do not alter target classification.
    assert_eq!(
        ConfigMutationTargets::from_entry(&entry_with_flags(
            "etc.pacman",
            ConfigCategory::ReadOnlySystemEtc,
            true,
            true,
        )),
        ConfigMutationTargets::from_entry(&entry("etc.pacman", ConfigCategory::ReadOnlySystemEtc))
    );
}

#[test]
fn async_editor_result_gating_handles_generation_and_spec_boundaries() {
    assert!(should_apply_async_editor_result(0, 0, Some("niri.layout"), "niri.layout"));
    assert!(should_apply_async_editor_result(
        u64::MAX,
        u64::MAX,
        Some("etc.pacman"),
        "etc.pacman"
    ));
    assert!(!should_apply_async_editor_result(
        u64::MAX,
        u64::MAX - 1,
        Some("etc.pacman"),
        "etc.pacman"
    ));
    assert!(!should_apply_async_editor_result(
        0,
        1,
        Some("etc.pacman"),
        "etc.pacman"
    ));
    assert!(!should_apply_async_editor_result(3, 3, None, "niri.layout"));

    assert!(should_apply_async_editor_result(1, 1, Some(""), ""));
    assert!(!should_apply_async_editor_result(1, 1, Some(""), "niri.layout"));
    assert!(!should_apply_async_editor_result(
        2,
        2,
        Some("etc.pacman"),
        "etc.pacman.d"
    ));
    assert!(!should_apply_async_editor_result(
        2,
        2,
        Some(" niri.layout"),
        "niri.layout"
    ));
    assert!(!should_apply_async_editor_result(
        2,
        2,
        Some("niri.Layout"),
        "niri.layout"
    ));
}

#[test]
fn editor_guard_predicates_satisfy_exhaustive_truth_table() {
    for entry_ro in [false, true] {
        for global_ro in [false, true] {
            for load_failed in [false, true] {
                for mutation_busy in [false, true] {
                    let writable = !entry_ro && !global_ro && !load_failed && !mutation_busy;
                    let can_edit =
                        can_edit_editor_buffer(entry_ro, global_ro, load_failed, mutation_busy);
                    let can_save =
                        can_save_editor_buffer(entry_ro, global_ro, load_failed, mutation_busy);
                    assert_eq!(can_edit, writable);
                    assert_eq!(can_save, writable);
                    assert_eq!(can_edit, can_save);

                    let expected_validate = !entry_ro && !load_failed && !mutation_busy;
                    assert_eq!(
                        can_validate_editor_buffer(entry_ro, load_failed, mutation_busy),
                        expected_validate
                    );

                    for backup_count in [0_usize, 1, 10, usize::MAX] {
                        assert_eq!(
                            can_undo_editor_buffer(
                                entry_ro,
                                global_ro,
                                load_failed,
                                mutation_busy,
                                backup_count
                            ),
                            writable && backup_count > 0
                        );
                    }
                }
            }
        }
    }

    // Global read-only locks edit/save/undo while keeping syntax validation available.
    assert!(!can_edit_editor_buffer(false, true, false, false));
    assert!(!can_save_editor_buffer(false, true, false, false));
    assert!(!can_undo_editor_buffer(false, true, false, false, 5));
    assert!(can_validate_editor_buffer(false, false, false));
}

#[test]
fn classify_undo_error_distinguishes_variants_and_case_sensitivity() {
    assert_eq!(
        classify_undo_error(&SystemOpsError::PermissionDenied(String::new())),
        UndoErrorKind::CancelledOrDenied
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::PermissionDenied("cancelled".into())),
        UndoErrorKind::CancelledOrDenied
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation(
            "no saved backup for etc.pacman".into()
        )),
        UndoErrorKind::NoBackup
    );

    // Substring match is strictly case-sensitive and scoped to `SystemOpsError::Validation`.
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("No saved backup".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Validation("syntax error".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::CommandFailed("pkexec exited".into())),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "no saved backup"
        ))),
        UndoErrorKind::Other
    );
    assert_eq!(
        classify_undo_error(&SystemOpsError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denied"
        ))),
        UndoErrorKind::Other
    );
    if let Err(json_err) = serde_json::from_str::<serde_json::Value>("{") {
        assert_eq!(
            classify_undo_error(&SystemOpsError::Json(json_err)),
            UndoErrorKind::Other
        );
    } else {
        panic!("expected malformed JSON error");
    }
}

#[test]
fn editor_badges_and_category_labels_obey_single_language_copy() {
    for cat in [
        ConfigCategory::NiriModules,
        ConfigCategory::DesktopApps,
        ConfigCategory::ReadOnlySystemEtc,
    ] {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, category_label(cat, loc)),
                Ok(())
            );
        }
    }

    for count in [0_usize, 1, 42] {
        for loc in UiLocale::ALL {
            let badge = format_count_badge(count, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
    }

    for count in [0_usize, 1, 10, usize::MAX] {
        assert_eq!(format_backup_count_badge(count, UiLocale::ZhCn), format!("{count} 份备份"));
        assert_eq!(format_backup_count_badge(count, UiLocale::EnUs), format!("{count} Backups"));
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &format_backup_count_badge(count, loc)),
                Ok(())
            );
        }
    }
}

#[test]
fn save_and_undo_messages_handle_polkit_reload_outcomes_and_sanitization() {
    let hostile = format!("\u{202E}err\r\nline\x07\t{}", "e".repeat(300));

    for loc in UiLocale::ALL {
        // Polkit save collapses NotApplicable / Succeeded into the same OK notice.
        for ok_outcome in [
            LiveReloadOutcome::NotApplicable,
            LiveReloadOutcome::Succeeded,
        ] {
            let (warn, msg) = format_save_success_message(true, &ok_outcome, loc);
            assert!(!warn);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
        // Polkit save surfaces sanitized MissingTool notice matching non-Polkit/undo.
        let (warn_pk_miss, msg_pk_miss) = format_save_success_message(
            true,
            &LiveReloadOutcome::MissingTool("fcitx5-remote"),
            loc,
        );
        assert!(!warn_pk_miss);
        assert!(msg_pk_miss.contains("fcitx5-remote"));
        if loc.is_en() {
            assert_eq!(validate_single_language_copy(loc, &msg_pk_miss), Ok(()));
        }

        // Polkit save with reload failure warns and sanitizes/truncates error detail.
        let (warn_pk, msg_pk) =
            format_save_success_message(true, &LiveReloadOutcome::Failed(hostile.clone()), loc);
        assert!(warn_pk);
        assert_no_controls_or_bidi(&msg_pk);
        let pk_prefix = match loc {
            UiLocale::ZhCn => "已通过管理员鉴权写入系统配置，但实时重载失败：",
            UiLocale::EnUs => "Committed system config via Polkit, but live reload failed: ",
        };
        let pk_detail = msg_pk.strip_prefix(pk_prefix).unwrap_or("");
        assert!(pk_detail.starts_with("err line e"));
        assert!(pk_detail.ends_with('…'));
        assert_eq!(pk_detail.chars().count(), EDITOR_ERROR_MAX_CHARS);

        // Non-Polkit save variants.
        for ok_outcome in [LiveReloadOutcome::Succeeded, LiveReloadOutcome::NotApplicable] {
            let (warn, msg) = format_save_success_message(false, &ok_outcome, loc);
            assert!(!warn);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
        let (warn_miss, msg_miss) = format_save_success_message(
            false,
            &LiveReloadOutcome::MissingTool("fcitx5-remote"),
            loc,
        );
        assert!(!warn_miss);
        assert!(msg_miss.contains("fcitx5-remote"));
        if loc.is_en() {
            assert_eq!(validate_single_language_copy(loc, &msg_miss), Ok(()));
        }
        let (warn_sf, msg_sf) =
            format_save_success_message(false, &LiveReloadOutcome::Failed(hostile.clone()), loc);
        assert!(warn_sf);
        assert_no_controls_or_bidi(&msg_sf);
        let sf_prefix = match loc {
            UiLocale::ZhCn => "已创建备份并保存配置，但实时重载失败：",
            UiLocale::EnUs => "Saved configuration with backup, but live reload failed: ",
        };
        let sf_detail = msg_sf.strip_prefix(sf_prefix).unwrap_or("");
        assert!(sf_detail.starts_with("err line e"));
        assert!(sf_detail.ends_with('…'));
        assert_eq!(sf_detail.chars().count(), EDITOR_ERROR_MAX_CHARS);

        // Undo variants.
        for ok_outcome in [LiveReloadOutcome::Succeeded, LiveReloadOutcome::NotApplicable] {
            let (warn, msg) = format_undo_success_message(&ok_outcome, loc);
            assert!(!warn);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
        let (warn_um, msg_um) =
            format_undo_success_message(&LiveReloadOutcome::MissingTool("fcitx5-remote"), loc);
        assert!(!warn_um);
        assert!(msg_um.contains("fcitx5-remote"));
        if loc.is_en() {
            assert_eq!(validate_single_language_copy(loc, &msg_um), Ok(()));
        }
        let (warn_uf, msg_uf) =
            format_undo_success_message(&LiveReloadOutcome::Failed(hostile.clone()), loc);
        assert!(warn_uf);
        assert_no_controls_or_bidi(&msg_uf);
        let uf_prefix = match loc {
            UiLocale::ZhCn => "已恢复最近一次备份，但实时重载失败：",
            UiLocale::EnUs => "Restored most recent backup, but live reload failed: ",
        };
        let uf_detail = msg_uf.strip_prefix(uf_prefix).unwrap_or("");
        assert!(uf_detail.starts_with("err line e"));
        assert!(uf_detail.ends_with('…'));
        assert_eq!(uf_detail.chars().count(), EDITOR_ERROR_MAX_CHARS);
    }

    // Dialog path cap (256) used by `save_action.rs` and `undo_action.rs`.
    let hostile_path = format!("/etc/\u{202E}bad\r\npath\x07/{}", "p".repeat(300));
    let safe_path = sanitize_editor_display_text(&hostile_path, 256);
    assert_no_controls_or_bidi(&safe_path);
    assert!(safe_path.starts_with("/etc/bad path/p"));
    assert!(safe_path.ends_with('…'));
    assert_eq!(safe_path.chars().count(), 256);
}
