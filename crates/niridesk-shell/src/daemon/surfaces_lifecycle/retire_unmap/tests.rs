//! Unit tests for pure Layer-Shell retirement, deferred unmap / unrealize gating, burst-window
//! tracking, `pending_unmaps` generation guards, and `KeyboardMode` release-before-grab ordering.
//!
//! Runs without requiring a Wayland display or GTK4 initialization.

use std::time::Duration;

use gtk4_layer_shell::KeyboardMode;

use super::policy::{
    BURST_UNMAP_RETRY_DELAY, BURST_UNREALIZE_RETRY_DELAY, DEFAULT_UNMAP_DELAY,
    FRAME_WAIT_RETRY_DELAY, FrameWaitDecision, MAX_BURST_UNMAP_RETRIES,
    MAX_BURST_UNREALIZE_RETRIES, MAX_FRAME_INCOMPLETE_RETRIES, MAX_FRAME_PREPARING_RETRIES,
    SURFACE_BURST_WINDOW, UnrealizeStepDecision, decide_frame_wait, decide_unrealize_step,
    is_pending_unmap_active, is_surface_burst_active, is_within_burst_window, next_surface_seq,
    partition_keyboard_mode_updates, should_clear_pending_seq, should_retry_burst_unmap,
};
use super::presentation::{keyboard_mode_flush_delay_ms, should_apply_retire_opacity};

type ModeUpdate<'a> = (&'a str, KeyboardMode);
type ModeOwnedUpdate = (String, KeyboardMode);
type FrameWaitCase = (bool, bool, bool, u8, FrameWaitDecision);
type UnrealizeCase = (bool, bool, u8, UnrealizeStepDecision);

/// Canonical 17 Bidi / zero-width / invisible formatting codepoints.
const BIDI_AND_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode whitespace characters.
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// Canonical 65 C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control characters.
const fn c0_del_c1_controls() -> [char; 65] {
    let mut out = ['\0'; 65];
    let mut i = 0;
    while i < 0x20 {
        out[i] = i as u8 as char;
        i += 1;
    }
    out[0x20] = '\x7F';
    let mut j = 0;
    while j < 0x20 {
        out[0x21 + j] = (0x80 + j as u8) as char;
        j += 1;
    }
    out
}

const _: () = {
    assert!(SURFACE_BURST_WINDOW.as_millis() == 240);
    assert!(DEFAULT_UNMAP_DELAY.as_millis() == 48);
    assert!(BURST_UNMAP_RETRY_DELAY.as_millis() == 96);
    assert!(FRAME_WAIT_RETRY_DELAY.as_millis() == 24);
    assert!(BURST_UNREALIZE_RETRY_DELAY.as_millis() == 200);
    assert!(MAX_BURST_UNMAP_RETRIES == 32);
    assert!(MAX_FRAME_PREPARING_RETRIES == 125);
    assert!(MAX_FRAME_INCOMPLETE_RETRIES == 44);
    assert!(MAX_BURST_UNREALIZE_RETRIES == 6);

    // Ordering and aggregate ceiling invariants.
    assert!(FRAME_WAIT_RETRY_DELAY.as_millis() < DEFAULT_UNMAP_DELAY.as_millis());
    assert!(DEFAULT_UNMAP_DELAY.as_millis() < BURST_UNMAP_RETRY_DELAY.as_millis());
    assert!(BURST_UNMAP_RETRY_DELAY.as_millis() < SURFACE_BURST_WINDOW.as_millis());
    assert!(BURST_UNMAP_RETRY_DELAY.as_millis() * (MAX_BURST_UNMAP_RETRIES as u128) == 3_072);
    assert!(FRAME_WAIT_RETRY_DELAY.as_millis() * (MAX_FRAME_PREPARING_RETRIES as u128) == 3_000);
    assert!(FRAME_WAIT_RETRY_DELAY.as_millis() * (MAX_FRAME_INCOMPLETE_RETRIES as u128) == 1_056);
    assert!(BURST_UNREALIZE_RETRY_DELAY.as_millis() * (MAX_BURST_UNREALIZE_RETRIES as u128) == 1_200);

    // Const-fn boundary proofs.
    assert!(next_surface_seq(None) == 1);
    assert!(next_surface_seq(Some(0)) == 1);
    assert!(next_surface_seq(Some(u64::MAX)) == 0);
    assert!(should_retry_burst_unmap(true, MAX_BURST_UNMAP_RETRIES - 1));
    assert!(!should_retry_burst_unmap(true, MAX_BURST_UNMAP_RETRIES));
    assert!(!should_retry_burst_unmap(false, 0));
    assert!(keyboard_mode_flush_delay_ms(None) == 0);
    assert!(keyboard_mode_flush_delay_ms(Some(Duration::ZERO)) == 16);
    assert!(should_apply_retire_opacity(false, true, true, false, false));
    assert!(!should_apply_retire_opacity(true, true, true, false, false));
    assert!(!should_apply_retire_opacity(false, false, true, false, false));
    assert!(!should_apply_retire_opacity(false, true, false, false, false));
    assert!(!should_apply_retire_opacity(false, true, true, true, false));
    assert!(!should_apply_retire_opacity(false, true, true, false, true));
};

