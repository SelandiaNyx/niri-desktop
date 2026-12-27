//! Focused pure-Rust unit tests for Stage 2 helpers, invariants, keymaps, and parsers.
//!
//! Runs completely offline with zero live daemon, env mutation, or Wayland compositor dependencies.

use std::collections::BTreeSet;
use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{DaemonRequest, MonkeyAction, OsdPayload, ShellSurface, StudioTab, UiLocale};

use crate::wayland_input::{
    EVDEV_KEY_A, EVDEV_KEY_BACKSPACE, EVDEV_KEY_D, EVDEV_KEY_DOWN, EVDEV_KEY_ENTER, EVDEV_KEY_ESC,
    EVDEV_KEY_L, EVDEV_KEY_LEFT, EVDEV_KEY_RIGHT, EVDEV_KEY_SPACE, EVDEV_KEY_TAB, EVDEV_KEY_UP,
    gdk_keyval_to_evdev,
};

use super::super::types::MonkeyRng;
use super::geometry_fuzz::{
    KEYVALS, MODIFIERS_POOL, SCROLL_POOL, build_fuzz_action, geometry_probe_surfaces,
};
use super::osd_focus::{
    build_osd_request, check_osd_focus_invariants, parse_focused_window_id,
    query_niri_focused_window_at,
};

type KeyvalMapCase = (u32, u32);
type FocusInvariantCase<'a> = (
    usize,
    Option<&'a str>,
    Option<&'a str>,
    Option<Option<u64>>,
    Option<Option<u64>>,
    &'a [&'a str],
);
type FocusedWindowJsonCase<'a> = (&'a str, Option<Option<u64>>);

/// Exact canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Non-control Unicode whitespace scalars (`!ch.is_control() && ch.is_whitespace()`).
const UNICODE_WHITESPACE: [char; 19] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn stage2_pool_constants_geometry_surfaces_and_keyval_evdev_mappings() {
    const {
        assert!(KEYVALS.len() == 16);
        assert!(MODIFIERS_POOL.len() == 6);
        assert!(SCROLL_POOL.len() == 6);
        assert!(MODIFIERS_POOL[0] == 0);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(UNICODE_WHITESPACE.len() == 19);
        assert!(gdk_keyval_to_evdev(0xff1b) == EVDEV_KEY_ESC);
        assert!(gdk_keyval_to_evdev(0xff0d) == EVDEV_KEY_ENTER);
        assert!(gdk_keyval_to_evdev(0xff09) == EVDEV_KEY_TAB);
        assert!(gdk_keyval_to_evdev(0xff08) == EVDEV_KEY_BACKSPACE);
    }

    let namespaces: Vec<&str> = geometry_probe_surfaces()
        .iter()
        .map(ShellSurface::namespace)
        .collect();
    assert_eq!(
        namespaces,
        vec![
            "niridesk-deck",
            "niridesk-omniray",
            "niridesk-ai",
            "niridesk-studio",
            "niridesk-notifications",
        ]
    );
    assert_eq!(
        namespaces.iter().copied().collect::<BTreeSet<_>>().len(),
        namespaces.len()
    );
    assert_eq!(
        KEYVALS.iter().copied().collect::<BTreeSet<_>>().len(),
        KEYVALS.len()
    );
    assert_eq!(
        MODIFIERS_POOL
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len(),
        MODIFIERS_POOL.len()
    );
    for scroll in SCROLL_POOL.into_iter().flatten() {
        assert!(scroll.is_finite(), "non-finite scroll delta: {scroll}");
    }

    // NOTE: `gdk_keyval_to_evdev` has no explicit entries for `ISO_Left_Tab` (`0xfe20`) or the
    // `0xfe20` (`ISO_Left_Tab`) maps to `EVDEV_KEY_TAB`; the two CJK keyvals (`'夜'` `0x591c`,
    // `'序'` `0x5e8f`) have no US-QWERTY evdev keycode and fall back to `EVDEV_KEY_A`.
    let expected_maps: [KeyvalMapCase; 16] = [
        (0xff1b, EVDEV_KEY_ESC),
        (0xff0d, EVDEV_KEY_ENTER),
        (0xff09, EVDEV_KEY_TAB),
        (0xfe20, EVDEV_KEY_TAB),
        (0xff08, EVDEV_KEY_BACKSPACE),
        (0xff51, EVDEV_KEY_LEFT),
        (0xff52, EVDEV_KEY_UP),
        (0xff53, EVDEV_KEY_RIGHT),
        (0xff54, EVDEV_KEY_DOWN),
        (0x0020, EVDEV_KEY_SPACE),
        (0x0061, EVDEV_KEY_A),
        (0x0064, EVDEV_KEY_D),
        (0x006c, EVDEV_KEY_L),
        (0x0031, 2), // EVDEV KEY_1
        (0x591c, EVDEV_KEY_A),
        (0x5e8f, EVDEV_KEY_A),
    ];
    for (idx, (keyval, expected_evdev)) in expected_maps.into_iter().enumerate() {
        assert_eq!(KEYVALS[idx], keyval);
        assert_eq!(
            gdk_keyval_to_evdev(keyval),
            expected_evdev,
            "keyval 0x{keyval:04x}"
        );
    }
}

