//! Unit tests for Studio Domain 10 (`configs_audit`) sub-tab metadata, single-language copy
//! hygiene, audit severity badges, Polkit error classification, snapshot title localization,
//! doctor bundle helpers, and Bidi(17)/control(65)/Unicode-whitespace(18) sanitization.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.
//! - **Safety boundaries**: Zero `env::set_var`, zero hardcoded host paths, clean RAII `TempDir`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AuditSeverity, ConfigCategory, ConfigSnapshotMeta, HealthAuditItem, KernelModuleState,
    KernelTunablesSnapshot, PacFileEntry, PacFileKind, SystemOpsError,
};

use super::backup_reset::localize_snapshot_title;
use super::config_editor::{category_label, format_count_badge};
use super::kernel_modules::{
    format_loaded_modules_badge, format_module_state_badge, format_vm_readout, thp_badge_copy,
};
use super::pacnew_audit::{
    DoctorBundleSummary, audit_row_jump_target, ensure_tar_gz_extension,
    format_doctor_bundle_success, format_pac_count_badge, format_pac_kind_badge,
    format_pac_status_badge, parse_doctor_bundle_json, sanitize_audit_text, severity_badge_copy,
};
use super::{PolkitOpError, classify_polkit_error, format_hero_audit_badge, subtab_specs};
use crate::domains::BadgeKind;

/// Canonical 17 Unicode Bidi and invisible format characters (Trojan Source / UI-spoofing blocklist).
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode whitespace scalars (`\u{0085}` is in C1 controls).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 ASCII/Unicode C0 (`0x00..=0x1F`) and C1 (`0x7F..=0x9F`) control characters.
fn controls_65() -> Vec<char> {
    (0x00u8..=0x1F)
        .chain(0x7F..=0x9F)
        .map(char::from)
        .collect()
}

fn is_forbidden_display_char(ch: char) -> bool {
    ch.is_control() || CANONICAL_17_BIDI.contains(&ch)
}

/// Minimal RAII temporary directory isolated per test by PID and monotonic counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-configs-audit-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create isolated temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_pac_entry() -> PacFileEntry {
    PacFileEntry {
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
    }
}

fn sample_audit_item(severity: AuditSeverity, layer_index: u8) -> HealthAuditItem {
    HealthAuditItem {
        layer_index,
        layer_zh: "系统层".into(),
        layer_en: "System Layer".into(),
        title_zh: "检查项".into(),
        title_en: "Check Item".into(),
        severity,
        detail_zh: "详情".into(),
        detail_en: "Detail".into(),
        hint_zh: "提示".into(),
        hint_en: "Hint".into(),
    }
}

#[test]
fn character_class_fixtures_match_canonical_counts() {
    let ctrls = controls_65();
    assert_eq!(CANONICAL_17_BIDI.len(), 17);
    assert_eq!(ctrls.len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(ctrls.iter().all(|c| c.is_control()));
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !CANONICAL_17_BIDI.contains(c))
    );
}