#[test]
fn next_surface_seq_increments_and_wraps_cleanly() {
    for (input, expected) in [
        (None, 1),
        (Some(0), 1),
        (Some(1), 2),
        (Some(41), 42),
        (Some(u64::MAX - 1), u64::MAX),
        (Some(u64::MAX), 0),
    ] {
        assert_eq!(next_surface_seq(input), expected, "input={input:?}");
    }

    // Two-step wrap from `u64::MAX -> 0 -> 1`.
    let s0 = next_surface_seq(Some(u64::MAX));
    assert_eq!(s0, 0);
    assert_eq!(next_surface_seq(Some(s0)), 1);
}

#[test]
fn pending_unmap_guards_require_closed_matching_generation() {
    let seqs = [None, Some(0), Some(3), Some(4), Some(u64::MAX)];
    for scheduled in seqs {
        for current in seqs {
            for is_open in [false, true] {
                let expected = matches!((scheduled, current, is_open), (Some(a), Some(b), false) if a == b);
                assert_eq!(
                    is_pending_unmap_active(scheduled, current, is_open),
                    expected,
                    "scheduled={scheduled:?} current={current:?} is_open={is_open}"
                );
            }
        }
    }

    for target in [0u64, 1, 7, u64::MAX] {
        for stored in seqs.into_iter().chain([Some(target)]) {
            assert_eq!(
                should_clear_pending_seq(stored, target),
                stored == Some(target),
                "stored={stored:?} target={target}"
            );
        }
    }
}

#[test]
fn burst_window_and_unmap_retry_ceiling_match_contract() {
    let boundary_cases = [
        (None, false),
        (Some(Duration::ZERO), true),
        (Some(Duration::from_nanos(1)), true),
        (Some(Duration::from_millis(10)), true),
        (Some(Duration::from_nanos(239_999_999)), true),
        (Some(SURFACE_BURST_WINDOW), false),
        (Some(Duration::from_nanos(240_000_001)), false),
        (Some(Duration::from_millis(500)), false),
        (Some(Duration::MAX), false),
    ];
    for (elapsed, within) in boundary_cases {
        assert_eq!(
            is_within_burst_window(elapsed),
            within,
            "within elapsed={elapsed:?}"
        );
        assert!(
            !is_surface_burst_active(false, elapsed),
            "flag=false elapsed={elapsed:?}"
        );
        assert_eq!(
            is_surface_burst_active(true, elapsed),
            within,
            "flag=true elapsed={elapsed:?}"
        );
    }

    for retry in 0..=u8::MAX {
        assert!(!should_retry_burst_unmap(false, retry), "retry={retry}");
        assert_eq!(
            should_retry_burst_unmap(true, retry),
            retry < MAX_BURST_UNMAP_RETRIES,
            "retry={retry}"
        );
    }
}