#[test]
fn fuzz_action_generation_is_deterministic_bounded_and_covers_all_pools() {
    let mut rng_a = MonkeyRng::new(0x5A17_BEEF);
    let mut rng_b = MonkeyRng::new(0x5A17_BEEF);
    let mut rng_diff = MonkeyRng::new(0xDEAD_C0DE);
    let seq_a: Vec<String> = (0..30)
        .map(|s| format!("{:?}", build_fuzz_action(s, &mut rng_a)))
        .collect();
    let seq_b: Vec<String> = (0..30)
        .map(|s| format!("{:?}", build_fuzz_action(s, &mut rng_b)))
        .collect();
    let seq_diff: Vec<String> = (0..30)
        .map(|s| format!("{:?}", build_fuzz_action(s, &mut rng_diff)))
        .collect();
    assert_eq!(seq_a, seq_b);
    assert_ne!(seq_a, seq_diff);

    let mut rng = MonkeyRng::new(0x5A17_BEEF);
    let (mut saw_key, mut saw_pointer, mut saw_toggle) = (0_usize, 0_usize, 0_usize);
    let mut saw_keyvals = BTreeSet::new();
    let mut saw_mods = BTreeSet::new();
    let mut saw_buttons = BTreeSet::new();
    let mut saw_scrolls = BTreeSet::new();
    let mut saw_surfaces = BTreeSet::new();
    let mut saw_namespaces = BTreeSet::new();
    let mut saw_tabs = BTreeSet::new();

    for step in 0..900 {
        match build_fuzz_action(step, &mut rng) {
            MonkeyAction::SyntheticKey {
                surface,
                keyval,
                modifiers,
            } => {
                assert_eq!(step % 3, 0);
                assert!(KEYVALS.contains(&keyval));
                assert!(MODIFIERS_POOL.contains(&modifiers));
                saw_keyvals.insert(keyval);
                saw_mods.insert(modifiers);
                record_surface(&surface, &mut saw_surfaces, &mut saw_namespaces, &mut saw_tabs);
                saw_key += 1;
            }
            MonkeyAction::SyntheticPointer {
                surface,
                x,
                y,
                button,
                scroll_dy,
            } => {
                assert_eq!(step % 3, 1);
                assert!(x.is_finite() && (-16.0..=1280.0).contains(&x));
                assert!(y.is_finite() && (-16.0..=900.0).contains(&y));
                assert!(matches!(button, None | Some(1) | Some(2) | Some(3)));
                assert!(SCROLL_POOL.contains(&scroll_dy));
                saw_buttons.insert(button);
                saw_scrolls.insert(scroll_dy.map(f64::to_bits));
                record_surface(&surface, &mut saw_surfaces, &mut saw_namespaces, &mut saw_tabs);
                saw_pointer += 1;
            }
            MonkeyAction::RapidSurfaceToggle {
                surface,
                iterations,
            } => {
                assert_eq!(step % 3, 2);
                assert!((4..=20).contains(&iterations));
                record_surface(&surface, &mut saw_surfaces, &mut saw_namespaces, &mut saw_tabs);
                saw_toggle += 1;
            }
            other => panic!("unexpected fuzz action variant: {other:?}"),
        }
    }

    assert_eq!((saw_key, saw_pointer, saw_toggle), (300, 300, 300));
    assert_eq!(saw_keyvals.len(), KEYVALS.len());
    assert_eq!(saw_mods.len(), MODIFIERS_POOL.len());
    assert_eq!(saw_buttons.len(), 4);
    assert_eq!(saw_scrolls.len(), SCROLL_POOL.len());
    // 7 `ShellSurface` variants map onto 6 distinct namespaces (`Launcher` & `Clipboard` share
    // `"niridesk-omniray"`).
    assert_eq!(saw_surfaces.len(), 7);
    assert_eq!(saw_namespaces.len(), 6);
    assert_eq!(saw_tabs.len(), StudioTab::ALL.len());

    // Extreme `step` values near `usize::MAX` dispatch strictly by `step % 3`.
    let mut edge_rng = MonkeyRng::new(1);
    for step in [usize::MAX - 2, usize::MAX - 1, usize::MAX] {
        let act = build_fuzz_action(step, &mut edge_rng);
        match (step % 3, act) {
            (0, MonkeyAction::SyntheticKey { .. })
            | (1, MonkeyAction::SyntheticPointer { .. })
            | (2, MonkeyAction::RapidSurfaceToggle { .. }) => {}
            (rem, other) => panic!("step={step} (mod 3={rem}) produced {other:?}"),
        }
    }
}

