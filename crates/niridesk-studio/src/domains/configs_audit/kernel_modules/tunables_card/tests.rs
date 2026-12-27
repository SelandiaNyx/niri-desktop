//! Unit tests for `kernel_modules::tunables_card`.
//!
//! - **What this file owns**: Pure headless Rust edge-case tests for `clamp_parallel_downloads`,
//!   its boundary agreement with `niridesk_sys::validate_pacman_parallel_downloads`, snapshot
//!   fallback invariants, canonical 17 Bidi/C0/C1/Unicode-whitespace sanitization bounds, and
//!   strict single-language copy audits for `widgets.rs` (`zh_CN` / `en_US`).
//! - **What this file does NOT own**: GTK widget construction/wiring (`widgets.rs`,
//!   `actions_wire/`), Polkit copy formatters (`actions_wire/tests.rs`), or `niridesk-sys`
//!   parser/patcher tests. Zero GTK display, zero `env::set_var`, zero hardcoded host paths.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line};
use niridesk_sys::{
    KernelTunablesSnapshot, SystemOpsError, validate_pacman_parallel_downloads,
};

use super::clamp_parallel_downloads;
use crate::domains::BadgeKind;
use crate::domains::configs_audit::kernel_modules::helpers::{
    format_vm_readout, thp_badge_copy,
};

type FloatClampCase = (f64, u32);
type ValidatorFn = fn(u32) -> Result<(), SystemOpsError>;
type LocalePair = [UiLocale; 2];
type CopyPair = (&'static str, &'static str);
type ThpBadgeCase = (&'static str, &'static str, &'static str, BadgeKind);

const PD_MIN: u32 = 1;
const PD_MAX: u32 = 32;
const PD_DEFAULT: u32 = 5;
const PD_PRESETS: [u32; 3] = [5, 8, 10];
const LOCALES: LocalePair = [UiLocale::ZhCn, UiLocale::EnUs];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Unicode whitespace characters that must collapse to ASCII `' '` before control stripping.
const UNICODE_WHITESPACE_SAMPLES: [char; 23] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}',
    '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

fn step_down_pos(x: f64) -> f64 {
    debug_assert!(x > 0.0 && x.is_finite());
    f64::from_bits(x.to_bits() - 1)
}

fn step_up_nonneg(x: f64) -> f64 {
    debug_assert!(x >= 0.0 && x.is_finite());
    f64::from_bits(x.to_bits() + 1)
}

fn assert_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language copy violation for {loc:?}: {text:?}"
    );
}

#[test]
fn parallel_downloads_compile_time_contract_holds() {
    const {
        assert!(PD_MIN == 1);
        assert!(PD_MAX == 32);
        assert!(PD_MIN < PD_MAX);
        assert!(PD_DEFAULT >= PD_MIN && PD_DEFAULT <= PD_MAX);
        assert!(PD_PRESETS[0] == PD_DEFAULT);
        assert!(PD_PRESETS[0] < PD_PRESETS[1] && PD_PRESETS[1] < PD_PRESETS[2]);
        assert!(PD_PRESETS[2] <= PD_MAX);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(LOCALES.len() == 2);
    }
    assert_eq!(clamp_parallel_downloads(f64::from(PD_DEFAULT)), PD_DEFAULT);
    assert!(validate_pacman_parallel_downloads(PD_MIN).is_ok());
    assert!(validate_pacman_parallel_downloads(PD_MAX).is_ok());
}

#[test]
fn clamp_parallel_downloads_guards_non_finite_and_bounds() {
    let cases: [FloatClampCase; 8] = [
        (f64::NAN, PD_DEFAULT),
        (f64::INFINITY, PD_DEFAULT),
        (f64::NEG_INFINITY, PD_DEFAULT),
        (-5.0, PD_MIN),
        (0.0, PD_MIN),
        (5.4, 5),
        (32.0, PD_MAX),
        (100.0, PD_MAX),
    ];
    for (raw, expected) in cases {
        assert_eq!(clamp_parallel_downloads(raw), expected, "raw={raw:?}");
    }
}

