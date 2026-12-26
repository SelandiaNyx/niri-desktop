//! Pure-Rust unit tests for Domain 10 Sub-Tab 3 (`pacnew_audit`) covering health-audit deep links,
//! badge precedence, EN/ZH single-language copy purity, canonical 17 Bidi/C0/C1/Unicode whitespace
//! sanitization, scalar truncation, doctor-bundle JSON/path helpers, and RAII temp-dir cleanup.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileEntry, PacFileKind};

use super::doctor_export::default_doctor_bundle_path;
use super::helpers::{PAC_ERROR_MAX_CHARS, PAC_PATH_MAX_CHARS, sanitize_pacnew_display_text};
use super::{
    DoctorBundleSummary, audit_row_jump_target, ensure_tar_gz_extension,
    format_doctor_bundle_success, format_pac_count_badge, format_pac_kind_badge,
    format_pac_status_badge, parse_doctor_bundle_json, sanitize_audit_text, severity_badge_copy,
};
use crate::domains::BadgeKind;
use crate::domains::home_dashboard::deep_link_destination_label;
use crate::domains::sanitize::is_bidi_or_invisible_format;

type AuditJumpCase = (u8, AuditSeverity, &'static str, (StudioTab, &'static str));
type StatusFlagCase = (bool, bool, bool, bool, &'static str, &'static str, BadgeKind);

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-pacnew-audit-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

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

fn mk_pac_entry(
    kind: PacFileKind,
    is_sensitive_auth: bool,
    requires_root_read: bool,
    identical: bool,
    live_exists: bool,
) -> PacFileEntry {
    PacFileEntry {
        kind,
        pac_path: PathBuf::from("synthetic/sample.conf.pacnew"),
        live_path: PathBuf::from("synthetic/sample.conf"),
        relative_pac_path: "sample.conf.pacnew".into(),
        relative_live_path: "sample.conf".into(),
        live_exists,
        requires_root_read,
        is_binary: false,
        is_sensitive_auth,
        identical,
        diff_text: None,
    }
}