#[test]
fn frame_wait_decision_matrix_respects_mapped_preparing_and_incomplete_ceilings() {
    let explicit_cases: [FrameWaitCase; 9] = [
        (
            false,
            true,
            true,
            0,
            FrameWaitDecision::UnmapNow {
                forced_preparing_ceiling: false,
            },
        ),
        (
            false,
            true,
            false,
            u8::MAX,
            FrameWaitDecision::UnmapNow {
                forced_preparing_ceiling: false,
            },
        ),
        (true, true, false, 0, FrameWaitDecision::Retry),
        (
            true,
            true,
            true,
            MAX_FRAME_PREPARING_RETRIES - 1,
            FrameWaitDecision::Retry,
        ),
        (
            true,
            true,
            true,
            MAX_FRAME_PREPARING_RETRIES,
            FrameWaitDecision::UnmapNow {
                forced_preparing_ceiling: true,
            },
        ),
        (true, false, true, 0, FrameWaitDecision::Retry),
        (
            true,
            false,
            true,
            MAX_FRAME_INCOMPLETE_RETRIES - 1,
            FrameWaitDecision::Retry,
        ),
        (
            true,
            false,
            true,
            MAX_FRAME_INCOMPLETE_RETRIES,
            FrameWaitDecision::UnmapNow {
                forced_preparing_ceiling: false,
            },
        ),
        (
            true,
            false,
            false,
            0,
            FrameWaitDecision::UnmapNow {
                forced_preparing_ceiling: false,
            },
        ),
    ];
    for (is_mapped, preparing, incomplete, retries, expected) in explicit_cases {
        assert_eq!(
            decide_frame_wait(is_mapped, preparing, incomplete, retries),
            expected
        );
    }

    // Exhaustive truth-table sweep across critical retry thresholds.
    let retry_samples = [
        0u8,
        1,
        MAX_FRAME_INCOMPLETE_RETRIES - 1,
        MAX_FRAME_INCOMPLETE_RETRIES,
        MAX_FRAME_INCOMPLETE_RETRIES + 1,
        MAX_FRAME_PREPARING_RETRIES - 1,
        MAX_FRAME_PREPARING_RETRIES,
        MAX_FRAME_PREPARING_RETRIES + 1,
        u8::MAX,
    ];
    for is_mapped in [false, true] {
        for preparing in [false, true] {
            for incomplete in [false, true] {
                for retries in retry_samples {
                    let expected = if !is_mapped {
                        FrameWaitDecision::UnmapNow {
                            forced_preparing_ceiling: false,
                        }
                    } else if preparing {
                        if retries < MAX_FRAME_PREPARING_RETRIES {
                            FrameWaitDecision::Retry
                        } else {
                            FrameWaitDecision::UnmapNow {
                                forced_preparing_ceiling: true,
                            }
                        }
                    } else if incomplete && retries < MAX_FRAME_INCOMPLETE_RETRIES {
                        FrameWaitDecision::Retry
                    } else {
                        FrameWaitDecision::UnmapNow {
                            forced_preparing_ceiling: false,
                        }
                    };
                    assert_eq!(
                        decide_frame_wait(is_mapped, preparing, incomplete, retries),
                        expected,
                        "mapped={is_mapped} prep={preparing} inc={incomplete} retries={retries}"
                    );
                }
            }
        }
    }
}

