//! Unit tests for Home audit fix classification, `.pacnew` summary formatting, single-language
//! copy purity, and finding-aware 15-branch deep-link routing.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileEntry, PacFileKind, PacScanReport};

use super::classify_and_links::sanitize_copy;
use super::*;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> impl Iterator<Item = char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
}

fn audit_item(layer: u8, severity: AuditSeverity, detail_en: &str) -> HealthAuditItem {
    HealthAuditItem {
        layer_index: layer,
        layer_zh: "测试层".into(),
        layer_en: "Test Layer".into(),
        title_zh: "测试项".into(),
        title_en: "Test Item".into(),
        severity,
        detail_zh: "详情".into(),
        detail_en: detail_en.into(),
        hint_zh: String::new(),
        hint_en: String::new(),
    }
}

#[test]
fn classifies_known_fixable_audit_warnings_only() {
    let thp = audit_item(
        6,
        AuditSeverity::Warn,
        "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: always",
    );
    assert_eq!(classify_audit_fix(&thp), Some(HomeFix::ThpMadvise));
    let audio = audit_item(
        3,
        AuditSeverity::Warn,
        "PipeWire: active, WirePlumber: active, libpulse 17.0, high-rate USB headroom: low",
    );
    assert_eq!(classify_audit_fix(&audio), Some(HomeFix::AudioXrunGuard));
    let fw = audit_item(
        7,
        AuditSeverity::Warn,
        "Polkit: active, Firewall: disabled, Secret Keyring: ready",
    );
    assert_eq!(classify_audit_fix(&fw), Some(HomeFix::HostFirewall));

    // Same tokens on a passing item, or on the wrong layer, are never "fixable".
    let ok_thp = audit_item(6, AuditSeverity::Ok, "THP: always");
    assert_eq!(classify_audit_fix(&ok_thp), None);
    let wrong_layer = audit_item(2, AuditSeverity::Warn, "Firewall: disabled");
    assert_eq!(classify_audit_fix(&wrong_layer), None);
    let zram_only = audit_item(6, AuditSeverity::Warn, "ZRAM: inactive, THP: madvise");
    assert_eq!(classify_audit_fix(&zram_only), None);
}

#[test]
fn pacnew_summary_hides_when_empty_and_counts_accurately() {
    let empty = PacScanReport::default();
    assert!(summarize_pacnew_report(&empty).is_none());

    let mk = |kind: PacFileKind, rel: &str| PacFileEntry {
        kind,
        pac_path: PathBuf::from(format!("/etc/{rel}")),
        live_path: PathBuf::from(format!(
            "/etc/{}",
            rel.trim_end_matches(".pacnew")
                .trim_end_matches(".pacsave")
        )),
        relative_pac_path: rel.into(),
        relative_live_path: rel.into(),
        access: niridesk_sys::PacFileAccess::Compare,
    };
    let report = PacScanReport {
        entries: vec![
            mk(PacFileKind::Pacnew, "pacman.conf.pacnew"),
            mk(PacFileKind::Pacnew, "mkinitcpio.conf.pacnew"),
            mk(PacFileKind::Pacsave, "locale.gen.pacsave"),
            mk(PacFileKind::Pacnew, "systemd/journald.conf.pacnew"),
        ],
        skipped_unreadable_dirs: 2,
        scanned_entries: 400,
        truncated_by_limit: false,
    };
    let summary = summarize_pacnew_report(&report).expect("non-empty pac report");
    assert_eq!(summary.total_count, 4);
    assert_eq!(summary.pacnew_count, 3);
    assert_eq!(summary.pacsave_count, 1);
    assert_eq!(summary.sample_paths.len(), 3);
    assert_eq!(summary.extra_count, 1);
}