#[test]
fn compile_time_constants_match_contract() {
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(PAC_ERROR_MAX_CHARS == 240) };
    const { assert!(PAC_PATH_MAX_CHARS == 256) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn non_ok_audit_rows_expose_finding_aware_jump_targets_and_pure_copy() {
    for layer in 0_u8..=9 {
        let ok_item = mk_audit_item(layer, AuditSeverity::Ok, "pending .pacnew/.pacsave: 1");
        assert_eq!(audit_row_jump_target(&ok_item), None);
    }

    let cases: [AuditJumpCase; 15] = [
        (1, AuditSeverity::Warn, "any", (StudioTab::ConfigsAudit, "configs-editor")),
        (2, AuditSeverity::Error, "any", (StudioTab::PerformanceGaming, "perf-cockpit")),
        (
            3,
            AuditSeverity::Warn,
            "high-rate USB headroom: low",
            (StudioTab::AudioCapture, "audio-input-quantum"),
        ),
        (
            3,
            AuditSeverity::Error,
            "PipeWire: inactive",
            (StudioTab::AudioCapture, "audio-master"),
        ),
        (4, AuditSeverity::Warn, "portal issue", (StudioTab::NetworkRemote, "net-remote")),
        (
            5,
            AuditSeverity::Warn,
            "fcitx5: not installed",
            (StudioTab::DisplayInput, "input-fcitx5"),
        ),
        (
            5,
            AuditSeverity::Warn,
            "font directories: missing",
            (StudioTab::Appearance, "appearance-fonts-themes"),
        ),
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
        (
            7,
            AuditSeverity::Error,
            "Niri guards: invalid (custom-binds.kdl)",
            (StudioTab::NotificationsKeybinds, "keybinds-table"),
        ),
        (
            7,
            AuditSeverity::Error,
            "Session env: invalid (60-niridesk-proxy.conf)",
            (StudioTab::NetworkRemote, "net-proxy"),
        ),
        (
            7,
            AuditSeverity::Warn,
            "Session env: ok (60-niridesk-proxy.conf), Firewall: disabled",
            (StudioTab::PackagesSecurity, "pkg-security"),
        ),
        (99, AuditSeverity::Warn, "unknown layer", (StudioTab::ConfigsAudit, "system-audit")),
    ];

    for (layer, sev, detail, expected) in cases {
        let item = mk_audit_item(layer, sev, detail);
        let target = audit_row_jump_target(&item).expect("non-OK row must have jump button");
        assert_eq!(target, expected);
        for loc in UiLocale::ALL {
            let tip = deep_link_destination_label(target.0, target.1, loc);
            validate_single_language_copy(loc, tip).expect("jump tooltip must be locale-pure");
            validate_single_language_copy(loc, tr(loc, "前往处理", "Open"))
                .expect("jump action label must be locale-pure");
        }
    }
}

#[test]
fn severity_count_kind_and_status_badges_respect_precedence_and_purity() {
    let sev_cases = [
        (AuditSeverity::Ok, BadgeKind::Ok),
        (AuditSeverity::Warn, BadgeKind::Warn),
        (AuditSeverity::Error, BadgeKind::Err),
    ];
    for (sev, expected_kind) in sev_cases {
        for loc in UiLocale::ALL {
            let (label, kind) = severity_badge_copy(sev, loc);
            assert_eq!(kind, expected_kind);
            validate_single_language_copy(loc, label).expect("severity badge must be pure");
        }
    }

    assert_eq!(format_pac_kind_badge(PacFileKind::Pacnew), ".pacnew");
    assert_eq!(format_pac_kind_badge(PacFileKind::Pacsave), ".pacsave");

    for count in [0_usize, 1, 42, usize::MAX] {
        for loc in UiLocale::ALL {
            let (label, kind) = format_pac_count_badge(count, loc);
            assert_eq!(kind, if count == 0 { BadgeKind::Ok } else { BadgeKind::Warn });
            validate_single_language_copy(loc, &label).expect("count badge must be pure");
        }
    }

    // Precedence: is_sensitive_auth > requires_root_read > identical > !live_exists > differs.
    let status_cases: [StatusFlagCase; 6] = [
        (true, true, true, false, "敏感认证保护", "Protected Auth", BadgeKind::Err),
        (false, true, true, false, "需管理员读取", "Root Read Needed", BadgeKind::Warn),
        (false, false, true, false, "内容一致", "Identical", BadgeKind::Ok),
        (false, false, false, false, "现行配置缺失", "Live Missing", BadgeKind::Warn),
        (false, false, false, true, "存在差异", "Differs", BadgeKind::Warn),
        (true, false, false, true, "敏感认证保护", "Protected Auth", BadgeKind::Err),
    ];
    for (sens, root, ident, live, zh, en, expected_kind) in status_cases {
        for kind_tag in [PacFileKind::Pacnew, PacFileKind::Pacsave] {
            let entry = mk_pac_entry(kind_tag, sens, root, ident, live);
            assert_eq!(format_pac_status_badge(&entry, UiLocale::ZhCn), (zh, expected_kind));
            assert_eq!(format_pac_status_badge(&entry, UiLocale::EnUs), (en, expected_kind));
            for loc in UiLocale::ALL {
                let (label, _) = format_pac_status_badge(&entry, loc);
                validate_single_language_copy(loc, label).expect("status badge must be pure");
            }
        }
    }
}

#[test]
fn sanitize_audit_text_enforces_locale_purity_and_normalizes_gpu_tokens() {
    assert_eq!(sanitize_audit_text("   ", "回退", "Fallback", UiLocale::ZhCn), "");
    assert_eq!(sanitize_audit_text("\t\n", "回退", "Fallback", UiLocale::EnUs), "");

    assert_eq!(
        sanitize_audit_text("状态正常", "回退", "Fallback", UiLocale::ZhCn),
        "状态正常"
    );
    assert_eq!(
        sanitize_audit_text("状态正常", "回退", "Fallback", UiLocale::EnUs),
        "Fallback"
    );
    assert_eq!(
        sanitize_audit_text("Healthy device", "回退", "Fallback", UiLocale::EnUs),
        "Healthy device"
    );
    assert_eq!(
        sanitize_audit_text(
            "Intel Corporation Graphics Device | unknown",
            "回退",
            "Fallback",
            UiLocale::ZhCn
        ),
        "Intel 图形核心 设备 | 未知"
    );
    assert_eq!(
        sanitize_audit_text(
            "核心服务 · English status prose",
            "回退文本",
            "Fallback",
            UiLocale::ZhCn
        ),
        "回退文本"
    );
    // Controls and canonical 17 Bidi/invisible format chars must be stripped with whitespace
    // collapsed before control filtering while preserving single-language validation.
    let bidi_en = "ok\u{202E}\x07";
    assert_eq!(
        sanitize_audit_text(bidi_en, "回退", "Fallback", UiLocale::EnUs),
        "ok"
    );
    let ws_en = "alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}beta\u{2066}\x1b";
    assert_eq!(
        sanitize_audit_text(ws_en, "回退", "Fallback", UiLocale::EnUs),
        "alpha beta"
    );
    for ch in CANONICAL_17_BIDI {
        let hostile_en = format!("ok{ch}done");
        assert_eq!(
            sanitize_audit_text(&hostile_en, "回退", "Fallback", UiLocale::EnUs),
            "okdone"
        );
        let hostile_zh = format!("正常{ch}状态");
        assert_eq!(
            sanitize_audit_text(&hostile_zh, "回退", "Fallback", UiLocale::ZhCn),
            "正常状态"
        );
        assert_eq!(
            sanitize_audit_text(&ch.to_string(), "回退", "Fallback", UiLocale::ZhCn),
            ""
        );
    }
    for ctrl in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let expected = if matches!(ctrl, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
        {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_audit_text(&format!("a{ctrl}b"), "回退", "Fallback", UiLocale::EnUs),
            expected,
            "control U+{:04X}",
            ctrl as u32
        );
    }
    assert_eq!(
        sanitize_audit_text(
            "Intel Corporation\r\nGraphics\u{202E} Device | unknown",
            "回退",
            "Fallback",
            UiLocale::ZhCn
        ),
        "Intel 图形核心 设备 | 未知"
    );
    assert_eq!(
        sanitize_audit_text(
            "\u{202E}核心服务 · English status prose",
            "回退\u{202E}\x07文本",
            "Fallback",
            UiLocale::ZhCn
        ),
        "回退文本"
    );
    assert_eq!(
        sanitize_audit_text(
            "状态正常",
            "回退",
            "Fallback\u{202E}\x07",
            UiLocale::EnUs
        ),
        "Fallback"
    );
}

#[test]
fn sanitize_pacnew_display_text_strips_canonical_17_bidi_c0_c1_and_collapses_unicode_ws() {
    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "expected Bidi U+{:04X}", ch as u32);
        assert_eq!(sanitize_pacnew_display_text(&format!("a{ch}b"), 32), "ab");
        assert_eq!(sanitize_pacnew_display_text(&ch.to_string(), 32), "");
    }
    for safe in ['\u{061B}', '\u{200A}', '\u{2010}', '\u{202F}', '\u{FEFE}', '中', '…'] {
        assert!(!is_bidi_or_invisible_format(safe), "false positive U+{:04X}", safe as u32);
    }

    // Exhaustive check across all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) controls.
    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_pacnew_display_text(&format!("a{ch}b"), 32),
            expected,
            "control U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(ctrl_count, 65);

    // Unicode whitespace collapses to single ASCII ' ' and trims outer spaces.
    let mut hostile = String::from("  \u{202E}\u{00A0}etc/pacman\u{2003}\u{2028}\r\n\t.pacnew");
    hostile.extend(CANONICAL_17_BIDI);
    hostile.push_str("\u{2029}\u{3000}\x00\x1b\x7f\u{009F}diff  ");
    assert_eq!(
        sanitize_pacnew_display_text(&hostile, PAC_PATH_MAX_CHARS),
        "etc/pacman .pacnew diff"
    );

    // Scalar truncation boundaries at 0, 1, 2, CJK/emoji UTF-8 boundaries, and production caps.
    assert_eq!(sanitize_pacnew_display_text("abc", 0), "");
    assert_eq!(sanitize_pacnew_display_text("a", 1), "a");
    assert_eq!(sanitize_pacnew_display_text("ab", 1), "…");
    assert_eq!(sanitize_pacnew_display_text("a b", 2), "a…");
    assert_eq!(sanitize_pacnew_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_pacnew_display_text("🦀é你a", 3), "🦀é…");

    let long_err = "错误 ".repeat(200);
    let capped_err = sanitize_pacnew_display_text(&long_err, PAC_ERROR_MAX_CHARS);
    assert!(capped_err.ends_with('…') && !capped_err.ends_with(" …"));
    assert!(capped_err.chars().count() <= PAC_ERROR_MAX_CHARS);

    let long_path = "dir/".repeat(120);
    let capped_path = sanitize_pacnew_display_text(&long_path, PAC_PATH_MAX_CHARS);
    assert!(capped_path.ends_with('…'));
    assert!(capped_path.chars().count() <= PAC_PATH_MAX_CHARS);
}