#[test]
fn clamp_parallel_downloads_handles_negative_nan_payloads_and_infinities() {
    let validate: ValidatorFn = validate_pacman_parallel_downloads;
    let non_finite = [
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001), // +sNaN
        f64::from_bits(0xfff0_0000_0000_0001), // -sNaN
        f64::from_bits(0x7ff8_0000_0000_0001), // +qNaN payload
        f64::from_bits(0xfff8_0000_0000_0042), // -qNaN payload
        f64::from_bits(0x7fff_ffff_ffff_ffff), // +qNaN max payload
        f64::from_bits(0xffff_ffff_ffff_ffff), // -qNaN max payload
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for raw in non_finite {
        assert!(!raw.is_finite());
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, PD_DEFAULT, "expected safe default for non-finite {raw:?}");
        assert!(validate(out).is_ok());
    }
}

#[test]
fn clamp_parallel_downloads_handles_signed_zero_subnormals_and_extreme_finites() {
    let clamp_low = [
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::from_bits(0x0000_0000_0000_0001), // smallest +subnormal
        f64::from_bits(0x8000_0000_0000_0001), // smallest -subnormal
        -f64::EPSILON,
        step_down_pos(1.0),
        step_up_nonneg(1.0),
        -1e300,
        i64::MIN as f64,
        -(u128::MAX as f64),
        f64::MIN,
    ];
    for raw in clamp_low {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, PD_MIN, "expected lower clamp {PD_MIN} for {raw:?}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }

    let clamp_high = [
        step_down_pos(32.0),
        step_up_nonneg(32.0),
        (u32::MAX as f64) + 10.0,
        i64::MAX as f64,
        u64::MAX as f64,
        u128::MAX as f64,
        1e300,
        f64::MAX,
    ];
    for raw in clamp_high {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, PD_MAX, "expected upper clamp {PD_MAX} for {raw:?}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }
}

#[test]
fn clamp_parallel_downloads_rounds_halfway_ties_away_from_zero_at_exact_ulps() {
    const {
        assert!(PD_MIN == 1 && PD_MAX == 32);
    }
    // Every exact halfway boundary k + 0.5 for k in 0..=32 must round away from zero before clamp.
    for k in 0_u32..=PD_MAX {
        let half = f64::from(k) + 0.5;
        let below = step_down_pos(half);
        let above = step_up_nonneg(half);

        let expected_below = k.clamp(PD_MIN, PD_MAX);
        let expected_half = (k + 1).clamp(PD_MIN, PD_MAX);
        assert_eq!(
            clamp_parallel_downloads(below),
            expected_below,
            "below halfway {below:?} (k={k})"
        );
        assert_eq!(
            clamp_parallel_downloads(half),
            expected_half,
            "exact halfway {half:?} (k={k}) must round away from zero"
        );
        assert_eq!(
            clamp_parallel_downloads(above),
            expected_half,
            "above halfway {above:?} (k={k})"
        );
    }
    // Explicit negative halfways collapse to PD_MIN.
    for neg in [-100.5, -32.5, -1.5, -0.5, -0.4999] {
        assert_eq!(clamp_parallel_downloads(neg), PD_MIN, "neg={neg}");
    }
}

#[test]
fn clamp_parallel_downloads_round_trips_integers_and_is_idempotent() {
    for n in PD_MIN..=PD_MAX {
        let out = clamp_parallel_downloads(f64::from(n));
        assert_eq!(out, n);
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }
    for preset in PD_PRESETS {
        assert_eq!(clamp_parallel_downloads(f64::from(preset)), preset);
    }

    let corpus = [
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -100.7,
        -0.0,
        0.0,
        0.49,
        0.5,
        1.49,
        1.5,
        5.5,
        7.5,
        9.5,
        31.5,
        32.5,
        1024.9,
        f64::MAX,
    ];
    for raw in corpus {
        let once = clamp_parallel_downloads(raw);
        let twice = clamp_parallel_downloads(f64::from(once));
        assert_eq!(twice, once, "idempotence broken for raw={raw:?}");
        assert!((PD_MIN..=PD_MAX).contains(&once));
    }
}

#[test]
fn clamp_parallel_downloads_is_monotone_and_satisfies_sys_validator() {
    const {
        assert!(PD_MIN > 0);
    }
    // 0.125-step sweep across [-10.0, 42.0] verifies monotonicity and validator parity.
    let mut prev = clamp_parallel_downloads(-10.0);
    for step in -80_i32..=336_i32 {
        let raw = f64::from(step) * 0.125;
        let out = clamp_parallel_downloads(raw);
        assert!(
            (PD_MIN..=PD_MAX).contains(&out),
            "clamped value {out} out of 1..=32 for {raw}"
        );
        assert!(
            validate_pacman_parallel_downloads(out).is_ok(),
            "sys validator rejected {out} (from {raw})"
        );
        assert!(
            out >= prev,
            "non-monotone output for {raw}: {out} < {prev}"
        );
        prev = out;
    }
    assert_eq!(prev, PD_MAX);
}

#[test]
fn validate_pacman_parallel_downloads_boundaries_and_error_purity() {
    for ok_val in PD_MIN..=PD_MAX {
        assert_eq!(validate_pacman_parallel_downloads(ok_val).ok(), Some(()));
    }
    for bad_val in [0_u32, 33, 34, 64, 100, u32::from(u16::MAX), u32::MAX] {
        let err = validate_pacman_parallel_downloads(bad_val)
            .expect_err("out-of-range value must fail validation");
        let msg = err.to_string();
        assert!(!msg.is_empty());
        assert!(
            msg.contains(&bad_val.to_string()),
            "error should echo invalid value {bad_val}: {msg:?}"
        );
        for ch in msg.chars() {
            assert!(
                !ch.is_control() && !is_bidi_or_invisible_format(ch),
                "unexpected control/bidi char {ch:?} in {msg:?}"
            );
        }
        assert_single_language(UiLocale::EnUs, &msg);
        assert_eq!(sanitize_single_line(&msg, msg.chars().count()), msg);
    }
}

#[test]
fn snapshot_defaults_and_thp_badges_handle_bidi_controls_and_whitespace() {
    let default_snap = KernelTunablesSnapshot::default();
    let default_pd = default_snap
        .pacman_parallel_downloads
        .unwrap_or(PD_DEFAULT)
        .clamp(PD_MIN, PD_MAX);
    assert_eq!(default_pd, clamp_parallel_downloads(f64::NAN));
    assert!(validate_pacman_parallel_downloads(default_pd).is_ok());

    for raw_pd in [Some(0_u32), Some(1), Some(5), Some(8), Some(10), Some(32), Some(33), Some(u32::MAX)] {
        let clamped_snap = raw_pd.unwrap_or(PD_DEFAULT).clamp(PD_MIN, PD_MAX);
        let clamped_fn = match raw_pd {
            Some(v) => clamp_parallel_downloads(f64::from(v)),
            None => clamp_parallel_downloads(f64::NAN),
        };
        assert_eq!(clamped_snap, clamped_fn, "mismatch for raw_pd={raw_pd:?}");
    }

    let valid_thp: [ThpBadgeCase; 3] = [
        ("madvise", "透明大页：按需推荐", "THP: madvise", BadgeKind::Ok),
        ("always", "透明大页：全局常开", "THP: always", BadgeKind::Warn),
        ("never", "透明大页：已关闭", "THP: never", BadgeKind::Neutral),
    ];
    for (mode, zh_lbl, en_lbl, kind) in valid_thp {
        assert_eq!(thp_badge_copy(mode, UiLocale::ZhCn), (zh_lbl, kind));
        assert_eq!(thp_badge_copy(mode, UiLocale::EnUs), (en_lbl, kind));
    }

    // Any Bidi, C0/C1 control, or Unicode whitespace attached to a THP token must fail closed.
    for ch in ALL_17_BIDI_CHARS
        .into_iter()
        .chain(UNICODE_WHITESPACE_SAMPLES)
        .chain(['\x00', '\x07', '\x1b', '\x7f', '\u{0080}', '\u{009f}'])
    {
        let spoofed = format!("madvise{ch}");
        let (zh, zk) = thp_badge_copy(&spoofed, UiLocale::ZhCn);
        let (en, ek) = thp_badge_copy(&spoofed, UiLocale::EnUs);
        assert_eq!(zk, BadgeKind::Neutral, "ch={ch:?}");
        assert_eq!(ek, BadgeKind::Neutral, "ch={ch:?}");
        assert_single_language(UiLocale::ZhCn, zh);
        assert_single_language(UiLocale::EnUs, en);
    }

    // Ensure format_vm_readout stays single-language for None and extreme u32/u64 bounds.
    let extreme = KernelTunablesSnapshot {
        thp_enabled: "madvise".into(),
        thp_defrag: "defer".into(),
        vm_swappiness: Some(u32::MAX),
        vm_max_map_count: Some(u64::MAX),
        vm_vfs_cache_pressure: Some(0),
        pacman_parallel_downloads: Some(u32::MAX),
        pacman_color_enabled: true,
    };
    for snap in [&default_snap, &extreme] {
        for loc in LOCALES {
            let readout = format_vm_readout(snap, loc);
            assert_single_language(loc, &readout);
        }
    }
}

#[test]
fn canonical_17_bidi_c0_c1_whitespace_and_truncation_sanitization_hold() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
    }
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
    }
    // Check C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control ranges.
    let mut hostile = String::from("alpha");
    for code in (0x00_u32..=0x1F).chain([0x7F]).chain(0x80..=0x9F) {
        if let Some(ch) = char::from_u32(code) {
            hostile.push(ch);
        }
    }
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("beta");
    let cleaned = sanitize_single_line(&hostile, 64);
    assert_eq!(cleaned, "alpha beta");
    for ch in cleaned.chars() {
        assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
    }

    // Every Unicode whitespace sample must act as a separator rather than fusing tokens.
    for ws in UNICODE_WHITESPACE_SAMPLES {
        let joined = format!("left{ws}right");
        assert_eq!(
            sanitize_single_line(&joined, 32),
            "left right",
            "whitespace {ws:?} failed to separate tokens"
        );
    }

    // Truncation boundaries including zero/one cap, exact fit, +1 overflow, and multibyte CJK.
    assert_eq!(sanitize_single_line("hello", 0), "");
    assert_eq!(sanitize_single_line("hello", 1), "…");
    assert_eq!(sanitize_single_line("a", 1), "a");
    assert_eq!(sanitize_single_line("abcd", 4), "abcd");
    assert_eq!(sanitize_single_line("abcde", 4), "abc…");
    assert_eq!(sanitize_single_line("a bcd", 4), "a b…");
    assert_eq!(sanitize_single_line("内核调优参数", 4), "内核调…");
}