fn record_surface(
    surface: &ShellSurface,
    saw_surfaces: &mut BTreeSet<&'static str>,
    saw_namespaces: &mut BTreeSet<&'static str>,
    saw_tabs: &mut BTreeSet<String>,
) {
    let kind = match surface {
        ShellSurface::Launcher => "Launcher",
        ShellSurface::Clipboard => "Clipboard",
        ShellSurface::QuickDeck => "QuickDeck",
        ShellSurface::AiDrawer => "AiDrawer",
        ShellSurface::Studio(tab) => {
            if let Some(t) = tab {
                saw_tabs.insert(format!("{t:?}"));
            }
            "Studio"
        }
        ShellSurface::Notifications => "Notifications",
        ShellSurface::PowerMenu => "PowerMenu",
        _ => "Other",
    };
    saw_surfaces.insert(kind);
    saw_namespaces.insert(surface.namespace());
}

#[test]
fn osd_request_rotation_covers_bounds_locales_and_single_language_copy() {
    // NOTE: `Brightness` uses `idx = 5k + 1`, so `(((idx % 20) * 5) + 1) = (25k + 5) % 100 + 1`
    // only cycles through `{6, 31, 56, 81}` (4 levels total, never reaching 100).
    let mut saw_brightness = BTreeSet::new();
    let mut saw_mic_true = false;
    let mut saw_mic_false = false;
    for loc in UiLocale::ALL {
        for idx in 0..105 {
            match (idx % 5, build_osd_request(idx, loc)) {
                (
                    0,
                    DaemonRequest::Osd(OsdPayload::Volume {
                        percent,
                        muted,
                        device_label,
                    }),
                ) => {
                    assert!(percent <= 100);
                    assert_eq!(percent, ((idx as u16 * 3) % 101));
                    assert!(!muted);
                    assert_eq!(device_label.as_deref(), Some("PipeWire"));
                }
                (
                    1,
                    DaemonRequest::Osd(OsdPayload::Brightness {
                        percent,
                        output_name,
                    }),
                ) => {
                    assert!((1..=100).contains(&percent));
                    assert_eq!(percent % 5, 1);
                    saw_brightness.insert(percent);
                    assert_eq!(output_name.as_deref(), Some("OUTPUT-1"));
                }
                (2, DaemonRequest::Osd(OsdPayload::MicMute { muted })) => {
                    assert_eq!(muted, idx.is_multiple_of(2));
                    if muted {
                        saw_mic_true = true;
                    } else {
                        saw_mic_false = true;
                    }
                }
                (
                    3,
                    DaemonRequest::Osd(OsdPayload::Custom {
                        icon,
                        label,
                        progress,
                    }),
                ) => {
                    assert_eq!(icon, "color-swatch:#39C5BB");
                    assert_eq!(progress, Some(0.5));
                    validate_single_language_copy(loc, &label).unwrap();
                    let expected = match loc {
                        UiLocale::ZhCn => "已复制 #39C5BB",
                        UiLocale::EnUs => "Copied #39C5BB",
                    };
                    assert_eq!(label, expected);
                }
                (
                    4,
                    DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood {
                        count,
                        urgency,
                    }),
                ) => {
                    assert_eq!((count, urgency), (1, 1));
                }
                (slot, req) => panic!("slot {slot} mismatch for idx={idx}: {req:?}"),
            }
        }
    }
    assert!(saw_mic_true && saw_mic_false);
    assert_eq!(
        saw_brightness,
        BTreeSet::from([6_u8, 31, 56, 81])
    );

    // High-index overflow regressions (`u16` multiplication boundary at `idx >= 21_846`,
    // truncation boundary at `idx >= 65_536`, and `usize::MAX` boundary).
    let vol_max_aligned = usize::MAX - (usize::MAX % 5);
    for idx in [21_845_usize, 21_850, 65_535, 65_540, 100_000, vol_max_aligned] {
        match build_osd_request(idx, UiLocale::EnUs) {
            DaemonRequest::Osd(OsdPayload::Volume { percent, .. }) => {
                let expected = (((idx % 101) * 3) % 101) as u16;
                assert!(percent <= 100);
                assert_eq!(percent, expected, "volume mismatch at idx={idx}");
            }
            other => panic!("expected Volume for idx={idx}, got {other:?}"),
        }
    }
    let bright_max_aligned = usize::MAX - ((usize::MAX - 1) % 5);
    for idx in [21_846_usize, 65_536, 100_001, bright_max_aligned] {
        match build_osd_request(idx, UiLocale::EnUs) {
            DaemonRequest::Osd(OsdPayload::Brightness { percent, .. }) => {
                let expected = (((idx % 20) * 5) + 1) as u8;
                assert!((1..=100).contains(&percent));
                assert_eq!(percent, expected, "brightness mismatch at idx={idx}");
            }
            other => panic!("expected Brightness for idx={idx}, got {other:?}"),
        }
    }
}