#[test]
fn doctor_bundle_extension_and_raii_temp_dir_cleanup() {
    assert_eq!(ensure_tar_gz_extension(PathBuf::from("")), PathBuf::from(".tar.gz"));
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/niridesk-doctor")),
        PathBuf::from("bundle/niridesk-doctor.tar.gz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/niridesk-doctor.tar.gz")),
        PathBuf::from("bundle/niridesk-doctor.tar.gz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/niridesk-doctor.TAR.GZ")),
        PathBuf::from("bundle/niridesk-doctor.TAR.GZ")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/niridesk-doctor.tgz")),
        PathBuf::from("bundle/niridesk-doctor.tgz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/niridesk-doctor.TGZ")),
        PathBuf::from("bundle/niridesk-doctor.TGZ")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/a.tar.bz2")),
        PathBuf::from("bundle/a.tar.bz2.tar.gz")
    );
    assert_eq!(
        ensure_tar_gz_extension(PathBuf::from("bundle/a.tar.gz.bak")),
        PathBuf::from("bundle/a.tar.gz.bak.tar.gz")
    );

    // Verify RAII temp directory creation and guaranteed cleanup on Drop.
    let leaked_path: PathBuf;
    {
        let guard = TempDirGuard::new("bundle-ext");
        leaked_path = guard.path().to_path_buf();
        let target = ensure_tar_gz_extension(guard.path().join("报告 'doctor' & 1"));
        assert!(target.to_string_lossy().ends_with(".tar.gz"));
        fs::write(&target, b"placeholder").expect("write synthetic archive");
        assert!(target.is_file());
    }
    assert!(!leaked_path.exists(), "RAII TempDirGuard must remove directory on drop");
}

