//! Unit tests for Domain 2 (`wallpapers/`): LRU cache bounds, sub-tab & fit-mode copy purity,
//! exhaustive backend badge truth table, checked grayscale expansion, rotation-aware primary
//! output resolution, and canonical 17-Bidi/C0/C1/Unicode-whitespace sanitization invariants.
//!
//! - **What this file owns**: Deterministic offline pure-Rust unit tests requiring zero GTK
//!   display server, zero `env::set_var`, zero compositor IPC, and zero hardcoded host paths.
//! - **Explicitly does NOT own**: Realized GTK widget trees, async thumbnail decoding (`Tokio` +
//!   `Pixbuf`), or sub-tab suites under `gallery/`, `scene_controls/`, `playlist_schedule/`, and
//!   `output_policies/`.
//! - **Fault-isolation boundaries**: Strictly validates only pure helper contracts and exported
//!   constants so test failures never mask or mutate production runtime state.

use std::collections::HashSet;
use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NiriLogicalOutput, NiriOutput, NiriOutputMode, WallpaperBackendsInstalled, WallpaperFitMode,
};

use super::helpers::{
    expand_grayscale_thumb_to_rgba, fit_mode_label, fit_mode_tooltip,
    format_wallpaper_backend_badge, resolve_primary_output_info,
};
use super::shared::MAX_THUMB_CACHE;
use super::{BoundedLruCache, subtab_labels};
use crate::domains::BadgeKind;
use crate::domains::sanitize::{
    is_bidi_or_invisible_format, sanitize_single_line, sanitize_single_line_optional,
};

type LocalePair = (UiLocale, niridesk_design::UiLocale);
type ThumbKey = (PathBuf, i32, i32);
type SubtabEntry = (&'static str, &'static str, &'static str);
type GrayscaleCase = (
    &'static str,
    Vec<u8>,
    usize,
    usize,
    usize,
    usize,
    Option<Vec<u8>>,
);
type OutputModeSpec = (u16, u16, u32);

const ALL_LOCALES: [LocalePair; 2] = [
    (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn),
    (UiLocale::EnUs, niridesk_design::UiLocale::EnUs),
];

const ALL_FIT_MODES: [WallpaperFitMode; 5] = [
    WallpaperFitMode::Auto,
    WallpaperFitMode::Contain,
    WallpaperFitMode::Cover,
    WallpaperFitMode::Stretch,
    WallpaperFitMode::Center,
];

const EXPECTED_SUBTAB_IDS: [&str; 4] = [
    "gallery",
    "scene-controls",
    "playlist",
    "outputs-policies",
];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalar values (`!c.is_control() && c.is_whitespace()`,
/// excluding ASCII space `' '`).
const NON_CONTROL_UNICODE_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn has_untrimmed_or_double_ws(s: &str) -> bool {
    s.trim() != s || s.contains("  ")
}

fn assert_pure_copy(loc: niridesk_design::UiLocale, text: &str, max_chars: usize, ctx: &str) {
    assert!(!text.is_empty(), "{ctx}: empty copy");
    assert!(!has_control_or_bidi(text), "{ctx}: control/bidi in {text:?}");
    assert!(
        !has_untrimmed_or_double_ws(text),
        "{ctx}: untrimmed/double ws in {text:?}"
    );
    assert!(
        text.chars().count() <= max_chars,
        "{ctx}: len {} > {max_chars} for {text:?}",
        text.chars().count()
    );
    assert_eq!(
        niridesk_design::validate_single_language_copy(loc, text),
        Ok(()),
        "{ctx}: mixed language in {text:?}"
    );
}

fn mk_output(
    name: &str,
    modes: &[OutputModeSpec],
    current_mode: Option<usize>,
    logical: Option<(u32, u32, f64, &str)>,
) -> NiriOutput {
    NiriOutput {
        name: name.to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: modes
            .iter()
            .enumerate()
            .map(|(i, &(width, height, refresh_rate))| NiriOutputMode {
                width,
                height,
                refresh_rate,
                is_preferred: i == 0,
            })
            .collect(),
        current_mode,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: logical.map(|(width, height, scale, transform)| NiriLogicalOutput {
            x: 0,
            y: 0,
            width,
            height,
            scale,
            transform: transform.to_string(),
        }),
    }
}

#[test]
fn compile_time_invariants_and_constants() {
    const {
        assert!(MAX_THUMB_CACHE >= 16);
        assert!(MAX_THUMB_CACHE <= 512);
        assert!(ALL_LOCALES.len() == 2);
        assert!(ALL_FIT_MODES.len() == 5);
        assert!(EXPECTED_SUBTAB_IDS.len() == 4);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18);
        assert!(usize::BITS >= 32);
    }
    let unique_bidi: HashSet<char> = ALL_17_BIDI_CHARS.into_iter().collect();
    assert_eq!(unique_bidi.len(), 17);
    let unique_ws: HashSet<char> = NON_CONTROL_UNICODE_WHITESPACE.into_iter().collect();
    assert_eq!(unique_ws.len(), 18);
    assert!(
        unique_ws
            .iter()
            .all(|&c| !c.is_control() && c.is_whitespace())
    );
}

#[test]
fn bounded_lru_cache_evicts_oldest_promotes_hits_and_clamps_capacity() {
    let mut cache: BoundedLruCache<&'static str, usize> = BoundedLruCache::new(3);
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.get(&"missing"), None);

    cache.insert("a", 1);
    cache.insert("b", 2);
    cache.insert("c", 3);
    assert_eq!(cache.len(), 3);

    // Promote "a" so "b" becomes least recently used.
    assert_eq!(cache.get(&"a"), Some(1));
    cache.insert("d", 4);
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.get(&"b"), None);
    assert_eq!(cache.get(&"a"), Some(1));
    assert_eq!(cache.get(&"c"), Some(3));
    assert_eq!(cache.get(&"d"), Some(4));

    // Overwriting existing key updates value and promotes it to MRU without eviction.
    // Current LRU -> MRU order is ["a", "c", "d"].
    cache.insert("a", 10);
    assert_eq!(cache.len(), 3);
    cache.insert("e", 5);
    assert_eq!(cache.get(&"c"), None);
    assert_eq!(cache.get(&"a"), Some(10));
    assert_eq!(cache.get(&"d"), Some(4));
    assert_eq!(cache.get(&"e"), Some(5));

    // Capacity 0 clamps to 1 rather than panicking or dropping every insert.
    let mut clamped: BoundedLruCache<&'static str, usize> = BoundedLruCache::new(0);
    clamped.insert("first", 1);
    assert_eq!(clamped.len(), 1);
    assert_eq!(clamped.get(&"first"), Some(1));
    clamped.insert("second", 2);
    assert_eq!(clamped.len(), 1);
    assert_eq!(clamped.get(&"first"), None);
    assert_eq!(clamped.get(&"second"), Some(2));
}

