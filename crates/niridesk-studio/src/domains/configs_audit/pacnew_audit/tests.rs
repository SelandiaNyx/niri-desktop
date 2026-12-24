//! Unit tests for Domain 10 Sub-Tab 3 health-audit deep-link targets and copy purity.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem};

use super::audit_row_jump_target;
use crate::domains::home_dashboard::deep_link_destination_label;

fn mk_audit_item(layer_index: u8, severity: AuditSeverity, detail_en: &str) -> HealthAuditItem {
    HealthAuditItem {
        layer_index,
        layer_zh: "系统诊断层".into(),
        layer_en: "Diagnostic Layer".into(),
        title_zh: "组件检查".into(),
        title_en: "Component Check".into(),
        severity,
        detail_zh: "详情".into(),
        detail_en: detail_en.into(),
        hint_zh: String::new(),
        hint_en: String::new(),
    }
}

#[test]
fn non_ok_audit_rows_expose_finding_aware_jump_targets_and_pure_copy() {
    let ok_item = mk_audit_item(
        6,
        AuditSeverity::Ok,
        "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 0",
    );
    assert_eq!(audit_row_jump_target(&ok_item), None);

    let cases = [
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 1",
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
        ),
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: active, THP: always, pending .pacnew/.pacsave: 0",
            (StudioTab::ConfigsAudit, "kernel-tunables"),
        ),
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: inactive, THP: madvise, pending .pacnew/.pacsave: 0",
            (StudioTab::StorageServices, "storage-zram-maint"),
        ),
        (
            7,
            AuditSeverity::Error,
            "Niri guards: invalid (custom-window-rules.kdl), Session env: not configured",
            (StudioTab::NotificationsKeybinds, "niri-window-rules"),
        ),
    ];

    for (layer, sev, detail, expected) in cases {
        let item = mk_audit_item(layer, sev, detail);
        let target = audit_row_jump_target(&item).expect("non-OK row must have jump button");
        assert_eq!(target, expected);
        for loc in UiLocale::ALL {
            let tip = deep_link_destination_label(target.0, target.1, loc);
            validate_single_language_copy(loc, tip).unwrap();
            validate_single_language_copy(loc, tr(loc, "前往处理", "Open")).unwrap();
        }
    }
}

#[test]
fn doctor_bundle_export_helpers_normalize_parse_and_stay_locale_pure() {
    use std::path::PathBuf;

    use super::{
        DoctorBundleSummary, ensure_tar_gz_extension, format_doctor_bundle_success,
        parse_doctor_bundle_json,
    };

    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("/tmp/niridesk-doctor")),
        PathBuf::from("/tmp/niridesk-doctor.tar.gz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("/tmp/niridesk-doctor.tar.gz")),
        PathBuf::from("/tmp/niridesk-doctor.tar.gz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("/tmp/niridesk-doctor.tgz")),
        PathBuf::from("/tmp/niridesk-doctor.tgz")
    );

    let ok_json = r#"{
        "report": {"version": "0.2.0"},
        "bundle": {
            "path": "/home/alice/Documents/niridesk-doctor-20261224.tar.gz",
            "bytes": 4096,
            "entries": 8,
            "redactions_applied": 12
        }
    }"#;
    let parsed = parse_doctor_bundle_json(ok_json).expect("valid bundle payload");
    assert_eq!(
        parsed,
        DoctorBundleSummary {
            path: "/home/alice/Documents/niridesk-doctor-20261224.tar.gz".into(),
            bytes: 4096,
            entries: 8,
            redactions_applied: 12,
        }
    );
    assert!(parse_doctor_bundle_json(r#"{"report":{},"bundle":null}"#).is_err());
    assert!(parse_doctor_bundle_json("{not-json").is_err());

    for loc in UiLocale::ALL {
        let msg = format_doctor_bundle_success(&parsed, loc);
        validate_single_language_copy(loc, &msg).expect("bundle summary must be single-language");
    }
}