#[test]
fn tunables_card_widget_copy_passes_strict_single_language_audit() {
    let pairs: [CopyPair; 19] = [
        ("只读预览模式", "Read-only preview"),
        ("内核与系统核心调优", "Kernel & System Tunables"),
        (
            "一键调控透明大页、虚拟内存映射上限与 Pacman 并行下载，所有底层写入自动备份并经过管理员鉴权。",
            "One-click controls for Transparent Huge Pages, VM mapping limits, and Pacman downloads with local backups and Polkit elevation.",
        ),
        ("扫描中…", "Scanning..."),
        (
            "正在后台读取当前内核参数与 Pacman 配置…",
            "Reading live kernel parameters and /etc/pacman.conf in the background...",
        ),
        ("透明大页模式", "Transparent Huge Pages"),
        (
            "适合游戏与日常兼顾，避免跨核页表抖动。",
            "Recommended madvise mode balances gaming frame pacing and memory throughput.",
        ),
        ("按需推荐", "madvise"),
        ("全局常开", "Always"),
        ("已关闭", "Disabled"),
        ("内存与游戏映射预设", "Memory & Game Mapping Presets"),
        (
            "正在读取当前内存映射参数…",
            "Reading active VM mapping parameters...",
        ),
        ("均衡默认", "Balanced"),
        ("游戏高映射", "Gaming"),
        (
            "Pacman 并行下载与彩色输出",
            "Pacman Parallel Downloads & Color",
        ),
        (
            "完整保留全部软件源、仓库签名与注释，仅调整并行连接数与彩色输出。",
            "Preserves all repositories and comments; updates ParallelDownloads and Color.",
        ),
        ("Pacman 并行下载线程数", "Pacman parallel downloads"),
        ("彩色", "Color"),
        ("开启 Pacman 彩色输出", "Enable Pacman color output"),
    ];
    for loc in LOCALES {
        for (zh, en) in pairs {
            let txt = tr(loc, zh, en);
            assert_single_language(loc, txt);
        }
        assert_single_language(loc, tr(loc, "应用", "Apply"));
    }
}