#[test]
fn bounded_lru_cache_handles_thumb_keys_and_max_thumb_cache_bound() {
    let mut cache: BoundedLruCache<ThumbKey, usize> = BoundedLruCache::new(MAX_THUMB_CACHE);
    let k1: ThumbKey = (PathBuf::from("art/scene.png"), 256, 144);
    let k2: ThumbKey = (PathBuf::from("art/scene.png"), 512, 288);
    let k3: ThumbKey = (PathBuf::from("art/other.png"), 256, 144);
    cache.insert(k1.clone(), 1);
    cache.insert(k2.clone(), 2);
    cache.insert(k3.clone(), 3);
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.get(&k1), Some(1));
    assert_eq!(cache.get(&k2), Some(2));
    assert_eq!(cache.get(&k3), Some(3));

    let extra = 32usize;
    let total = MAX_THUMB_CACHE + extra;
    let mut full: BoundedLruCache<ThumbKey, usize> = BoundedLruCache::new(MAX_THUMB_CACHE);
    for i in 0..total {
        full.insert((PathBuf::from(format!("wall/{i}.webp")), 320, 180), i);
    }
    assert_eq!(full.len(), MAX_THUMB_CACHE);
    for i in 0..extra {
        let key = (PathBuf::from(format!("wall/{i}.webp")), 320, 180);
        assert_eq!(full.get(&key), None, "evicted index {i} remained");
    }

    // Touching the oldest surviving entry promotes it past the next eviction.
    let survivor = (PathBuf::from(format!("wall/{extra}.webp")), 320, 180);
    let victim = (PathBuf::from(format!("wall/{}.webp", extra + 1)), 320, 180);
    assert_eq!(full.get(&survivor), Some(extra));
    full.insert((PathBuf::from("wall/new.webp"), 320, 180), 999);
    assert_eq!(full.len(), MAX_THUMB_CACHE);
    assert_eq!(full.get(&survivor), Some(extra));
    assert_eq!(full.get(&victim), None);
}