#[test]
fn autofix_and_pacnew_copy_is_strict_single_language() {
    let mk_summary = |n: usize, s: usize| PacnewAttentionSummary {
        total_count: n + s,
        pacnew_count: n,
        pacsave_count: s,
        sample_paths: vec!["/etc/pacman.conf.pacnew".into()],
        extra_count: 0,
    };
    for loc in UiLocale::ALL {
        let mut samples: Vec<String> = Vec::new();
        for fix in [
            HomeFix::ThpMadvise,
            HomeFix::AudioXrunGuard,
            HomeFix::HostFirewall,
        ] {
            let (a, b, c, d) = fix_copy(fix, loc);
            samples.extend([a, b, c, d].map(String::from));
        }
        for fix in [
            WirelessHomeFix::PeripheralUdevAccess,
            WirelessHomeFix::BluezBatteryReporting,
        ] {
            let (a, b, c, d) = wireless_fix_copy(fix, loc);
            samples.extend([a, b, c, d].map(String::from));
        }
        for summary in [mk_summary(2, 0), mk_summary(0, 1), mk_summary(2, 1)] {
            let (badge, desc) = format_pacnew_attention_copy(&summary, loc);
            samples.push(badge);
            samples.push(desc);
        }
        samples.extend([
            tr(
                loc,
                "发现软件包配置候选文件",
                "Package configuration files found",
            )
            .into(),
            tr(
                loc,
                "正在后台只读扫描 /etc 中的软件包更新残留配置文件…",
                "Scanning /etc in the background for pending package config residuals...",
            )
            .into(),
            tr(loc, "查看候选文件", "Review files").into(),
            tr(
                loc,
                "在配置中心按需对比公开配置，保留候选文件",
                "Compare public configurations in Configs & Audit. Candidate files are kept.",
            )
            .into(),
            tr(loc, "无线外设电量就绪提示", "Wireless Peripheral Battery Readiness").into(),
            tr(loc, "一键修复外设电量权限", "Fix Peripheral Battery Access").into(),
            tr(loc, "一键开启蓝牙电量报告", "Enable Bluetooth Battery Reporting").into(),
            tr(loc, "无线电量中心", "Battery Hub").into(),
            tr(loc, "立即查看", "Review Now").into(),
            tr(loc, "前往处理", "Open").into(),
            tr(loc, "查看位置", "Inspect").into(),
        ]);
        for text in samples {
            validate_single_language_copy(loc, &text)
                .unwrap_or_else(|e| panic!("{loc}: {text:?} -> {e}"));
        }
    }
    validate_single_language_copy(UiLocale::ZhCn, "整机运行状态良好 · 全部 7 项核心体检通过")
        .unwrap();
}

#[test]
fn deep_links_target_real_domain_tabs() {
    for layer in 1..=7 {
        assert_ne!(deep_link_for_layer(layer).0, StudioTab::Home);
    }
}