#[test]
fn subtab_labels_categories_and_catalog_obey_single_locale_and_uniqueness() {
    let mut slugs = Vec::new();
    for loc in UiLocale::ALL {
        let specs = subtab_specs(loc);
        assert_eq!(specs.len(), 4);
        if slugs.is_empty() {
            slugs = specs.iter().map(|(s, _, _)| *s).collect();
        } else {
            assert_eq!(
                slugs,
                specs.iter().map(|(s, _, _)| *s).collect::<Vec<_>>(),
                "subtab slugs must be locale-invariant"
            );
        }
        for (_slug, title, icon) in specs {
            assert!(!icon.is_empty());
            validate_single_language_copy(loc, title)
                .unwrap_or_else(|e| panic!("subtab title {title:?} ({loc}) -> {e}"));
        }
    }
    assert_eq!(slugs, vec!["kernel", "editor", "audit", "backup"]);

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

    // Verify ALL catalog entry titles and descriptions obey single-language UI copy and unique IDs.
    let mgr = niridesk_sys::ConfigFilesManager::from_default_paths();
    let mut seen_ids = std::collections::BTreeSet::new();
    assert!(!mgr.catalog().is_empty());
    for entry in mgr.catalog() {
        assert!(
            seen_ids.insert(entry.id.clone()),
            "duplicate catalog entry id: {}",
            entry.id
        );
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
}

#[test]
fn kernel_tunables_and_module_badges_cover_all_variants_and_boundaries() {
    let snap_full = KernelTunablesSnapshot {
        thp_enabled: "madvise".into(),
        thp_defrag: "defer+madvise".into(),
        vm_swappiness: Some(60),
        vm_max_map_count: Some(1_048_576),
        vm_vfs_cache_pressure: Some(50),
        pacman_parallel_downloads: Some(10),
        pacman_color_enabled: true,
    };
    let snap_none = KernelTunablesSnapshot {
        thp_enabled: String::new(),
        thp_defrag: String::new(),
        vm_swappiness: None,
        vm_max_map_count: None,
        vm_vfs_cache_pressure: None,
        pacman_parallel_downloads: None,
        pacman_color_enabled: false,
    };
    let snap_max = KernelTunablesSnapshot {
        thp_enabled: "always".into(),
        thp_defrag: "never".into(),
        vm_swappiness: Some(u32::MAX),
        vm_max_map_count: Some(u64::MAX),
        vm_vfs_cache_pressure: Some(0),
        pacman_parallel_downloads: Some(0),
        pacman_color_enabled: false,
    };

    for (loc, d_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        let (txt, kind) = thp_badge_copy("madvise", loc);
        assert!(matches!(kind, BadgeKind::Ok));
        assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));

        let (txt, kind) = thp_badge_copy("always", loc);
        assert!(matches!(kind, BadgeKind::Warn));
        assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));

        let (txt, kind) = thp_badge_copy("never", loc);
        assert!(matches!(kind, BadgeKind::Neutral));
        assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));

        for unknown in ["unavailable", "", "MADVISE", "\u{202E}evil"] {
            let (txt, kind) = thp_badge_copy(unknown, loc);
            assert!(matches!(kind, BadgeKind::Neutral));
            assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
        }

        for snap in [&snap_full, &snap_none, &snap_max] {
            assert_eq!(
                validate_single_language_copy(d_loc, &format_vm_readout(snap, loc)),
                Ok(())
            );
        }

        for count in [0_usize, 1, 12, 140, usize::MAX] {
            assert_eq!(
                validate_single_language_copy(d_loc, &format_count_badge(count, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(d_loc, &format_loaded_modules_badge(count, loc)),
                Ok(())
            );
        }

        for (st, expected_kind) in [
            (KernelModuleState::Live, BadgeKind::Ok),
            (KernelModuleState::Loading, BadgeKind::Accent),
            (KernelModuleState::Unloading, BadgeKind::Warn),
            (KernelModuleState::Unknown("custom".into()), BadgeKind::Neutral),
        ] {
            let (st_txt, kind) = format_module_state_badge(&st, loc);
            assert_eq!(kind, expected_kind);
            assert_eq!(validate_single_language_copy(d_loc, st_txt), Ok(()));
        }
    }
}

#[test]
fn pacnew_badges_cover_all_states_counts_and_precedence() {
    let base = sample_pac_entry();
    for (loc, d_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        let (zero_txt, zero_kind) = format_pac_count_badge(0, loc);
        assert_eq!(zero_kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(d_loc, &zero_txt), Ok(()));

        for count in [1_usize, 3, usize::MAX] {
            let (txt, kind) = format_pac_count_badge(count, loc);
            assert_eq!(kind, BadgeKind::Warn);
            assert_eq!(validate_single_language_copy(d_loc, &txt), Ok(()));
        }

        for kind in [PacFileKind::Pacnew, PacFileKind::Pacsave] {
            let lbl = format_pac_kind_badge(kind);
            assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()));
        }

        // Verify all 5 status branches AND precedence order when multiple flags are set.
        let cases = [
            (
                PacFileEntry {
                    is_sensitive_auth: true,
                    requires_root_read: true,
                    identical: true,
                    live_exists: false,
                    ..base.clone()
                },
                BadgeKind::Err,
                if loc.is_zh() { "敏感认证保护" } else { "Protected Auth" },
            ),
            (
                PacFileEntry {
                    requires_root_read: true,
                    identical: true,
                    live_exists: false,
                    ..base.clone()
                },
                BadgeKind::Warn,
                if loc.is_zh() { "需管理员读取" } else { "Root Read Needed" },
            ),
            (
                PacFileEntry {
                    identical: true,
                    live_exists: false,
                    ..base.clone()
                },
                BadgeKind::Ok,
                if loc.is_zh() { "内容一致" } else { "Identical" },
            ),
            (
                PacFileEntry {
                    live_exists: false,
                    ..base.clone()
                },
                BadgeKind::Warn,
                if loc.is_zh() { "现行配置缺失" } else { "Live Missing" },
            ),
            (
                base.clone(),
                BadgeKind::Warn,
                if loc.is_zh() { "存在差异" } else { "Differs" },
            ),
        ];
        for (variant, expected_kind, expected_txt) in cases {
            let (txt, kind) = format_pac_status_badge(&variant, loc);
            assert_eq!(kind, expected_kind);
            assert_eq!(txt, expected_txt);
            assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
        }
    }
}