#[test]
fn subtab_labels_are_unique_bilingual_pure_and_ordered() {
    let zh: [SubtabEntry; 4] = subtab_labels(UiLocale::ZhCn);
    let en: [SubtabEntry; 4] = subtab_labels(UiLocale::EnUs);

    let zh_ids: Vec<&str> = zh.iter().map(|e| e.0).collect();
    let en_ids: Vec<&str> = en.iter().map(|e| e.0).collect();
    assert_eq!(zh_ids, EXPECTED_SUBTAB_IDS);
    assert_eq!(en_ids, EXPECTED_SUBTAB_IDS);

    for (loc, d_loc, entries) in [
        (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn, zh),
        (UiLocale::EnUs, niridesk_design::UiLocale::EnUs, en),
    ] {
        let mut seen_ids = HashSet::new();
        let mut seen_labels = HashSet::new();
        let mut seen_icons = HashSet::new();
        for (id, label, icon) in entries {
            assert!(seen_ids.insert(id), "{loc:?}: duplicate id {id}");
            assert!(seen_labels.insert(label), "{loc:?}: duplicate label {label}");
            assert!(seen_icons.insert(icon), "{loc:?}: duplicate icon {icon}");
            assert!(
                icon.ends_with("-symbolic"),
                "{loc:?}: icon {icon:?} missing -symbolic suffix"
            );
            assert_pure_copy(d_loc, label, 32, id);
        }
    }

    for i in 0..4 {
        assert_eq!(zh[i].0, en[i].0);
        assert_eq!(zh[i].2, en[i].2);
        assert_ne!(zh[i].1, en[i].1, "subtab {} not localized", zh[i].0);
    }
}

#[test]
fn fit_mode_labels_and_tooltips_are_pure_distinct_and_bounded() {
    for (loc, d_loc) in ALL_LOCALES {
        let mut labels = HashSet::new();
        let mut tips = HashSet::new();
        for mode in ALL_FIT_MODES {
            let lbl = fit_mode_label(mode, loc);
            let tip = fit_mode_tooltip(mode, loc);
            assert_pure_copy(d_loc, lbl, 24, "fit_mode_label");
            assert_pure_copy(d_loc, tip, 160, "fit_mode_tooltip");
            assert_ne!(lbl, tip, "{mode:?} {loc:?}: label == tooltip");
            assert!(labels.insert(lbl), "{loc:?}: duplicate fit label {lbl:?}");
            assert!(tips.insert(tip), "{loc:?}: duplicate fit tooltip {tip:?}");
        }
    }

    for mode in ALL_FIT_MODES {
        assert_ne!(
            fit_mode_label(mode, UiLocale::ZhCn),
            fit_mode_label(mode, UiLocale::EnUs)
        );
        assert_ne!(
            fit_mode_tooltip(mode, UiLocale::ZhCn),
            fit_mode_tooltip(mode, UiLocale::EnUs)
        );
    }
}

#[test]
fn wallpaperd_backend_badges_exhaustive_truth_table_and_i18n() {
    // Exhaustively test all 2^5 = 32 combinations of `WallpaperBackendsInstalled`.
    let mut ok_zh = None;
    let mut warn_zh = None;
    let mut ok_en = None;
    let mut warn_en = None;

    for mask in 0_u8..32_u8 {
        let backends = WallpaperBackendsInstalled {
            niridesk_wallpaperd: (mask & 0b0_0001) != 0,
            niridesk_capture: (mask & 0b0_0010) != 0,
            mpvpaper: (mask & 0b0_0100) != 0,
            linux_wallpaperengine: (mask & 0b0_1000) != 0,
            ffmpeg: (mask & 0b1_0000) != 0,
        };
        let expected_kind = if backends.niridesk_wallpaperd {
            BadgeKind::Ok
        } else {
            BadgeKind::Warn
        };

        for (loc, d_loc) in ALL_LOCALES {
            let (kind, text, tip) = format_wallpaper_backend_badge(backends, loc);
            assert_eq!(kind, expected_kind, "mask={mask:#07b} loc={loc:?}");
            assert_pure_copy(d_loc, text, 48, "backend badge text");
            assert_pure_copy(d_loc, tip, 160, "backend badge tip");
            assert!(
                !text.contains("paru")
                    && !tip.contains("paru")
                    && !text.contains("yay")
                    && !tip.contains("yay")
                    && !tip.contains("linux-wallpaperengine-git")
            );
            let slot = match (loc, expected_kind) {
                (UiLocale::ZhCn, BadgeKind::Ok) => &mut ok_zh,
                (UiLocale::ZhCn, BadgeKind::Warn) => &mut warn_zh,
                (UiLocale::EnUs, BadgeKind::Ok) => &mut ok_en,
                (UiLocale::EnUs, BadgeKind::Warn) => &mut warn_en,
                (_, BadgeKind::Neutral | BadgeKind::Err | BadgeKind::Accent) => unreachable!(),
            };
            if let Some(prev) = *slot {
                assert_eq!(prev, (text, tip), "unexpected copy drift for mask={mask}");
            } else {
                *slot = Some((text, tip));
            }
        }
    }

    assert_ne!(ok_zh, warn_zh);
    assert_ne!(ok_en, warn_en);
    assert_ne!(ok_zh, ok_en);
    assert_ne!(warn_zh, warn_en);
}

