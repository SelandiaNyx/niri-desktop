//! Unit tests for Studio Domain 10 (`configs_audit`) sub-tab metadata, single-language copy
//! hygiene, audit severity badges, Polkit error classification, and snapshot title localization.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AuditSeverity, ConfigCategory, ConfigSnapshotMeta, KernelModuleState, KernelTunablesSnapshot,
    PacFileEntry, PacFileKind,
};

use super::backup_reset::localize_snapshot_title;
use super::config_editor::{category_label, format_count_badge};
use super::kernel_modules::{
    format_loaded_modules_badge, format_module_state_badge, format_vm_readout, thp_badge_copy,
};
use super::pacnew_audit::{
    format_pac_count_badge, format_pac_kind_badge, format_pac_status_badge, sanitize_audit_text,
    severity_badge_copy,
};
use super::{PolkitOpError, classify_polkit_error, format_hero_audit_badge, subtab_specs};
use crate::domains::BadgeKind;

#[test]
fn subtab_labels_categories_audit_and_new_domain_copy_obey_single_locale() {
    for loc in UiLocale::ALL {
        for (_slug, title, _icon) in subtab_specs(loc) {
            validate_single_language_copy(loc, title)
                .unwrap_or_else(|e| panic!("subtab title {title:?} ({loc}) -> {e}"));
        }
    }

    for cat in [
        ConfigCategory::NiriModules,
        ConfigCategory::DesktopApps,
        ConfigCategory::ReadOnlySystemEtc,
    ] {
        for (loc, d_loc) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            let lbl = category_label(cat, loc);
            assert!(!lbl.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()));
        }
    }

    // Verify ALL catalog entry titles and descriptions obey single-language UI copy!
    let mgr = niridesk_sys::ConfigFilesManager::from_default_paths();
    for entry in mgr.catalog() {
        assert_eq!(
            validate_single_language_copy(DesignLocale::ZhCn, &entry.title_zh),
            Ok(()),
            "invalid title_zh for {}: {:?}",
            entry.id,
            entry.title_zh
        );
        assert_eq!(
            validate_single_language_copy(DesignLocale::EnUs, &entry.title_en),
            Ok(()),
            "invalid title_en for {}: {:?}",
            entry.id,
            entry.title_en
        );
        assert_eq!(
            validate_single_language_copy(DesignLocale::ZhCn, &entry.description_zh),
            Ok(()),
            "invalid description_zh for {}: {:?}",
            entry.id,
            entry.description_zh
        );
        assert_eq!(
            validate_single_language_copy(DesignLocale::EnUs, &entry.description_en),
            Ok(()),
            "invalid description_en for {}: {:?}",
            entry.id,
            entry.description_en
        );
    }

    // Verify kernel tunables & module badges/readouts obey single-language UI copy!
    let snap = KernelTunablesSnapshot {
        thp_enabled: "madvise".into(),
        thp_defrag: "defer+madvise".into(),
        vm_swappiness: Some(60),
        vm_max_map_count: Some(1_048_576),
        vm_vfs_cache_pressure: Some(50),
        pacman_parallel_downloads: Some(10),
        pacman_color_enabled: true,
    };
    for (loc, d_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        for mode in ["madvise", "always", "never", "unavailable"] {
            let (txt, _) = thp_badge_copy(mode, loc);
            assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
        }
        assert_eq!(
            validate_single_language_copy(d_loc, &format_vm_readout(&snap, loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(d_loc, &format_count_badge(12, loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(d_loc, &format_loaded_modules_badge(140, loc)),
            Ok(())
        );
        for st in [
            KernelModuleState::Live,
            KernelModuleState::Loading,
            KernelModuleState::Unloading,
        ] {
            let (st_txt, _) = format_module_state_badge(&st, loc);
            assert_eq!(validate_single_language_copy(d_loc, st_txt), Ok(()));
        }
        for count in [0_usize, 3] {
            let (pac_txt, _) = format_pac_count_badge(count, loc);
            assert_eq!(validate_single_language_copy(d_loc, &pac_txt), Ok(()));
        }
        for kind in [PacFileKind::Pacnew, PacFileKind::Pacsave] {
            assert_eq!(
                validate_single_language_copy(d_loc, format_pac_kind_badge(kind)),
                Ok(())
            );
        }
    }

    // Verify PacFileEntry status badges across all conditions
    let sample_pac = PacFileEntry {
        kind: PacFileKind::Pacnew,
        pac_path: PathBuf::from("/etc/pacman.conf.pacnew"),
        live_path: PathBuf::from("/etc/pacman.conf"),
        relative_pac_path: "pacman.conf.pacnew".into(),
        relative_live_path: "pacman.conf".into(),
        live_exists: true,
        requires_root_read: false,
        is_binary: false,
        is_sensitive_auth: false,
        identical: false,
        diff_text: Some("--- a/pacman.conf\n+++ b/pacman.conf\n+Color\n".into()),
    };
    for loc in UiLocale::ALL {
        for variant in [
            sample_pac.clone(),
            PacFileEntry {
                is_sensitive_auth: true,
                ..sample_pac.clone()
            },
            PacFileEntry {
                requires_root_read: true,
                ..sample_pac.clone()
            },
            PacFileEntry {
                identical: true,
                ..sample_pac.clone()
            },
            PacFileEntry {
                live_exists: false,
                ..sample_pac.clone()
            },
        ] {
            let (txt, _) = format_pac_status_badge(&variant, loc);
            validate_single_language_copy(loc, txt).unwrap();
        }
    }

    let (ok_zh, kind_ok) = severity_badge_copy(AuditSeverity::Ok, UiLocale::ZhCn);
    assert_eq!(ok_zh, "正常");
    assert!(matches!(kind_ok, BadgeKind::Ok));
    let (err_en, kind_err) = severity_badge_copy(AuditSeverity::Error, UiLocale::EnUs);
    assert_eq!(err_en, "Error");
    assert!(matches!(kind_err, BadgeKind::Err));

    let sanitized = sanitize_audit_text(
        "Pipeline check failed with timeout",
        "检测到系统链路异常，请展开查看详情",
        "Pipeline check failed with timeout",
        UiLocale::ZhCn,
    );
    assert_eq!(sanitized, "检测到系统链路异常，请展开查看详情");

    for loc in UiLocale::ALL {
        validate_single_language_copy(loc, &format_hero_audit_badge(6, 7, loc)).unwrap();
    }
    assert_eq!(
        classify_polkit_error(niridesk_sys::SystemOpsError::PermissionDenied(
            "cancelled".into()
        )),
        PolkitOpError::CancelledOrDenied("cancelled".into())
    );
    assert_eq!(
        classify_polkit_error(niridesk_sys::SystemOpsError::CommandFailed("exit 1".into())),
        PolkitOpError::Failed("command failed: exit 1".into())
    );

    let meta = ConfigSnapshotMeta {
        id: "manual-123".into(),
        label: "pre-edit".into(),
        created_at_ms: 1_700_000_000_000,
        file_count: 5,
        snapshot_dir: PathBuf::from("/tmp/snap"),
    };
    assert_eq!(
        localize_snapshot_title(&meta, 0, UiLocale::ZhCn),
        "配置恢复快照 #01"
    );
    assert_eq!(
        localize_snapshot_title(&meta, 1, UiLocale::EnUs),
        "pre-edit"
    );
}