#[test]
fn finding_aware_deep_links_cover_all_fifteen_branches_and_edge_cases() {
    let cases: &[(u8, AuditSeverity, &str, StudioTab, &str)] = &[
        // 1. Layer 1 -> configs-editor
        (
            1,
            AuditSeverity::Error,
            "KDL validation failed: syntax error",
            StudioTab::ConfigsAudit,
            "configs-editor",
        ),
        // 2. Layer 2 -> perf-cockpit
        (
            2,
            AuditSeverity::Warn,
            "Intel Arc B580 (driver xe), VA-API iHD: missing, PSR guard: default",
            StudioTab::PerformanceGaming,
            "perf-cockpit",
        ),
        // 3. Layer 3 USB / headroom / Wine -> audio-input-quantum
        (
            3,
            AuditSeverity::Warn,
            "PipeWire: active, WirePlumber: active, libpulse 17.0, high-rate USB headroom: low",
            StudioTab::AudioCapture,
            "audio-input-quantum",
        ),
        (
            3,
            AuditSeverity::Warn,
            "Wine audio crackling on USB DAC",
            StudioTab::AudioCapture,
            "audio-input-quantum",
        ),
        // 4. Layer 3 PipeWire/WirePlumber inactive (even if USB headroom is protected) -> audio-master
        (
            3,
            AuditSeverity::Warn,
            "PipeWire: inactive, WirePlumber: active, libpulse 17.0, high-rate USB headroom: protected",
            StudioTab::AudioCapture,
            "audio-master",
        ),
        (
            3,
            AuditSeverity::Warn,
            "PipeWire: inactive, WirePlumber: inactive, libpulse unknown",
            StudioTab::AudioCapture,
            "audio-master",
        ),
        // 5. Layer 4 -> net-remote
        (
            4,
            AuditSeverity::Warn,
            "Session D-Bus: connected, XDG Portal: on-demand",
            StudioTab::NetworkRemote,
            "net-remote",
        ),
        // 6. Layer 5 Fcitx5 missing -> input-fcitx5
        (
            5,
            AuditSeverity::Warn,
            "Font directories: present, Fcitx5: not installed",
            StudioTab::DisplayInput,
            "input-fcitx5",
        ),
        (
            5,
            AuditSeverity::Warn,
            "fcitx5 daemon inactive",
            StudioTab::DisplayInput,
            "input-fcitx5",
        ),
        // 7. Layer 5 Fonts missing (even when Fcitx5 is installed) -> appearance-fonts-themes
        (
            5,
            AuditSeverity::Warn,
            "Font directories: missing, Fcitx5: installed",
            StudioTab::Appearance,
            "appearance-fonts-themes",
        ),
        (
            5,
            AuditSeverity::Warn,
            "Font directories missing",
            StudioTab::Appearance,
            "appearance-fonts-themes",
        ),
        // 8. Layer 6 non-zero pending .pacnew/.pacsave -> pacnew-resolver
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: madvise, pending .pacnew/.pacsave: 1",
            StudioTab::ConfigsAudit,
            "pacnew-resolver",
        ),
        // 9. Layer 6 ZRAM inactive with pending .pacnew/.pacsave: 0 -> storage-zram-maint
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: inactive, vm.swappiness=60, Btrfs async discard: enabled, THP: madvise, pending .pacnew/.pacsave: 0",
            StudioTab::StorageServices,
            "storage-zram-maint",
        ),
        // 10. Layer 6 THP: always with ZRAM: active and pending .pacnew/.pacsave: 0 -> kernel-tunables
        (
            6,
            AuditSeverity::Warn,
            "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: always, pending .pacnew/.pacsave: 0",
            StudioTab::ConfigsAudit,
            "kernel-tunables",
        ),
        // 11. Layer 7 custom-window-rules -> niri-window-rules
        (
            7,
            AuditSeverity::Error,
            "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: invalid (custom-window-rules.kdl), Session env: not configured",
            StudioTab::NotificationsKeybinds,
            "niri-window-rules",
        ),
        // 12. Layer 7 custom-binds -> keybinds-table
        (
            7,
            AuditSeverity::Warn,
            "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: missing (custom-binds.kdl), Session env: not configured",
            StudioTab::NotificationsKeybinds,
            "keybinds-table",
        ),
        // 13. Layer 7 60-niridesk-proxy -> net-proxy
        (
            7,
            AuditSeverity::Error,
            "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: ok, Session env: invalid (60-niridesk-proxy.conf)",
            StudioTab::NetworkRemote,
            "net-proxy",
        ),
        // 14. Layer 7 61-niridesk-user-env -> configs-user-env
        (
            7,
            AuditSeverity::Error,
            "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: ok, Session env: invalid (61-niridesk-user-env.conf)",
            StudioTab::ConfigsAudit,
            "configs-user-env",
        ),
        // 15. Layer 7 Firewall/Polkit/Keyring (must NOT falsely trigger on valid Session env: ok (...)) -> pkg-security
        (
            7,
            AuditSeverity::Warn,
            "Polkit: active, Firewall: disabled, Secret Keyring: ready, Niri guards: ok, Session env: ok (60-niridesk-proxy.conf, 61-niridesk-user-env.conf)",
            StudioTab::PackagesSecurity,
            "pkg-security",
        ),
        // Fallback unknown layer -> system-audit
        (
            99,
            AuditSeverity::Warn,
            "Unknown layer diagnostic",
            StudioTab::ConfigsAudit,
            "system-audit",
        ),
    ];

    for &(layer, sev, detail, expected_tab, expected_card) in cases {
        let item = audit_item(layer, sev, detail);
        let actual = deep_link_for_audit_item(&item);
        assert_eq!(
            actual,
            (expected_tab, expected_card),
            "unexpected deep link for layer={layer} detail={detail:?}"
        );
        assert_ne!(actual.0, StudioTab::Home);
        for loc in UiLocale::ALL {
            let tip = deep_link_destination_label(actual.0, actual.1, loc);
            validate_single_language_copy(loc, tip)
                .unwrap_or_else(|e| panic!("invalid tooltip {tip:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn health_jump_targets_route_single_issue_directly_and_multi_to_audit() {
    let pac = audit_item(
        6,
        AuditSeverity::Warn,
        "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 1",
    );
    let fw = audit_item(7, AuditSeverity::Warn, "Firewall: disabled");

    assert_eq!(
        resolve_health_jump_targets(&[]),
        (
            (StudioTab::ConfigsAudit, "system-audit"),
            (StudioTab::ConfigsAudit, "system-audit"),
        )
    );
    assert_eq!(
        resolve_health_jump_targets(&[&pac]),
        (
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
        )
    );
    assert_eq!(
        resolve_health_jump_targets(&[&pac, &fw]),
        (
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
            (StudioTab::ConfigsAudit, "system-audit"),
        )
    );
}

#[test]
fn classify_audit_fix_covers_error_severity_and_wrong_layer_guards() {
    let cases = [
        (6, "THP: always", HomeFix::ThpMadvise),
        (3, "high-rate USB headroom: low", HomeFix::AudioXrunGuard),
        (7, "Firewall: disabled", HomeFix::HostFirewall),
    ];
    for (layer, token, expected) in cases {
        let err_item = audit_item(layer, AuditSeverity::Error, token);
        assert_eq!(classify_audit_fix(&err_item), Some(expected));
        let ok_item = audit_item(layer, AuditSeverity::Ok, token);
        assert_eq!(classify_audit_fix(&ok_item), None);
        let wrong_layer = audit_item(1, AuditSeverity::Error, token);
        assert_eq!(classify_audit_fix(&wrong_layer), None);
    }
    let protected = audit_item(3, AuditSeverity::Warn, "high-rate USB headroom: protected");
    assert_eq!(classify_audit_fix(&protected), None);
}

#[test]
fn deep_link_destination_labels_are_strict_single_language_for_all_arms() {
    let targets: &[(StudioTab, &str)] = &[
        (StudioTab::ConfigsAudit, "configs-editor"),
        (StudioTab::ConfigsAudit, "pacnew-resolver"),
        (StudioTab::ConfigsAudit, "kernel-tunables"),
        (StudioTab::ConfigsAudit, "configs-user-env"),
        (StudioTab::ConfigsAudit, "system-audit"),
        (StudioTab::PerformanceGaming, "perf-cockpit"),
        (StudioTab::PerformanceGaming, "perf-scx-silicon"),
        (StudioTab::PerformanceGaming, "perf-gpu-routing"),
        (StudioTab::AudioCapture, "audio-input-quantum"),
        (StudioTab::AudioCapture, "audio-master"),
        (StudioTab::NetworkRemote, "net-remote"),
        (StudioTab::NetworkRemote, "net-proxy"),
        (StudioTab::DisplayInput, "input-fcitx5"),
        (StudioTab::DisplayInput, "display-canvas"),
        (StudioTab::Appearance, "appearance-fonts-themes"),
        (StudioTab::Appearance, "appearance-timezone"),
        (StudioTab::StorageServices, "storage-zram-maint"),
        (StudioTab::StorageServices, "storage-mounts"),
        (StudioTab::StorageServices, "boot-kernels"),
        (StudioTab::StorageServices, "services-boot-profile"),
        (StudioTab::NotificationsKeybinds, "niri-window-rules"),
        (StudioTab::NotificationsKeybinds, "keybinds-table"),
        (StudioTab::PackagesSecurity, "pkg-security"),
        (StudioTab::Home, "unknown-card-fallback"),
    ];
    for &(tab, card_id) in targets {
        for loc in UiLocale::ALL {
            let label = deep_link_destination_label(tab, card_id, loc);
            assert!(!label.is_empty());
            validate_single_language_copy(loc, label)
                .unwrap_or_else(|e| panic!("{tab:?}/{card_id} ({loc}): {label:?} -> {e}"));
        }
    }
}

#[test]
fn deep_link_edge_cases_and_pacnew_zero_substring_bug_note() {
    // Layer 3 title-only fallback routes USB/quantum titles to `audio-input-quantum`.
    let mut l3_title = audit_item(3, AuditSeverity::Warn, "Audio sink underrun detected");
    l3_title.title_en = "USB Audio Quantum".into();
    assert_eq!(
        deep_link_for_audit_item(&l3_title),
        (StudioTab::AudioCapture, "audio-input-quantum")
    );

    // Layer 6 marker counts: 0 -> kernel-tunables, >0 -> pacnew-resolver.
    let l6_zero = audit_item(6, AuditSeverity::Warn, "pending .pacnew/.pacsave: 0, THP: always");
    assert_eq!(
        deep_link_for_audit_item(&l6_zero),
        (StudioTab::ConfigsAudit, "kernel-tunables")
    );
    let l6_many = audit_item(6, AuditSeverity::Warn, "pending .pacnew/.pacsave: 42");
    assert_eq!(
        deep_link_for_audit_item(&l6_many),
        (StudioTab::ConfigsAudit, "pacnew-resolver")
    );

    // Unknown counts should never suppress a separate, actionable storage issue.
    for (storage, expected) in [
        ("ZRAM: active, THP: madvise", (StudioTab::ConfigsAudit, "pacnew-resolver")),
        ("ZRAM: active, THP: always", (StudioTab::ConfigsAudit, "kernel-tunables")),
        ("ZRAM: inactive, THP: madvise", (StudioTab::StorageServices, "storage-zram-maint")),
    ] {
        let detail = format!("{storage}, pending .pacnew/.pacsave: unknown (scan incomplete)");
        let item = audit_item(6, AuditSeverity::Warn, &detail);
        assert_eq!(deep_link_for_audit_item(&item), expected);
    }

    // Multi-digit counts ending in `0` must NOT falsely match `"0 .pacnew"` / `"0 pending"`;
    // they route to `"pacnew-resolver"`, while true `0` boundaries still route to `"kernel-tunables"`.
    let l6_ten_pacnew = audit_item(6, AuditSeverity::Warn, "10 .pacnew files");
    assert_eq!(
        deep_link_for_audit_item(&l6_ten_pacnew),
        (StudioTab::ConfigsAudit, "pacnew-resolver")
    );
    let l6_ten_pending = audit_item(6, AuditSeverity::Warn, "10 pending .pacsave");
    assert_eq!(
        deep_link_for_audit_item(&l6_ten_pending),
        (StudioTab::ConfigsAudit, "pacnew-resolver")
    );
    let l6_zero_word = audit_item(6, AuditSeverity::Warn, "0 .pacnew files");
    assert_eq!(
        deep_link_for_audit_item(&l6_zero_word),
        (StudioTab::ConfigsAudit, "kernel-tunables")
    );
    let l6_zero_pending = audit_item(6, AuditSeverity::Warn, "0 pending .pacsave");
    assert_eq!(
        deep_link_for_audit_item(&l6_zero_pending),
        (StudioTab::ConfigsAudit, "kernel-tunables")
    );

    // Layer 7 synthetic snippet without `Session env:` still routes drop-in names directly.
    let l7_synth_proxy = audit_item(7, AuditSeverity::Error, "60-niridesk-proxy.conf invalid");
    assert_eq!(
        deep_link_for_audit_item(&l7_synth_proxy),
        (StudioTab::NetworkRemote, "net-proxy")
    );
    for layer in [0, 8, u8::MAX] {
        assert_eq!(
            deep_link_for_audit_item(&audit_item(layer, AuditSeverity::Warn, "other")),
            (StudioTab::ConfigsAudit, "system-audit")
        );
    }
}

#[test]
fn sanitize_copy_unicode_ws_and_bidi_passthrough_note() {
    let unicode_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();
    assert_eq!(
        sanitize_copy(&unicode_ws, "默认", "Default", UiLocale::EnUs),
        "Default"
    );
    assert_eq!(
        sanitize_copy(
            &format!("{unicode_ws}系统就绪{unicode_ws}"),
            "默认",
            "Default",
            UiLocale::ZhCn
        ),
        "系统就绪"
    );
    assert_eq!(
        sanitize_copy("mixed 中文 copy", "默认", "Default", UiLocale::ZhCn),
        "默认"
    );

    // Canonical 17 Bidi/invisible format chars and all 65 C0/DEL/C1 controls are stripped
    // (with whitespace controls collapsed to `' '` before control stripping).
    let bidi_wrapped = format!("{}Ready{}", ALL_17_BIDI_CHARS[10], '\x07');
    assert_eq!(
        sanitize_copy(&bidi_wrapped, "默认", "Default", UiLocale::EnUs),
        "Ready"
    );
    let bidi_all: String = ALL_17_BIDI_CHARS.iter().copied().collect();
    assert_eq!(
        sanitize_copy(&format!("{bidi_all}系统就绪{bidi_all}\x07"), "默认", "Default", UiLocale::ZhCn),
        "系统就绪"
    );
    assert_eq!(
        sanitize_copy(&bidi_all, "默认", "Default", UiLocale::EnUs),
        "Default"
    );
    let ctrls_only: String = all_65_c0_del_c1_controls().collect();
    assert_eq!(
        sanitize_copy(&ctrls_only, "默认", "Default", UiLocale::EnUs),
        "Default"
    );
    assert_eq!(
        sanitize_copy("System\u{000B}ready\u{0085}now", "默认", "Default", UiLocale::EnUs),
        "System ready now"
    );
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(all_65_c0_del_c1_controls().count(), 65);
    assert_eq!(ALL_18_NON_CONTROL_UNICODE_WS.len(), 18);
}