#[test]
fn grayscale_thumb_expansion_handles_channels_padding_and_exact_bounds() {
    let cases: [GrayscaleCase; 6] = [
        (
            "1ch 2x2 with non-zero stride padding and no tail pad",
            vec![10, 200, 0xAA, 0xBB, 50, 255],
            2,
            2,
            1,
            4,
            Some(vec![
                10, 10, 10, 255, 200, 200, 200, 255, 50, 50, 50, 255, 255, 255, 255, 255,
            ]),
        ),
        (
            "1ch 1x1 exact",
            vec![127],
            1,
            1,
            1,
            1,
            Some(vec![127, 127, 127, 255]),
        ),
        (
            "2ch 2x1 gray+alpha",
            vec![42, 128, 250, 0],
            2,
            1,
            2,
            4,
            Some(vec![42, 42, 42, 128, 250, 250, 250, 0]),
        ),
        (
            "2ch 1x2 with stride padding ignored",
            vec![11, 22, 0xFE, 0xFF, 33, 44],
            1,
            2,
            2,
            4,
            Some(vec![11, 11, 11, 22, 33, 33, 33, 44]),
        ),
        (
            "1ch 2x2 with extra trailing bytes ignored",
            vec![1, 2, 0, 0, 3, 4, 0xEE, 0xDD],
            2,
            2,
            1,
            4,
            Some(vec![
                1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255, 4, 4, 4, 255,
            ]),
        ),
        (
            "1ch 1x3 tall with tight stride",
            vec![0, 128, 255],
            1,
            3,
            1,
            1,
            Some(vec![
                0, 0, 0, 255, 128, 128, 128, 255, 255, 255, 255, 255,
            ]),
        ),
    ];

    for (label, raw, w, h, ch, stride, expected) in cases {
        assert_eq!(
            expand_grayscale_thumb_to_rgba(&raw, w, h, ch, stride),
            expected,
            "{label}"
        );
    }

    // One byte short of required (`4 * 1 + 2 = 6`) returns None.
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&[10, 20, 0, 0, 30], 2, 2, 1, 4),
        None
    );
}

#[test]
fn grayscale_thumb_expansion_rejects_invalid_dims_channels_and_overflows() {
    let buf = [1u8, 2, 3, 4];
    for ch in [0, 3, 4, 8, usize::MAX] {
        assert_eq!(expand_grayscale_thumb_to_rgba(&buf, 1, 1, ch, 4), None);
    }
    assert_eq!(expand_grayscale_thumb_to_rgba(&buf, 0, 1, 1, 1), None);
    assert_eq!(expand_grayscale_thumb_to_rgba(&buf, 1, 0, 1, 1), None);
    assert_eq!(expand_grayscale_thumb_to_rgba(&buf, 2, 1, 1, 1), None);
    assert_eq!(expand_grayscale_thumb_to_rgba(&buf, 2, 1, 2, 3), None);

    // Checked arithmetic overflow paths must return None cleanly.
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&buf, usize::MAX, 2, 2, usize::MAX),
        None
    );
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&buf, 2, 2, 1, usize::MAX),
        None
    );
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&buf, 1, usize::MAX, 1, 1),
        None
    );
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&buf, (usize::MAX / 4) + 1, 1, 1, usize::MAX),
        None
    );
}