#[test]
fn severity_badges_hero_badge_and_jump_target_cover_all_variants() {
    let cases = [
        (AuditSeverity::Ok, UiLocale::ZhCn, "正常", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::ZhCn, "提示", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::ZhCn, "异常", BadgeKind::Err),
        (AuditSeverity::Ok, UiLocale::EnUs, "OK", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::EnUs, "Warning", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::EnUs, "Error", BadgeKind::Err),
    ];
    for (sev, loc, expected_lbl, expected_kind) in cases {
        let (lbl, kind) = severity_badge_copy(sev, loc);
        assert_eq!(lbl, expected_lbl);
        assert_eq!(kind, expected_kind);
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
    }

    for loc in UiLocale::ALL {
        for (ok, total) in [(0, 0), (6, 7), (usize::MAX, usize::MAX)] {
            let badge = format_hero_audit_badge(ok, total, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
    }

    assert!(audit_row_jump_target(&sample_audit_item(AuditSeverity::Ok, 1)).is_none());
    let warn_target = audit_row_jump_target(&sample_audit_item(AuditSeverity::Warn, 1));
    assert_eq!(warn_target, Some((StudioTab::ConfigsAudit, "configs-editor")));
    let err_target = audit_row_jump_target(&sample_audit_item(AuditSeverity::Error, 2));
    assert_eq!(err_target, Some((StudioTab::PerformanceGaming, "perf-cockpit")));
}

#[test]
fn sanitize_audit_text_strips_bidi17_controls65_collapses_ws18_and_caps_1024() {
    // Empty, whitespace-only, Bidi-only, and control-only inputs collapse to empty string.
    assert_eq!(sanitize_audit_text("", "回退", "Fallback", UiLocale::ZhCn), "");
    assert_eq!(
        sanitize_audit_text(
            &CANONICAL_17_BIDI.iter().collect::<String>(),
            "回退",
            "Fallback",
            UiLocale::EnUs
        ),
        ""
    );
    assert_eq!(
        sanitize_audit_text(
            &UNICODE_WS_18.iter().collect::<String>(),
            "回退",
            "Fallback",
            UiLocale::ZhCn
        ),
        ""
    );
    assert_eq!(
        sanitize_audit_text(
            &controls_65().into_iter().collect::<String>(),
            "回退",
            "Fallback",
            UiLocale::EnUs
        ),
        ""
    );

    // Every single one of the 17 Bidi chars is stripped without leaking into output.
    for bidi in CANONICAL_17_BIDI {
        let raw = format!("alpha{bidi}beta");
        let out = sanitize_audit_text(&raw, "回退", "Fallback", UiLocale::EnUs);
        assert_eq!(out, "alphabeta", "failed to strip Bidi U+{:04X}", bidi as u32);
        assert!(!out.chars().any(is_forbidden_display_char));
    }

    // All 65 C0/C1 controls are stripped or collapsed (whitespace controls separate tokens).
    for ctrl in controls_65() {
        let raw = format!("alpha{ctrl}beta");
        let out = sanitize_audit_text(&raw, "回退", "Fallback", UiLocale::EnUs);
        assert!(!out.chars().any(is_forbidden_display_char), "leaked U+{:04X}", ctrl as u32);
        if ctrl.is_whitespace() {
            assert_eq!(
                out,
                "alpha beta",
                "whitespace control U+{:04X} must collapse to space",
                ctrl as u32
            );
        } else {
            assert_eq!(out, "alphabeta", "control U+{:04X} must be stripped", ctrl as u32);
        }
    }

    // All 18 non-control non-ASCII Unicode whitespace scalars collapse to a single ASCII space.
    for ws in UNICODE_WS_18 {
        let raw = format!("alpha{ws}{ws}beta");
        let out = sanitize_audit_text(&raw, "回退", "Fallback", UiLocale::EnUs);
        assert_eq!(out, "alpha beta", "whitespace U+{:04X} must collapse", ws as u32);
    }

    // ZhCn normalization of vendor hardware terms vs fallback on unnormalizable English.
    assert_eq!(
        sanitize_audit_text(
            "Intel Corporation Graphics Device unknown",
            "回退文案",
            "Fallback text",
            UiLocale::ZhCn
        ),
        "Intel 图形核心 设备 未知"
    );
    assert_eq!(
        sanitize_audit_text(
            "Pipeline check failed with timeout",
            "检测到系统链路异常，请展开查看详情",
            "Pipeline check failed with timeout",
            UiLocale::ZhCn
        ),
        "检测到系统链路异常，请展开查看详情"
    );

    // EnUs rejects CJK and sanitizes hostile fallbacks themselves.
    let en_out = sanitize_audit_text(
        "包含中文的原始文本",
        "回退",
        "Safe\u{202E}\n\x07Fallback",
        UiLocale::EnUs,
    );
    assert_eq!(en_out, "Safe Fallback");
    assert!(!en_out.chars().any(is_forbidden_display_char));

    // Exact 1024-char boundary: 1024 preserved, 1025 truncated with ellipsis (ASCII and CJK).
    let exact_1024 = "a".repeat(1024);
    assert_eq!(
        sanitize_audit_text(&exact_1024, "回退", "Fallback", UiLocale::EnUs).chars().count(),
        1024
    );
    let over_1025 = "a".repeat(1025);
    let capped_en = sanitize_audit_text(&over_1025, "回退", "Fallback", UiLocale::EnUs);
    assert_eq!(capped_en.chars().count(), 1024);
    assert!(capped_en.ends_with('…'));

    let cjk_1025 = "核".repeat(1025);
    let capped_zh = sanitize_audit_text(&cjk_1025, "回退", "Fallback", UiLocale::ZhCn);
    assert_eq!(capped_zh.chars().count(), 1024);
    assert!(capped_zh.ends_with('…'));
}

#[test]
fn classify_polkit_error_preserves_permission_vs_command_diagnostics() {
    assert_eq!(
        classify_polkit_error(SystemOpsError::PermissionDenied("cancelled".into())),
        PolkitOpError::CancelledOrDenied("cancelled".into())
    );
    assert_eq!(
        classify_polkit_error(SystemOpsError::CommandFailed("exit 1".into())),
        PolkitOpError::Failed("command failed: exit 1".into())
    );
    let val_err = classify_polkit_error(SystemOpsError::Validation("bad syntax".into()));
    assert!(matches!(val_err, PolkitOpError::Failed(msg) if msg.contains("bad syntax")));
    let io_err = classify_polkit_error(SystemOpsError::Io(std::io::Error::other(
        "permission refused",
    )));
    assert!(matches!(io_err, PolkitOpError::Failed(msg) if msg.contains("permission refused")));
}

#[test]
fn localize_snapshot_title_handles_bidi17_controls65_ws18_and_idx_overflow() {
    let dir = TempDir::new("snap");
    let make_meta = |label: &str| ConfigSnapshotMeta {
        id: "manual-123".into(),
        label: label.into(),
        created_at_ms: 1_700_000_000_000,
        file_count: 5,
        snapshot_dir: dir.path().join("snap"),
    };

    // Valid single-language labels preserved; mismatched locale falls back.
    assert_eq!(localize_snapshot_title(&make_meta("pre-edit"), 0, UiLocale::ZhCn), "配置恢复快照 #01");
    assert_eq!(localize_snapshot_title(&make_meta("pre-edit"), 1, UiLocale::EnUs), "pre-edit");
    assert_eq!(localize_snapshot_title(&make_meta("升级前备份"), 2, UiLocale::ZhCn), "升级前备份");
    assert_eq!(localize_snapshot_title(&make_meta("升级前备份"), 2, UiLocale::EnUs), "Recovery Snapshot #03");

    // Invisible-only labels fall back cleanly.
    let bidi_only: String = CANONICAL_17_BIDI.iter().collect();
    assert_eq!(localize_snapshot_title(&make_meta(&bidi_only), 0, UiLocale::EnUs), "Recovery Snapshot #01");
    let ws_only: String = UNICODE_WS_18.iter().collect();
    assert_eq!(localize_snapshot_title(&make_meta(&ws_only), 0, UiLocale::ZhCn), "配置恢复快照 #01");
    let ctrl_only: String = controls_65().into_iter().collect();
    assert_eq!(localize_snapshot_title(&make_meta(&ctrl_only), 0, UiLocale::EnUs), "Recovery Snapshot #01");

    // Mixed hostile label strips all Bidi/controls and collapses Unicode whitespace.
    let mut hostile = String::from("safe");
    hostile.extend(CANONICAL_17_BIDI);
    hostile.push('\n');
    hostile.extend(UNICODE_WS_18);
    hostile.push_str("\x00\x1b\x7fcopy");
    let cleaned = localize_snapshot_title(&make_meta(&hostile), 0, UiLocale::EnUs);
    assert_eq!(cleaned, "safe copy");
    assert!(!cleaned.chars().any(is_forbidden_display_char));

    // usize::MAX index must saturate instead of panicking on overflow.
    let max_zh = localize_snapshot_title(&make_meta(""), usize::MAX, UiLocale::ZhCn);
    assert!(max_zh.starts_with("配置恢复快照 #"));
    let max_en = localize_snapshot_title(&make_meta(""), usize::MAX, UiLocale::EnUs);
    assert!(max_en.starts_with("Recovery Snapshot #"));
}

#[test]
fn doctor_bundle_helpers_enforce_extensions_strict_json_and_bidi_rejection() {
    let dir = TempDir::new("doctor");
    let base = dir.path().join("report");
    assert_eq!(
        ensure_tar_gz_extension(base.clone()),
        dir.path().join("report.tar.gz")
    );
    let already_gz = dir.path().join("report.tar.gz");
    assert_eq!(ensure_tar_gz_extension(already_gz.clone()), already_gz);
    let already_tgz = dir.path().join("report.TGZ");
    assert_eq!(ensure_tar_gz_extension(already_tgz.clone()), already_tgz);

    let bundle_path = dir.path().join("niridesk-doctor.tar.gz");
    let valid_json = format!(
        r#"{{"bundle":{{"path":{:?},"bytes":2048,"entries":7,"redactions_applied":3}}}}"#,
        bundle_path.to_string_lossy()
    );
    let parsed = parse_doctor_bundle_json(&valid_json).expect("valid doctor JSON");
    assert_eq!(
        parsed,
        DoctorBundleSummary {
            path: bundle_path.to_string_lossy().into_owned(),
            bytes: 2048,
            entries: 7,
            redactions_applied: 3,
        }
    );

    // Extreme u64 counters saturate cleanly into usize on all architectures.
    let overflow_json = format!(
        r#"{{"bundle":{{"path":{:?},"bytes":{},"entries":{},"redactions_applied":{}}}}}"#,
        bundle_path.to_string_lossy(),
        u64::MAX,
        u64::MAX,
        u64::MAX
    );
    let overflow_parsed = parse_doctor_bundle_json(&overflow_json).expect("overflow u64 JSON");
    assert_eq!(overflow_parsed.bytes, u64::MAX);
    assert_eq!(overflow_parsed.entries, usize::MAX);
    assert_eq!(overflow_parsed.redactions_applied, usize::MAX);

    // Error paths: invalid JSON, missing bundle object, empty path, missing numeric fields.
    assert!(parse_doctor_bundle_json("not json").is_err());
    assert!(parse_doctor_bundle_json(r#"{"ok":true}"#).is_err());
    assert!(
        parse_doctor_bundle_json(
            r#"{"bundle":{"path":"","bytes":1,"entries":1,"redactions_applied":0}}"#
        )
        .is_err()
    );
    assert!(parse_doctor_bundle_json(r#"{"bundle":{"path":"a.tar.gz"}}"#).is_err());

    // Fail closed on any canonical Bidi(17) or control(65) character inside `bundle.path`.
    for bad in CANONICAL_17_BIDI.into_iter().chain(controls_65()) {
        let hostile_path = format!("report{bad}.tar.gz");
        let payload = serde_json::json!({
            "bundle": {
                "path": hostile_path,
                "bytes": 128,
                "entries": 1,
                "redactions_applied": 0
            }
        });
        assert!(
            parse_doctor_bundle_json(&payload.to_string()).is_err(),
            "hostile char U+{:04X} must be rejected in bundle.path",
            bad as u32
        );
    }

    for loc in UiLocale::ALL {
        let msg = format_doctor_bundle_success(&parsed, loc);
        assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
    }
}