#[test]
fn osd_focus_invariants_matrix_handles_steals_niri_focus_and_hostile_ids() {
    let cases: &[FocusInvariantCase<'_>] = &[
        (0, None, None, None, None, &[]),
        (9, Some("foot"), Some("foot"), Some(Some(7)), Some(Some(7)), &[]),
        (
            10,
            None,
            Some("foot"),
            None,
            None,
            &["altered focused_app_id"],
        ),
        (
            11,
            Some("foot"),
            None,
            None,
            None,
            &["altered focused_app_id"],
        ),
        (
            12,
            Some("niridesk-osd"),
            Some("niridesk-osd"),
            Some(Some(7)),
            Some(Some(7)),
            &["CRITICAL FOCUS STEAL", "#12"],
        ),
        (
            13,
            Some("niridesk-toast"),
            Some("niridesk-toast"),
            Some(None),
            Some(None),
            &["CRITICAL FOCUS STEAL", "#13"],
        ),
        (
            19,
            Some("foot"),
            Some("my-niridesk-osd-overlay"),
            Some(Some(7)),
            Some(Some(7)),
            &["CRITICAL FOCUS STEAL", "altered focused_app_id"],
        ),
        (
            29,
            Some("foot"),
            Some("niridesk-toast-v2"),
            Some(Some(7)),
            Some(Some(9)),
            &[
                "CRITICAL FOCUS STEAL",
                "altered focused_app_id",
                "changed from Some(7) to Some(9)",
                "#29",
            ],
        ),
        (30, Some("foot"), Some("foot"), None, Some(Some(7)), &[]),
        (31, Some("foot"), Some("foot"), Some(Some(7)), None, &[]),
        (32, Some("foot"), Some("foot"), Some(None), Some(None), &[]),
        (
            33,
            Some("foot"),
            Some("foot"),
            Some(None),
            Some(Some(7)),
            &["changed from None to Some(7)"],
        ),
        (
            34,
            Some("foot"),
            Some("foot"),
            Some(Some(7)),
            Some(None),
            &["changed from Some(7) to None"],
        ),
        // Case-insensitive focus-steal detection catches uppercase/mixed-case OSD & Toast app IDs.
        (
            35,
            Some("foot"),
            Some("NIRIDESK-OSD"),
            None,
            None,
            &["CRITICAL FOCUS STEAL", "NIRIDESK-OSD", "altered focused_app_id", "#35"],
        ),
        (
            36,
            Some("foot"),
            Some("NiriDesk-Toast-Banner"),
            None,
            None,
            &["CRITICAL FOCUS STEAL", "NiriDesk-Toast-Banner", "altered focused_app_id", "#36"],
        ),
    ];

    for &(idx, base, after, base_win, after_win, expected_needles) in cases {
        let mut failures = Vec::new();
        let base_owned = base.map(ToString::to_string);
        let after_owned = after.map(ToString::to_string);
        check_osd_focus_invariants(idx, &base_owned, &after_owned, base_win, after_win, &mut failures);
        if expected_needles.is_empty() {
            assert!(failures.is_empty(), "case #{idx} unexpected {failures:?}");
        } else {
            let joined = failures.join("\n");
            for needle in expected_needles {
                assert!(
                    joined.contains(needle),
                    "case #{idx} missing {needle:?} in {joined:?}"
                );
            }
        }
    }

    // Existing failure entries are preserved (append-only).
    let mut pre = vec!["prior".to_string()];
    check_osd_focus_invariants(
        40,
        &Some("foot".to_string()),
        &Some("foot".to_string()),
        Some(Some(1)),
        Some(Some(1)),
        &mut pre,
    );
    assert_eq!(pre, vec!["prior".to_string()]);

    // Hostile Bidi/control/whitespace payloads around OSD/toast names still trigger steal detection.
    let mut hostile = String::from("\u{202E}\x1b[31m");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(all_65_controls());
    hostile.extend(UNICODE_WHITESPACE);
    hostile.push_str("niridesk-osd\u{2069}");
    let mut hostile_failures = Vec::new();
    check_osd_focus_invariants(
        41,
        &Some("foot".to_string()),
        &Some(hostile),
        None,
        None,
        &mut hostile_failures,
    );
    assert_eq!(hostile_failures.len(), 2);
    assert!(hostile_failures[0].contains("CRITICAL FOCUS STEAL"));
    assert!(hostile_failures[1].contains("altered focused_app_id"));
}