#[test]
fn doctor_bundle_json_parser_handles_valid_edge_and_malformed_payloads() {
    let ok_json = r#"{
        "report": {"version": "0.2.0"},
        "extra": [1, 2, 3],
        "bundle": {
            "path": "exports/niridesk-doctor-20261224.tar.gz",
            "bytes": 4096,
            "entries": 8,
            "redactions_applied": 12,
            "ignored": true
        }
    }"#;
    let parsed = parse_doctor_bundle_json(ok_json).expect("valid bundle payload");
    assert_eq!(
        parsed,
        DoctorBundleSummary {
            path: "exports/niridesk-doctor-20261224.tar.gz".into(),
            bytes: 4096,
            entries: 8,
            redactions_applied: 12,
        }
    );

    let max_json = format!(
        r#"{{"bundle":{{"path":"a.tar.gz","bytes":{},"entries":{},"redactions_applied":{}}}}}"#,
        u64::MAX,
        u64::MAX,
        u64::MAX
    );
    let max_parsed = parse_doctor_bundle_json(&max_json).expect("u64::MAX fields valid");
    assert_eq!(max_parsed.bytes, u64::MAX);
    assert_eq!(max_parsed.entries, usize::try_from(u64::MAX).unwrap_or(usize::MAX));

    // Fail closed: reject control chars (C0/DEL/C1) and canonical 17 Bidi/invisible format chars
    // in bundle.path instead of returning or displaying hostile paths.
    for ch in CANONICAL_17_BIDI {
        let escaped = format!(r#"\u{:04X}"#, ch as u32);
        let hostile_json = format!(
            r#"{{"bundle":{{"path":"dir/{escaped}evil.tar.gz","bytes":0,"entries":0,"redactions_applied":0}}}}"#
        );
        let err = parse_doctor_bundle_json(&hostile_json)
            .expect_err("Bidi/format char in bundle.path must be rejected");
        assert!(!err.contains(ch), "error must not echo hostile Bidi char");
    }
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let escaped = format!(r#"\u{:04X}"#, ch as u32);
        let hostile_json = format!(
            r#"{{"bundle":{{"path":"dir/{escaped}evil.tar.gz","bytes":0,"entries":0,"redactions_applied":0}}}}"#
        );
        let err = parse_doctor_bundle_json(&hostile_json)
            .expect_err("control char in bundle.path must be rejected");
        assert!(!err.contains(ch), "error must not echo control char");
    }

    for bad in [
        "",
        "{not-json",
        "[]",
        "null",
        r#"{"report":{},"bundle":null}"#,
        r#"{"bundle":[]}"#,
        r#"{"bundle":{"path":"","bytes":1,"entries":1,"redactions_applied":1}}"#,
        r#"{"bundle":{"path":123,"bytes":1,"entries":1,"redactions_applied":1}}"#,
        r#"{"bundle":{"path":"a","bytes":-1,"entries":1,"redactions_applied":1}}"#,
        r#"{"bundle":{"path":"a","bytes":1.5,"entries":1,"redactions_applied":1}}"#,
        r#"{"bundle":{"path":"a","bytes":1,"entries":"1","redactions_applied":1}}"#,
        r#"{"bundle":{"path":"a","bytes":1,"entries":1}}"#,
    ] {
        assert!(parse_doctor_bundle_json(bad).is_err(), "expected error for {bad}");
    }
}