#[test]
fn unrealize_decision_skips_when_ineligible_and_caps_burst_retries() {
    let cases: [UnrealizeCase; 6] = [
        (false, true, 0, UnrealizeStepDecision::Skip),
        (
            false,
            false,
            MAX_BURST_UNREALIZE_RETRIES,
            UnrealizeStepDecision::Skip,
        ),
        (true, true, 0, UnrealizeStepDecision::RetryBurst),
        (
            true,
            true,
            MAX_BURST_UNREALIZE_RETRIES - 1,
            UnrealizeStepDecision::RetryBurst,
        ),
        (
            true,
            true,
            MAX_BURST_UNREALIZE_RETRIES,
            UnrealizeStepDecision::UnrealizeNow,
        ),
        (true, false, 0, UnrealizeStepDecision::UnrealizeNow),
    ];
    for (eligible, burst, retries, expected) in cases {
        assert_eq!(decide_unrealize_step(eligible, burst, retries), expected);
    }

    for eligible in [false, true] {
        for burst in [false, true] {
            for retries in [
                0u8,
                1,
                MAX_BURST_UNREALIZE_RETRIES - 1,
                MAX_BURST_UNREALIZE_RETRIES,
                MAX_BURST_UNREALIZE_RETRIES + 1,
                u8::MAX,
            ] {
                let expected = if !eligible {
                    UnrealizeStepDecision::Skip
                } else if burst && retries < MAX_BURST_UNREALIZE_RETRIES {
                    UnrealizeStepDecision::RetryBurst
                } else {
                    UnrealizeStepDecision::UnrealizeNow
                };
                assert_eq!(decide_unrealize_step(eligible, burst, retries), expected);
            }
        }
    }
}

#[test]
fn keyboard_mode_partition_releases_before_grabs_preserving_relative_order() {
    let empty: [ModeUpdate<'_>; 0] = [];
    assert!(partition_keyboard_mode_updates(empty).is_empty());

    let releases_only: [ModeUpdate<'_>; 2] = [
        ("a", KeyboardMode::None),
        ("b", KeyboardMode::None),
    ];
    assert_eq!(partition_keyboard_mode_updates(releases_only), releases_only);

    let grabs_only: [ModeUpdate<'_>; 3] = [
        ("power", KeyboardMode::Exclusive),
        ("omniray", KeyboardMode::OnDemand),
        ("polkit", KeyboardMode::Exclusive),
    ];
    assert_eq!(partition_keyboard_mode_updates(grabs_only), grabs_only);

    let input: [ModeUpdate<'_>; 6] = [
        ("power", KeyboardMode::Exclusive),
        ("deck", KeyboardMode::None),
        ("omniray", KeyboardMode::OnDemand),
        ("ai", KeyboardMode::None),
        ("polkit", KeyboardMode::Exclusive),
        ("deck", KeyboardMode::OnDemand),
    ];
    let ordered = partition_keyboard_mode_updates(input);
    assert_eq!(
        ordered,
        vec![
            ("deck", KeyboardMode::None),
            ("ai", KeyboardMode::None),
            ("power", KeyboardMode::Exclusive),
            ("omniray", KeyboardMode::OnDemand),
            ("polkit", KeyboardMode::Exclusive),
            ("deck", KeyboardMode::OnDemand),
        ]
    );

    // Partitioning must pass arbitrary target strings (all 17 Bidi, 18 non-control non-ASCII WS,
    // and 65 C0/DEL/C1 controls) intact without altering byte content or relative order.
    let mut exotic: Vec<ModeOwnedUpdate> = Vec::new();
    for (idx, ch) in BIDI_AND_INVISIBLE
        .into_iter()
        .chain(NON_CONTROL_UNICODE_WS_18)
        .chain(c0_del_c1_controls())
        .enumerate()
    {
        let mode = match idx % 3 {
            0 => KeyboardMode::Exclusive,
            1 => KeyboardMode::None,
            _ => KeyboardMode::OnDemand,
        };
        exotic.push((format!("surf-{idx}-{ch}"), mode));
    }
    let expected_releases: Vec<ModeOwnedUpdate> = exotic
        .iter()
        .filter(|(_, m)| *m == KeyboardMode::None)
        .cloned()
        .collect();
    let expected_grabs: Vec<ModeOwnedUpdate> = exotic
        .iter()
        .filter(|(_, m)| *m != KeyboardMode::None)
        .cloned()
        .collect();
    let partitioned = partition_keyboard_mode_updates(exotic);
    assert_eq!(partitioned.len(), expected_releases.len() + expected_grabs.len());
    assert_eq!(&partitioned[..expected_releases.len()], expected_releases.as_slice());
    assert_eq!(&partitioned[expected_releases.len()..], expected_grabs.as_slice());

    // NOTE: `partition_keyboard_mode_updates` assumes deduplicated map entries from
    // `HashMap::drain()`. If called on a raw sequence with duplicate keys where a grab precedes
    // a later release (`[("dup", Exclusive), ("dup", None)]`), moving `None` ahead of
    // `Exclusive` leaves the duplicate target ending in `Exclusive`.
    let dup_input: [ModeUpdate<'_>; 2] = [
        ("dup", KeyboardMode::Exclusive),
        ("dup", KeyboardMode::None),
    ];
    let dup_out = partition_keyboard_mode_updates(dup_input);
    assert_eq!(
        dup_out,
        vec![
            ("dup", KeyboardMode::None),
            ("dup", KeyboardMode::Exclusive),
        ]
    );
}

#[test]
fn canonical_unicode_character_tables_are_disjoint_and_complete() {
    let mut bidi_sorted = BIDI_AND_INVISIBLE;
    bidi_sorted.sort_unstable();
    for pair in bidi_sorted.windows(2) {
        assert_ne!(pair[0], pair[1], "duplicate bidi char {:?}", pair[0]);
    }
    for ch in BIDI_AND_INVISIBLE {
        assert!(!ch.is_ascii() && !ch.is_control(), "bad bidi char {ch:?}");
    }

    let mut ws_sorted = NON_CONTROL_UNICODE_WS_18;
    ws_sorted.sort_unstable();
    for pair in ws_sorted.windows(2) {
        assert_ne!(pair[0], pair[1], "duplicate ws char {:?}", pair[0]);
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            !ch.is_ascii() && ch.is_whitespace() && !ch.is_control(),
            "bad unicode ws char {ch:?}"
        );
    }

    let controls = c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        assert!(ch.is_control(), "expected control char {ch:?}");
        assert!(!BIDI_AND_INVISIBLE.contains(&ch));
        assert!(!NON_CONTROL_UNICODE_WS_18.contains(&ch));
    }
}