#[test]
fn parse_focused_window_id_matrix_handles_utf8_controls_bidi_and_malformed_json() {
    let u64_max_line = format!(r#"{{"Ok":{{"FocusedWindow":{{"id":{}}}}}}}"#, u64::MAX);
    let u64_over_line = r#"{"Ok":{"FocusedWindow":{"id":18446744073709551616}}}"#;
    let deeply_nested = "[".repeat(256);

    let cases: &[FocusedWindowJsonCase<'_>] = &[
        (r#"{"Ok":{"FocusedWindow":null}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":0}}}"#, Some(Some(0))),
        (r#"{"Ok":{"FocusedWindow":{"id":1}}}"#, Some(Some(1))),
        (
            r#"  {"Ok":{"FocusedWindow":{"id":42,"title":"终端 🦀"}}}  \r\n"#,
            None, // literal `\r\n` text is invalid trailing garbage
        ),
        (
            "  {\"Ok\":{\"FocusedWindow\":{\"id\":42,\"title\":\"终端 🦀\"}}}  \r\n",
            Some(Some(42)),
        ),
        (u64_max_line.as_str(), Some(Some(u64::MAX))),
        (
            r#"{"Ok":{"FocusedWindow":{"title":"missing-id"}}}"#,
            Some(None),
        ),
        (r#"{"Ok":{"FocusedWindow":{"id":null}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":-1}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":"42"}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":42.5}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":true}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":[]}}}"#, Some(None)),
        (r#"{"Ok":{"FocusedWindow":{"id":{}}}}"#, Some(None)),
        (u64_over_line, Some(None)),
        // Non-object / non-null `FocusedWindow` values are malformed and return `None`.
        (r#"{"Ok":{"FocusedWindow":[]}}"#, None),
        (r#"{"Ok":{"FocusedWindow":42}}"#, None),
        (r#"{"Ok":{"FocusedWindow":"win"}}"#, None),
        (r#"{"Ok":{"FocusedWindow":true}}"#, None),
        ("", None),
        ("   \t\r\n  ", None),
        ("{}", None),
        (r#"{"Ok":{}}"#, None),
        (r#"{"Ok":null}"#, None),
        (r#"{"ok":{"FocusedWindow":{"id":1}}}"#, None),
        (r#"{"Err":"nope"}"#, None),
        (r#"{"Ok":{"FocusedWindow":{"id":42"#, None),
        (r#"{"Ok":{"FocusedWindow":{"id":42}}} trailing"#, None),
        ("\u{FEFF}{\"Ok\":{\"FocusedWindow\":{\"id\":42}}}", None),
        ("\u{00A0}{\"Ok\":{\"FocusedWindow\":{\"id\":42}}}", None),
        (deeply_nested.as_str(), None),
        ("not-json", None),
    ];
    for &(line, expected) in cases {
        assert_eq!(parse_focused_window_id(line), expected, "line={line:?}");
    }

    // All 17 canonical Bidi/invisible chars and all 19 non-control Unicode whitespace chars
    // inside JSON `"title"` strings parse cleanly without altering the window ID.
    for ch in ALL_17_BIDI.into_iter().chain(UNICODE_WHITESPACE) {
        let json = format!(r#"{{"Ok":{{"FocusedWindow":{{"id":7,"title":"a{ch}b"}}}}}}"#);
        assert_eq!(
            parse_focused_window_id(&json),
            Some(Some(7)),
            "in-title char {ch:?}"
        );
    }

    // Exhaustive 65 C0/DEL/C1 control check:
    // - Raw unescaped C0 (0x00..=0x1F) inside JSON string is invalid JSON -> None.
    // - Raw DEL (0x7F) and C1 (0x80..=0x9F) are accepted by serde_json -> Some(Some(7)).
    // - `\uXXXX`-escaped form of all 65 controls parses cleanly -> Some(Some(7)).
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let raw_json = format!(r#"{{"Ok":{{"FocusedWindow":{{"id":7,"title":"a{ch}b"}}}}}}"#);
        let expected_raw = if (ch as u32) <= 0x1F {
            None
        } else {
            Some(Some(7))
        };
        assert_eq!(
            parse_focused_window_id(&raw_json),
            expected_raw,
            "raw control {ch:?}"
        );

        let esc_json = format!(
            r#"{{"Ok":{{"FocusedWindow":{{"id":7,"title":"a\u{:04x}b"}}}}}}"#,
            ch as u32
        );
        assert_eq!(
            parse_focused_window_id(&esc_json),
            Some(Some(7)),
            "escaped control {ch:?}"
        );
    }
}

#[tokio::test]
async fn query_niri_focused_window_at_nonexistent_socket_returns_none() {
    let missing = std::env::temp_dir().join(format!(
        "niridesk-ctl-missing-sock-{}.sock",
        std::process::id()
    ));
    assert_eq!(
        query_niri_focused_window_at(&missing, Duration::from_millis(100)).await,
        None
    );
}