#[test]
fn doctor_bundle_success_summary_and_default_path_stay_pure_and_well_formed() {
    for bytes in [0_u64, 1_023, 1_024, 1_024 * 1_024 - 1, 1_024_u64.pow(3), u64::MAX] {
        let summary = DoctorBundleSummary {
            path: "exports/doctor.tar.gz".into(),
            bytes,
            entries: 8,
            redactions_applied: 12,
        };
        for loc in UiLocale::ALL {
            let msg = format_doctor_bundle_success(&summary, loc);
            validate_single_language_copy(loc, &msg)
                .expect("bundle summary must be single-language");
            assert!(!msg.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)));
        }
    }

    let default_path = default_doctor_bundle_path();
    let name = default_path
        .file_name()
        .and_then(|s| s.to_str())
        .expect("UTF-8 default bundle filename");
    assert!(name.starts_with("niridesk-doctor-"), "got {name}");
    assert!(name.ends_with(".tar.gz"), "got {name}");
    assert!(!name.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)));
    let stamp = &name["niridesk-doctor-".len()..name.len() - ".tar.gz".len()];
    assert_eq!(stamp.len(), 15, "expected YYYYMMDD-HHMMSS, got {stamp}");
    assert_eq!(stamp.as_bytes()[8], b'-');
    assert!(stamp.bytes().enumerate().all(|(i, b)| i == 8 || b.is_ascii_digit()));
}