#[test]
fn retire_opacity_and_keyboard_flush_delay_cover_full_truth_table() {
    for preserve_opacity in [false, true] {
        for is_visible in [false, true] {
            for is_mapped in [false, true] {
                for burst_active in [false, true] {
                    for has_incomplete_frame in [false, true] {
                        let expected = !preserve_opacity
                            && is_visible
                            && is_mapped
                            && !burst_active
                            && !has_incomplete_frame;
                        assert_eq!(
                            should_apply_retire_opacity(
                                preserve_opacity,
                                is_visible,
                                is_mapped,
                                burst_active,
                                has_incomplete_frame,
                            ),
                            expected,
                            "preserve={preserve_opacity} vis={is_visible} map={is_mapped} \
                             burst={burst_active} inc={has_incomplete_frame}"
                        );
                    }
                }
            }
        }
    }

    for elapsed in [1_u64, 8, 14, 15, 16, 17, 50, 239, 240, u64::MAX] {
        assert_eq!(
            keyboard_mode_flush_delay_ms(Some(Duration::from_millis(elapsed))),
            16_u64.saturating_sub(elapsed),
        );
    }
    assert_eq!(keyboard_mode_flush_delay_ms(None), 0);
    assert_eq!(keyboard_mode_flush_delay_ms(Some(Duration::ZERO)), 16);
}

#[test]
fn timing_constants_preserve_deferred_unmap_contract() {
    assert_eq!(SURFACE_BURST_WINDOW, Duration::from_millis(240));
    assert_eq!(DEFAULT_UNMAP_DELAY, Duration::from_millis(48));
    assert_eq!(BURST_UNMAP_RETRY_DELAY, Duration::from_millis(96));
    assert_eq!(FRAME_WAIT_RETRY_DELAY, Duration::from_millis(24));
    assert_eq!(BURST_UNREALIZE_RETRY_DELAY, Duration::from_millis(200));
    assert_eq!(MAX_BURST_UNMAP_RETRIES, 32);
    assert_eq!(MAX_FRAME_PREPARING_RETRIES, 125);
    assert_eq!(MAX_FRAME_INCOMPLETE_RETRIES, 44);
    assert_eq!(MAX_BURST_UNREALIZE_RETRIES, 6);
}