#[test]
fn primary_output_resolution_handles_rotation_fallbacks_and_scale_bounds() {
    assert_eq!(resolve_primary_output_info(&[], Some("TEST-1")), None);

    // Rotation swaps physical mode dims only for 90/270 (case-insensitive, including flipped).
    for (transform, should_swap) in [
        ("normal", false),
        ("180", false),
        ("flipped", false),
        ("flipped-180", false),
        ("90", true),
        ("270", true),
        ("flipped-90", true),
        ("FLIPPED-270", true),
        ("Rotated90", true),
    ] {
        let out = mk_output(
            "TEST-1",
            &[(3840, 2160, 120_000)],
            Some(0),
            Some((1920, 1080, 1.5, transform)),
        );
        let expected = if should_swap {
            ("TEST-1", 2160, 3840, 1.5)
        } else {
            ("TEST-1", 3840, 2160, 1.5)
        };
        assert_eq!(
            resolve_primary_output_info(std::slice::from_ref(&out), Some("TEST-1")),
            Some(expected),
            "transform={transform}"
        );
    }

    // Invalid/non-finite/non-positive scale falls back to 1.0; positive finite values preserved.
    for (raw_scale, expected_scale) in [
        (0.5, 0.5),
        (1.0, 1.0),
        (1.25, 1.25),
        (2.0, 2.0),
        (0.0, 1.0),
        (-1.5, 1.0),
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (f64::NEG_INFINITY, 1.0),
    ] {
        let out = mk_output(
            "SC-1",
            &[(2560, 1440, 60_000)],
            Some(0),
            Some((2560, 1440, raw_scale, "normal")),
        );
        assert_eq!(
            resolve_primary_output_info(std::slice::from_ref(&out), Some("SC-1")),
            Some(("SC-1", 2560, 1440, expected_scale)),
            "scale={raw_scale}"
        );
    }

    // `current_mode` None / out-of-bounds / zero-dim falls back to unswapped logical dims.
    for (modes, idx) in [
        (&[(3840, 2160, 120_000)][..], None),
        (&[(3840, 2160, 120_000)][..], Some(5)),
        (&[(0, 2160, 60_000)][..], Some(0)),
        (&[(3840, 0, 60_000)][..], Some(0)),
    ] {
        let out = mk_output("FB-1", modes, idx, Some((1920, 1080, 1.25, "90")));
        assert_eq!(
            resolve_primary_output_info(std::slice::from_ref(&out), Some("FB-1")),
            Some(("FB-1", 1920, 1080, 1.25))
        );
    }

    // Both mode and logical invalid/zero -> None.
    let dead = mk_output("DEAD-1", &[(0, 0, 60_000)], Some(0), Some((0, 1080, 1.0, "normal")));
    assert_eq!(
        resolve_primary_output_info(std::slice::from_ref(&dead), Some("DEAD-1")),
        None
    );

    // Preferred match wins even when lacking logical metadata; missing preferred falls back to
    // first output with logical metadata.
    let no_log = mk_output("NO-LOG", &[(1280, 720, 60_000)], Some(0), None);
    let with_log = mk_output(
        "WITH-LOG",
        &[(2560, 1440, 144_000)],
        Some(0),
        Some((1280, 720, 2.0, "normal")),
    );
    let list = [no_log, with_log];
    assert_eq!(
        resolve_primary_output_info(&list, Some("NO-LOG")),
        Some(("NO-LOG", 1280, 720, 1.0))
    );
    assert_eq!(
        resolve_primary_output_info(&list, Some("ABSENT")),
        Some(("WITH-LOG", 2560, 1440, 2.0))
    );
}

#[test]
fn wallpapers_domain_sanitizer_strips_canonical_17_bidi_c0_c1_and_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing {ch:?}");
    }
    for safe in ['a', ' ', '\n', '\t', '…', '壁', '\u{061B}', '\u{200A}'] {
        assert!(!is_bidi_or_invisible_format(safe), "false pos {safe:?}");
    }

    let mut hostile = String::from("  \u{202E}Wall");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for code in (0x00_u32..=0x1F).chain(0x7F..=0x9F) {
        if let Some(c) = char::from_u32(code) {
            hostile.push(c);
        }
    }
    hostile.push_str("Next");
    for ws in NON_CONTROL_UNICODE_WHITESPACE {
        hostile.push(ws);
    }
    hostile.push_str("End  ");

    let cleaned = sanitize_single_line(&hostile, 160);
    assert!(!has_control_or_bidi(&cleaned), "dirty output: {cleaned:?}");
    assert!(!has_untrimmed_or_double_ws(&cleaned), "ws leak: {cleaned:?}");
    assert_eq!(cleaned, "Wall Next End");

    assert_eq!(sanitize_single_line("", 16), "");
    assert_eq!(sanitize_single_line("abc", 0), "");
    assert_eq!(sanitize_single_line_optional(" \u{200B}\x07\u{0085} ", 16), None);
    assert_eq!(sanitize_single_line("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_single_line("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_single_line("abc", 1), "…");
    assert_eq!(sanitize_single_line("a", 1), "a");
}