#[test]
fn thp_badge_copy_rejects_case_variants_padding_and_empty_inputs() {
    let invalid_modes = [
        "",
        " ",
        "MADVISE",
        "Always",
        "NEVER",
        " madvise",
        "madvise ",
        "always\n",
        "never\t",
        "\u{202E}madvise",
        "madvise\u{200B}",
        "unknown",
    ];
    for mode in invalid_modes {
        for loc in LOCALES {
            let (label, kind) = thp_badge_copy(mode, loc);
            assert_eq!(kind, BadgeKind::Neutral, "mode={mode:?} loc={loc:?}");
            assert!(!label.is_empty());
            assert_single_language(loc, label);
            for ch in label.chars() {
                assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
            }
        }
    }
}

#[test]
fn format_vm_readout_handles_partial_options_and_hostile_thp_strings() {
    let swappiness_opts = [None, Some(0), Some(60), Some(100), Some(u32::MAX)];
    let max_map_opts = [None, Some(65_530), Some(1_048_576), Some(u64::MAX)];
    let hostile_thp = format!(
        "madvise{}\x1b[31m\u{0085}\u{3000}",
        ALL_17_BIDI_CHARS.iter().copied().collect::<String>()
    );
    for &sw in &swappiness_opts {
        for &mm in &max_map_opts {
            let snap = KernelTunablesSnapshot {
                thp_enabled: hostile_thp.clone(),
                thp_defrag: "defer\u{202E}".into(),
                vm_swappiness: sw,
                vm_max_map_count: mm,
                vm_vfs_cache_pressure: sw,
                pacman_parallel_downloads: Some(PD_DEFAULT),
                pacman_color_enabled: false,
            };
            for loc in LOCALES {
                let readout = format_vm_readout(&snap, loc);
                assert!(!readout.is_empty());
                assert_single_language(loc, &readout);
                for ch in readout.chars() {
                    assert!(
                        !ch.is_control() && !is_bidi_or_invisible_format(ch),
                        "dirty char {ch:?} in readout {readout:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn sanitize_single_line_handles_emoji_cjk_and_c1_boundary_overflows() {
    for ch in ['x', '调', '⚙'] {
        let fit: String = std::iter::repeat_n(ch, 8).collect();
        let over: String = std::iter::repeat_n(ch, 9).collect();
        assert_eq!(sanitize_single_line(&fit, 8), fit);
        let trunc = sanitize_single_line(&over, 8);
        assert!(trunc.ends_with('…'), "expected ellipsis for {ch:?}");
        assert!(trunc.chars().count() <= 8);
    }
    let mixed = "a\u{0080}\u{009F}\u{202E}调⚙\u{200B}b";
    let clean = sanitize_single_line(mixed, 16);
    assert_eq!(clean, "a调⚙b");
    for ch in clean.chars() {
        assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
    }
}
