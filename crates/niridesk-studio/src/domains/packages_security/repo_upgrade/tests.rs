//! Deterministic pure-Rust unit tests for `packages_security::repo_upgrade`.
//!
//! Covers mirrorlist badge/summary/preset helpers and module-level `repo_search` re-exports
//! without creating GTK widgets, reading host paths, or mutating process environment variables.

use std::collections::HashSet;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus, MirrorRegionPreset, PackageOpOutcome};

use super::mirrorlist_helpers::{
    format_mirror_benchmark_summary, format_mirror_enabled_badge,
    format_mirror_preset_loaded_toast, format_mirror_rtt_badge, mirror_region_preset_label,
};
use super::{format_repo_search_summary, format_upgrade_result_banner};
use crate::domains::BadgeKind;

type EnabledBadgeCase = (usize, usize, UiLocale, &'static str, BadgeKind);
type RttBadgeCase = (MirrorProbeStatus, Option<u64>, UiLocale, &'static str, BadgeKind);
type BenchmarkSummaryCase = (usize, usize, Option<u64>, UiLocale, &'static str);
type PresetLabelCase = (MirrorRegionPreset, &'static str, &'static str);
type SearchSummaryCase = (usize, bool, UiLocale, &'static str);
type UpgradeBannerCase = (bool, Option<&'static str>, UiLocale, &'static str);

const ALL_PRESETS: [MirrorRegionPreset; 5] = [
    MirrorRegionPreset::ChinaMainland,
    MirrorRegionPreset::GlobalFastly,
    MirrorRegionPreset::AsiaPacific,
    MirrorRegionPreset::Europe,
    MirrorRegionPreset::NorthAmerica,
];

/// Matches `repo_search::helpers::MAX_SNAP_ID_DISPLAY_CHARS`.
const MAX_SNAP_ID_DISPLAY_CHARS: usize = 64;

fn sample_mirror(status: MirrorProbeStatus, rtt_ms: Option<u64>) -> ArchMirrorEntry {
    ArchMirrorEntry {
        id: 0,
        url: "https://mirrors.example.org/archlinux/$repo/os/$arch".into(),
        enabled: true,
        region_header: Some("Global".into()),
        comment_header: None,
        rtt_ms,
        probe_status: status,
        probe_detail: None,
    }
}

fn sample_outcome(success: bool, snapshot_created: Option<&str>) -> PackageOpOutcome {
    PackageOpOutcome {
        success,
        snapshot_created: snapshot_created.map(str::to_string),
        summary: String::new(),
        output_tail: String::new(),
    }
}

#[test]
fn mirrorlist_ui_copy_and_badges_pass_single_language_audit() {
    const {
        assert!(ALL_PRESETS.len() == 5);
        assert!(UiLocale::ALL.len() == 2);
        assert!(MAX_SNAP_ID_DISPLAY_CHARS == 64);
    }

    let sample = sample_mirror(MirrorProbeStatus::Reachable, Some(42));
    for loc in UiLocale::ALL {
        for (en, tot) in [(0, 4), (2, 4), (0, 0)] {
            let (txt, _) = format_mirror_enabled_badge(en, tot, loc);
            validate_single_language_copy(loc, &txt).unwrap();
        }
        for status in [
            MirrorProbeStatus::Reachable,
            MirrorProbeStatus::Timeout,
            MirrorProbeStatus::Unreachable,
            MirrorProbeStatus::Untested,
        ] {
            let mut e = sample.clone();
            e.probe_status = status;
            let (txt, _) = format_mirror_rtt_badge(&e, loc);
            validate_single_language_copy(loc, &txt).unwrap();
        }
        for fast in [Some(35), None] {
            let sum = format_mirror_benchmark_summary(3, 5, fast, loc);
            validate_single_language_copy(loc, &sum).unwrap();
        }
        for preset in ALL_PRESETS {
            let lbl = mirror_region_preset_label(preset, loc);
            validate_single_language_copy(loc, lbl).unwrap();
            let toast = format_mirror_preset_loaded_toast(preset, loc);
            validate_single_language_copy(loc, &toast).unwrap();
        }
        for static_copy in [
            tr(loc, "地区预设", "Region Presets"),
            tr(
                loc,
                "Arch 软件源 Mirrorlist 测速与排序",
                "Arch Mirrorlist Speed Benchmarker",
            ),
            tr(
                loc,
                "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
                "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
            ),
            tr(loc, "测速全部镜像", "Benchmark RTT"),
            tr(loc, "按最快排序", "Sort Fastest"),
            tr(loc, "保存 Mirrorlist", "Save Mirrorlist"),
            tr(
                loc,
                "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                "Refused save: at least one enabled mirror is required.",
            ),
        ] {
            validate_single_language_copy(loc, static_copy).unwrap();
        }
    }
}

#[test]
fn format_mirror_enabled_badge_covers_ratio_and_empty_boundaries() {
    let cases: [EnabledBadgeCase; 10] = [
        (0, 0, UiLocale::ZhCn, "0/0 已启用", BadgeKind::Neutral),
        (0, 0, UiLocale::EnUs, "0/0 Enabled", BadgeKind::Neutral),
        // `total == 0` takes precedence over `enabled > 0`.
        (3, 0, UiLocale::ZhCn, "3/0 已启用", BadgeKind::Neutral),
        (0, 1, UiLocale::ZhCn, "0/1 已启用", BadgeKind::Err),
        (0, 4, UiLocale::EnUs, "0/4 Enabled", BadgeKind::Err),
        (1, 4, UiLocale::ZhCn, "1/4 已启用", BadgeKind::Ok),
        (4, 4, UiLocale::EnUs, "4/4 Enabled", BadgeKind::Ok),
        // Unclamped when `enabled > total`.
        (5, 4, UiLocale::EnUs, "5/4 Enabled", BadgeKind::Ok),
        (
            usize::MAX,
            usize::MAX,
            UiLocale::ZhCn,
            "18446744073709551615/18446744073709551615 已启用",
            BadgeKind::Ok,
        ),
        (
            0,
            usize::MAX,
            UiLocale::EnUs,
            "0/18446744073709551615 Enabled",
            BadgeKind::Err,
        ),
    ];

    for (enabled, total, loc, expected_txt, expected_kind) in cases {
        let (txt, kind) = format_mirror_enabled_badge(enabled, total, loc);
        assert_eq!((txt.as_str(), kind), (expected_txt, expected_kind));
        validate_single_language_copy(loc, &txt).unwrap();
    }
}

#[test]
fn format_mirror_rtt_badge_enforces_status_precedence_and_latency_threshold() {
    let cases: [RttBadgeCase; 17] = [
        // Reachable latency threshold boundary at 250ms (`< 250` => Ok, `>= 250` => Warn).
        (MirrorProbeStatus::Reachable, Some(0), UiLocale::EnUs, "0ms", BadgeKind::Ok),
        (MirrorProbeStatus::Reachable, Some(249), UiLocale::ZhCn, "249ms", BadgeKind::Ok),
        (MirrorProbeStatus::Reachable, Some(250), UiLocale::ZhCn, "250ms", BadgeKind::Warn),
        (MirrorProbeStatus::Reachable, Some(251), UiLocale::EnUs, "251ms", BadgeKind::Warn),
        (MirrorProbeStatus::Reachable, Some(10_000), UiLocale::EnUs, "10000ms", BadgeKind::Warn),
        (
            MirrorProbeStatus::Reachable,
            Some(u64::MAX - 1),
            UiLocale::EnUs,
            "18446744073709551614ms",
            BadgeKind::Warn,
        ),
        // Reachable without measured latency or carrying the `u64::MAX` sort sentinel falls back to Untested / Neutral.
        (MirrorProbeStatus::Reachable, Some(u64::MAX), UiLocale::ZhCn, "未测速", BadgeKind::Neutral),
        (MirrorProbeStatus::Reachable, Some(u64::MAX), UiLocale::EnUs, "Untested", BadgeKind::Neutral),
        (MirrorProbeStatus::Reachable, None, UiLocale::ZhCn, "未测速", BadgeKind::Neutral),
        (MirrorProbeStatus::Reachable, None, UiLocale::EnUs, "Untested", BadgeKind::Neutral),
        // Non-reachable probe statuses override any stale `rtt_ms`.
        (MirrorProbeStatus::Timeout, Some(12), UiLocale::ZhCn, "超时", BadgeKind::Warn),
        (MirrorProbeStatus::Timeout, None, UiLocale::EnUs, "Timeout", BadgeKind::Warn),
        (MirrorProbeStatus::Unreachable, Some(12), UiLocale::ZhCn, "不可达", BadgeKind::Err),
        (MirrorProbeStatus::Unreachable, None, UiLocale::EnUs, "Unreachable", BadgeKind::Err),
        (MirrorProbeStatus::Untested, Some(12), UiLocale::ZhCn, "未测速", BadgeKind::Neutral),
        (MirrorProbeStatus::Untested, None, UiLocale::EnUs, "Untested", BadgeKind::Neutral),
        (MirrorProbeStatus::Timeout, Some(999), UiLocale::EnUs, "Timeout", BadgeKind::Warn),
    ];

    for (status, rtt_ms, loc, expected_txt, expected_kind) in cases {
        let entry = sample_mirror(status, rtt_ms);
        let (txt, kind) = format_mirror_rtt_badge(&entry, loc);
        assert_eq!((txt.as_str(), kind), (expected_txt, expected_kind));
        validate_single_language_copy(loc, &txt).unwrap();
    }
}

#[test]
fn format_mirror_benchmark_summary_covers_reachable_offline_and_zero_totals() {
    let cases: [BenchmarkSummaryCase; 13] = [
        (
            0,
            0,
            None,
            UiLocale::ZhCn,
            "测速完成：0 个镜像当前均不可达或超时（离线环境不影响现有配置）。",
        ),
        (
            0,
            0,
            None,
            UiLocale::EnUs,
            "Benchmark finished: 0/0 mirrors reachable (offline or timed out).",
        ),
        (
            0,
            5,
            None,
            UiLocale::ZhCn,
            "测速完成：5 个镜像当前均不可达或超时（离线环境不影响现有配置）。",
        ),
        (
            0,
            5,
            None,
            UiLocale::EnUs,
            "Benchmark finished: 0/5 mirrors reachable (offline or timed out).",
        ),
        (
            0,
            5,
            Some(u64::MAX),
            UiLocale::EnUs,
            "Benchmark finished: 0/5 mirrors reachable (offline or timed out).",
        ),
        (
            2,
            5,
            None,
            UiLocale::ZhCn,
            "测速完成：2/5 个镜像可达（未获取有效 RTT）。",
        ),
        (
            2,
            5,
            None,
            UiLocale::EnUs,
            "Benchmark finished: 2/5 mirrors reachable (RTT unavailable).",
        ),
        (
            2,
            5,
            Some(u64::MAX),
            UiLocale::ZhCn,
            "测速完成：2/5 个镜像可达（未获取有效 RTT）。",
        ),
        (
            2,
            5,
            Some(u64::MAX),
            UiLocale::EnUs,
            "Benchmark finished: 2/5 mirrors reachable (RTT unavailable).",
        ),
        (
            3,
            5,
            Some(0),
            UiLocale::ZhCn,
            "测速完成：3/5 个镜像可达，最快 RTT 0ms。",
        ),
        (
            3,
            5,
            Some(35),
            UiLocale::EnUs,
            "Benchmark finished: 3/5 mirrors reachable (fastest RTT 35ms).",
        ),
        (
            5,
            5,
            Some(12),
            UiLocale::ZhCn,
            "测速完成：5/5 个镜像可达，最快 RTT 12ms。",
        ),
        (
            usize::MAX,
            usize::MAX,
            Some(u64::MAX - 1),
            UiLocale::EnUs,
            "Benchmark finished: 18446744073709551615/18446744073709551615 mirrors reachable (fastest RTT 18446744073709551614ms).",
        ),
    ];

    for (reachable, total, fastest_ms, loc, expected) in cases {
        let got = format_mirror_benchmark_summary(reachable, total, fastest_ms, loc);
        assert_eq!(got, expected);
        validate_single_language_copy(loc, &got).unwrap();
    }
}

#[test]
fn mirror_region_preset_labels_and_toasts_are_unique_and_consistent() {
    let expected: [PresetLabelCase; 5] = [
        (MirrorRegionPreset::ChinaMainland, "中国大陆", "China Mainland"),
        (MirrorRegionPreset::GlobalFastly, "全球通用", "Global"),
        (MirrorRegionPreset::AsiaPacific, "亚太", "APAC"),
        (MirrorRegionPreset::Europe, "欧洲", "Europe"),
        (MirrorRegionPreset::NorthAmerica, "北美", "North America"),
    ];

    for loc in UiLocale::ALL {
        let mut seen_labels = HashSet::new();
        for (preset, zh, en) in expected {
            let lbl = mirror_region_preset_label(preset, loc);
            let want = if loc.is_zh() { zh } else { en };
            assert_eq!(lbl, want);
            assert!(
                seen_labels.insert(lbl),
                "duplicate preset label {lbl:?} for {loc:?}"
            );
            let toast = format_mirror_preset_loaded_toast(preset, loc);
            assert!(
                toast.contains(lbl),
                "toast {toast:?} must include preset label {lbl:?}"
            );
            validate_single_language_copy(loc, lbl).unwrap();
            validate_single_language_copy(loc, &toast).unwrap();
        }
        assert_eq!(seen_labels.len(), ALL_PRESETS.len());
    }
}

#[test]
fn format_repo_search_summary_handles_aur_flag_counts_and_single_language() {
    let cases: [SearchSummaryCase; 8] = [
        (0, false, UiLocale::ZhCn, "检索到 0 个官方仓库匹配项"),
        (0, true, UiLocale::ZhCn, "检索到 0 个官方仓库与 AUR 匹配项"),
        (1, false, UiLocale::EnUs, "Found 1 official repository matches"),
        (1, true, UiLocale::EnUs, "Found 1 official & AUR package matches"),
        (40, false, UiLocale::ZhCn, "检索到 40 个官方仓库匹配项"),
        (40, true, UiLocale::EnUs, "Found 40 official & AUR package matches"),
        (
            usize::MAX,
            false,
            UiLocale::EnUs,
            "Found 18446744073709551615 official repository matches",
        ),
        (
            usize::MAX,
            true,
            UiLocale::ZhCn,
            "检索到 18446744073709551615 个官方仓库与 AUR 匹配项",
        ),
    ];

    for (count, include_aur, loc, expected) in cases {
        let got = format_repo_search_summary(count, include_aur, loc);
        assert_eq!(got, expected);
        validate_single_language_copy(loc, &got).unwrap();
    }

    for loc in UiLocale::ALL {
        assert_ne!(
            format_repo_search_summary(5, false, loc),
            format_repo_search_summary(5, true, loc)
        );
    }
}

#[test]
fn format_upgrade_result_banner_covers_all_branches_sanitization_and_truncation() {
    let cases: [UpgradeBannerCase; 10] = [
        (
            true,
            Some("42"),
            UiLocale::ZhCn,
            "已创建 Snapper 快照 #42 并完成全系统更新。",
        ),
        (true, None, UiLocale::ZhCn, "已完成全系统更新。"),
        (
            false,
            Some("42"),
            UiLocale::ZhCn,
            "已创建 Snapper 快照 #42，但系统更新未完全成功，请展开下方日志排查。",
        ),
        (
            false,
            None,
            UiLocale::ZhCn,
            "全系统更新未成功，请展开下方输出日志排查原因。",
        ),
        (
            true,
            Some("42"),
            UiLocale::EnUs,
            "Created Snapper root snapshot #42 and completed full system upgrade.",
        ),
        (true, None, UiLocale::EnUs, "Completed full system upgrade."),
        (
            false,
            Some("42"),
            UiLocale::EnUs,
            "Created Snapper root snapshot #42, but system upgrade reported errors; inspect log below.",
        ),
        (
            false,
            None,
            UiLocale::EnUs,
            "System upgrade did not complete cleanly; inspect log output below.",
        ),
        // Whitespace/Bidi/control-only snapshot IDs collapse to the no-snapshot branch.
        (
            false,
            Some(" \r\n\t\u{202E}\u{2066}\x1b "),
            UiLocale::ZhCn,
            "全系统更新未成功，请展开下方输出日志排查原因。",
        ),
        (
            true,
            Some("\u{200F}\u{061C}\t\x00"),
            UiLocale::EnUs,
            "Completed full system upgrade.",
        ),
    ];

    for (success, snap, loc, expected) in cases {
        let got = format_upgrade_result_banner(&sample_outcome(success, snap), loc);
        assert_eq!(got, expected);
        validate_single_language_copy(loc, &got).unwrap();
    }

    // Hostile snapshot ID with line breaks/Unicode spaces/Bidi controls collapses without gluing.
    let hostile = sample_outcome(false, Some("  99\r\n\u{00A0}spoof\u{202E}\x07\x1b[31m "));
    let hostile_en = format_upgrade_result_banner(&hostile, UiLocale::EnUs);
    assert_eq!(
        hostile_en,
        "Created Snapper root snapshot #99 spoof[31m, but system upgrade reported errors; inspect log below."
    );
    validate_single_language_copy(UiLocale::EnUs, &hostile_en).unwrap();

    // Oversized snapshot IDs truncate cleanly to MAX_SNAP_ID_DISPLAY_CHARS with trailing '…'.
    let long_snap = "9".repeat(MAX_SNAP_ID_DISPLAY_CHARS + 100);
    let expected_trunc = format!("{}…", "9".repeat(MAX_SNAP_ID_DISPLAY_CHARS - 1));
    let long_zh = format_upgrade_result_banner(&sample_outcome(true, Some(&long_snap)), UiLocale::ZhCn);
    assert_eq!(
        long_zh,
        format!("已创建 Snapper 快照 #{expected_trunc} 并完成全系统更新。")
    );
    validate_single_language_copy(UiLocale::ZhCn, &long_zh).unwrap();
}

#[test]
fn format_upgrade_result_banner_handles_exact_unicode_bounds_and_all_bidi_controls() {
    const ALL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for ch in ALL_17_BIDI {
        let only = ch.to_string();
        let zh = format_upgrade_result_banner(&sample_outcome(true, Some(&only)), UiLocale::ZhCn);
        assert_eq!(zh, "已完成全系统更新。", "bidi-only {ch:?}");
        validate_single_language_copy(UiLocale::ZhCn, &zh).unwrap();

        let wrapped = format!("4{ch}2");
        let en = format_upgrade_result_banner(&sample_outcome(true, Some(&wrapped)), UiLocale::EnUs);
        assert_eq!(
            en,
            "Created Snapper root snapshot #42 and completed full system upgrade.",
            "bidi-wrapped {ch:?}"
        );
        validate_single_language_copy(UiLocale::EnUs, &en).unwrap();
    }

    // Exact MAX_SNAP_ID_DISPLAY_CHARS boundary: ASCII and multibyte Unicode.
    for (unit, loc) in [("7", UiLocale::EnUs), ("🦀", UiLocale::ZhCn)] {
        let exact = unit.repeat(MAX_SNAP_ID_DISPLAY_CHARS);
        let got_exact = format_upgrade_result_banner(&sample_outcome(true, Some(&exact)), loc);
        assert!(got_exact.contains(&format!("#{exact}")), "exact cap should not truncate");
        assert!(!got_exact.contains('…'));
        validate_single_language_copy(loc, &got_exact).unwrap();

        let over = unit.repeat(MAX_SNAP_ID_DISPLAY_CHARS + 1);
        let expected_trunc = format!("{}…", unit.repeat(MAX_SNAP_ID_DISPLAY_CHARS - 1));
        let got_over = format_upgrade_result_banner(&sample_outcome(true, Some(&over)), loc);
        assert!(got_over.contains(&format!("#{expected_trunc}")), "over cap must truncate with '…'");
        validate_single_language_copy(loc, &got_over).unwrap();
    }
}

#[test]
fn format_mirror_rtt_badge_ignores_disabled_flag_and_hostile_metadata_fields() {
    let entry = ArchMirrorEntry {
        id: usize::MAX,
        url: "https://\u{202E}evil.example/\x07\n$repo/os/$arch".into(),
        enabled: false,
        region_header: Some("\u{2066}Region\x00".into()),
        comment_header: Some("\u{FEFF}Comment\r\n".into()),
        rtt_ms: Some(123),
        probe_status: MirrorProbeStatus::Reachable,
        probe_detail: Some("\x1b[31merror\u{202E}".into()),
    };

    for (loc, want) in [(UiLocale::ZhCn, "123ms"), (UiLocale::EnUs, "123ms")] {
        let (txt, kind) = format_mirror_rtt_badge(&entry, loc);
        assert_eq!((txt.as_str(), kind), (want, BadgeKind::Ok));
        validate_single_language_copy(loc, &txt).unwrap();
    }
}
