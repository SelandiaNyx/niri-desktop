//! Pure unit tests for Domain 4 (`AudioCapture`) coordinator, level clamping, visual-state
//! thresholds, row-helper metadata, and sub-tab workspace descriptors (no GTK display required).
//!
//! - **Owns**: Offline verification of `shared_state`, `row_helpers`, and `workspace::subtab_labels`,
//!   plus canonical 17-Bidi/65-control/18-Unicode-whitespace invariants on exposed copy and
//!   re-entrant `AudioDomainShared` dispatch safety.
//! - **Does NOT own**: Live PipeWire integration tests, realized GTK widget trees, or sub-tab
//!   submodule test suites under `devices_profiles/`, `mixer_guard/`, `capture_record/`, and
//!   `ocr_colors/`.
//! - **Safety boundaries**: Zero GTK display server, zero `env::set_var`, zero filesystem or
//!   compositor I/O, and zero hardcoded host paths.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, PipeWireClockSettings, SinkInfo, SinkInputInfo, SourceInfo};

use super::row_helpers::{MuteKind, mute_action_label, mute_icon_name};
use super::shared_state::{
    AudioControlVisualState, AudioDomainShared, clamp_volume_percent, format_audio_context_badge,
};
use super::workspace::subtab_labels;
use crate::domains::sanitize::{
    is_bidi_or_invisible_format, sanitize_single_line, sanitize_single_line_optional,
};

type LocalePair = (UiLocale, niridesk_design::UiLocale);
type ClampCase = (f64, u16, &'static str);
type MuteCase = (MuteKind, bool, &'static str);
type SubtabEntry = (&'static str, &'static str, &'static str);

const ALL_LOCALES: [LocalePair; 2] = [
    (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn),
    (UiLocale::EnUs, niridesk_design::UiLocale::EnUs),
];

const ALL_MUTE_KINDS: [MuteKind; 3] = [MuteKind::Output, MuteKind::Microphone, MuteKind::Stream];

const EXPECTED_SUBTAB_IDS: [&str; 4] = ["devices", "mixer", "capture", "ocr-colors"];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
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

const MUTE_ICON_TABLE: [MuteCase; 6] = [
    (MuteKind::Output, false, "audio-volume-high-symbolic"),
    (MuteKind::Output, true, "audio-volume-muted-symbolic"),
    (
        MuteKind::Microphone,
        false,
        "audio-input-microphone-symbolic",
    ),
    (
        MuteKind::Microphone,
        true,
        "microphone-sensitivity-muted-symbolic",
    ),
    (MuteKind::Stream, false, "audio-volume-high-symbolic"),
    (MuteKind::Stream, true, "audio-volume-muted-symbolic"),
];

const fn const_str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn canonical_65_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u8..=0x1F {
        out.push(char::from(code));
    }
    out.push(char::from(0x7F_u8));
    for code in 0x80_u8..=0x9F {
        out.push(char::from(code));
    }
    out
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn is_valid_symbolic_icon_name(icon: &str) -> bool {
    !icon.is_empty()
        && icon.ends_with("-symbolic")
        && icon
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn assert_pure_copy(loc: niridesk_design::UiLocale, text: &str, max_chars: usize, ctx: &str) {
    assert!(!text.is_empty(), "{ctx}: empty copy");
    assert!(
        !has_control_or_bidi(text),
        "{ctx}: control/bidi found in {text:?}"
    );
    assert_eq!(text.trim(), text, "{ctx}: untrimmed copy {text:?}");
    assert!(!text.contains("  "), "{ctx}: double space in {text:?}");
    assert!(
        text.chars().count() <= max_chars,
        "{ctx}: {} chars exceeds {max_chars} in {text:?}",
        text.chars().count()
    );
    assert_eq!(
        niridesk_design::validate_single_language_copy(loc, text),
        Ok(()),
        "{ctx}: copy rule violation in {text:?}"
    );
}

fn sample_sink(name: &str, description: &str, volume_percent: u16, is_default: bool) -> SinkInfo {
    SinkInfo {
        index: 7,
        name: name.to_string(),
        description: description.to_string(),
        volume_percent,
        muted: false,
        is_default,
        icon_name: None,
        active_port: None,
        state: "running".to_string(),
    }
}

fn sample_snapshot_with_unicode_fields() -> AudioSnapshot {
    AudioSnapshot {
        server_name: "PulseAudio (on PipeWire 1.2)\u{202E}".to_string(),
        default_sink: Some("alsa_output.usb-DAC".to_string()),
        default_source: Some("alsa_input.usb-Mic".to_string()),
        sinks: vec![
            sample_sink("alsa_output.hdmi", "HDMI\u{200B}Display", 40, false),
            sample_sink("alsa_output.usb-DAC", "USB DAC\u{0000}监听", 85, true),
        ],
        sources: vec![SourceInfo {
            index: 12,
            name: "alsa_input.usb-Mic".to_string(),
            description: "USB Mic\u{0085}桌面".to_string(),
            volume_percent: 90,
            muted: false,
            is_default: true,
            is_monitor: false,
            icon_name: None,
        }],
        sink_inputs: vec![SinkInputInfo {
            index: 42,
            sink_index: 7,
            app_name: "音乐\u{FEFF}播放器".to_string(),
            binary_name: Some("player".to_string()),
            media_name: Some("Track\u{2028}01".to_string()),
            icon_name: None,
            pid: Some(1001),
            volume_percent: 120,
            muted: true,
            corked: false,
        }],
        overamp_enabled: true,
        clock: PipeWireClockSettings {
            quantum: Some(1024),
            force_quantum: None,
            rate: Some(48_000),
            force_rate: None,
        },
    }
}

#[test]
fn compile_time_invariants_and_canonical_unicode_sets() {
    const {
        assert!(ALL_LOCALES.len() == 2);
        assert!(ALL_MUTE_KINDS.len() == 3);
        assert!(EXPECTED_SUBTAB_IDS.len() == 4);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18);
        assert!(MUTE_ICON_TABLE.len() == 6);
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Output, false),
            "audio-volume-high-symbolic"
        ));
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Output, true),
            "audio-volume-muted-symbolic"
        ));
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Microphone, false),
            "audio-input-microphone-symbolic"
        ));
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Microphone, true),
            "microphone-sensitivity-muted-symbolic"
        ));
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Stream, false),
            "audio-volume-high-symbolic"
        ));
        assert!(const_str_eq(
            mute_icon_name(MuteKind::Stream, true),
            "audio-volume-muted-symbolic"
        ));
    }

    let bidi_set: HashSet<char> = ALL_17_BIDI_CHARS.into_iter().collect();
    assert_eq!(bidi_set.len(), 17);
    assert!(bidi_set.iter().all(|&c| is_bidi_or_invisible_format(c)));

    let controls = canonical_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|&c| c.is_control()));
    let control_set: HashSet<char> = controls.into_iter().collect();
    assert_eq!(control_set.len(), 65);

    let ws_set: HashSet<char> = NON_CONTROL_UNICODE_WHITESPACE.into_iter().collect();
    assert_eq!(ws_set.len(), 18);
    assert!(
        ws_set
            .iter()
            .all(|&c| !c.is_control() && c.is_whitespace() && c != ' ')
    );
}

#[test]
fn volume_clamp_handles_bounds_rounding_subnormals_and_non_finite() {
    let cases: [ClampCase; 24] = [
        (f64::NAN, 0, "nan"),
        (-f64::NAN, 0, "neg nan"),
        (f64::INFINITY, 0, "pos inf"),
        (f64::NEG_INFINITY, 0, "neg inf"),
        (f64::MIN, 0, "f64 min"),
        (-12.0, 0, "negative"),
        (-0.5, 0, "neg half"),
        (-0.4, 0, "neg fractional"),
        (-0.0, 0, "neg zero"),
        (0.0, 0, "zero"),
        (f64::from_bits(1), 0, "min pos subnormal"),
        (f64::from_bits(0x8000_0000_0000_0001), 0, "min neg subnormal"),
        (f64::MIN_POSITIVE, 0, "min positive"),
        (f64::EPSILON, 0, "epsilon"),
        (0.4999, 0, "just below 0.5"),
        (0.5, 1, "half rounds away from zero"),
        (99.4999, 99, "below 99.5"),
        (99.5, 100, "at 99.5"),
        (99.6, 100, "above 99.5"),
        (149.4999, 149, "below 149.5"),
        (149.5, 150, "at 149.5"),
        (150.0, 150, "exact cap"),
        (150.5, 150, "just over cap"),
        (f64::MAX, 150, "f64 max"),
    ];
    for (input, expected, label) in cases {
        assert_eq!(clamp_volume_percent(input), expected, "case {label}");
    }

    for v in -50..0 {
        assert_eq!(clamp_volume_percent(f64::from(v)), 0);
    }
    for v in 0..=150 {
        assert_eq!(
            clamp_volume_percent(f64::from(v)),
            u16::try_from(v).unwrap_or(0)
        );
    }
    for v in 151..=260 {
        assert_eq!(clamp_volume_percent(f64::from(v)), 150);
    }
}

#[test]
fn audio_visual_state_truth_table_covers_threshold_and_unclamped_values() {
    let levels = [0_u16, 1, 50, 99, 100, 101, 125, 150, 200, u16::MAX];
    for level in levels {
        for muted in [false, true] {
            for track_overamp in [false, true] {
                let st = AudioControlVisualState::from_level(level, muted, track_overamp);
                let copied = st;
                assert_eq!(st, copied);
                assert_eq!(st.muted, muted);
                assert_eq!(st.overamp, track_overamp && level > 100);
                let expected_pct = if muted { 45_u8 } else { 100_u8 };
                assert_eq!(st.scale_opacity_pct, expected_pct);
                let expected_opacity = if muted { 0.45_f64 } else { 1.0_f64 };
                assert!((st.scale_opacity() - expected_opacity).abs() < f64::EPSILON);
            }
        }
    }
    // NOTE: `AudioControlVisualState::from_level` intentionally does not clamp `volume_percent`
    // to 150; any level > 100 triggers `overamp` when `track_overamp` is true.
    assert!(AudioControlVisualState::from_level(u16::MAX, false, true).overamp);
    assert!(!AudioControlVisualState::from_level(100, false, true).overamp);
}

#[test]
fn mute_toggle_icons_and_labels_are_distinct_valid_and_single_language() {
    for (kind, muted, expected_icon) in MUTE_ICON_TABLE {
        let icon = mute_icon_name(kind, muted);
        assert_eq!(icon, expected_icon);
        assert!(is_valid_symbolic_icon_name(icon), "bad icon {icon:?}");
    }

    for kind in ALL_MUTE_KINDS {
        assert_ne!(mute_icon_name(kind, false), mute_icon_name(kind, true));
    }
    for muted in [false, true] {
        assert_ne!(
            mute_icon_name(MuteKind::Microphone, muted),
            mute_icon_name(MuteKind::Output, muted)
        );
        assert_ne!(
            mute_icon_name(MuteKind::Microphone, muted),
            mute_icon_name(MuteKind::Stream, muted)
        );
        // Output and Stream intentionally share speaker symbolic glyphs.
        assert_eq!(
            mute_icon_name(MuteKind::Output, muted),
            mute_icon_name(MuteKind::Stream, muted)
        );
    }

    for (loc, d_loc) in ALL_LOCALES {
        let mut seen_labels = HashSet::new();
        for kind in ALL_MUTE_KINDS {
            let off_lbl = mute_action_label(kind, false, loc);
            let on_lbl = mute_action_label(kind, true, loc);
            assert_pure_copy(d_loc, off_lbl, 32, "mute label unmuted");
            assert_pure_copy(d_loc, on_lbl, 32, "mute label muted");
            assert_ne!(off_lbl, on_lbl);
            assert!(
                seen_labels.insert(off_lbl),
                "duplicate label {off_lbl:?} in {loc:?}"
            );
            assert!(
                seen_labels.insert(on_lbl),
                "duplicate label {on_lbl:?} in {loc:?}"
            );
        }
        assert_eq!(seen_labels.len(), 6);
    }

    for kind in ALL_MUTE_KINDS {
        for muted in [false, true] {
            let zh = mute_action_label(kind, muted, UiLocale::ZhCn);
            let en = mute_action_label(kind, muted, UiLocale::EnUs);
            assert_ne!(zh, en);
            assert!(en.is_ascii(), "en label must be ASCII: {en:?}");
            assert!(!zh.is_ascii(), "zh label must contain CJK: {zh:?}");
        }
    }
}

#[test]
fn audio_shared_empty_dispatch_ordering_and_clone_aliasing() {
    let shared = AudioDomainShared::new();
    let cloned = shared.clone();
    assert!(!shared.suppress_feedback.get());
    assert!(!cloned.suppress_feedback.get());

    // Empty dispatch is a safe no-op.
    shared.apply_snapshot(&AudioSnapshot::default());
    shared.notify_overamp(true);
    shared.trigger_cards_refresh();
    shared.clear_hooks();
    assert!(!shared.suppress_feedback.get());

    let trace: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let snap_flags: Rc<RefCell<Vec<bool>>> = Rc::new(RefCell::new(Vec::new()));

    for tag in ["a", "b"] {
        let tr_ref = Rc::clone(&trace);
        let fl_ref = Rc::clone(&snap_flags);
        let s_ref = shared.clone();
        shared.on_snapshot(Rc::new(move |snap| {
            fl_ref.borrow_mut().push(s_ref.suppress_feedback.get());
            let vol = snap.active_sink().map_or(0, |s| s.volume_percent);
            tr_ref.borrow_mut().push(format!("snap:{tag}:{vol}"));
        }));
    }
    for tag in ["x", "y"] {
        let tr_ref = Rc::clone(&trace);
        cloned.on_overamp(Rc::new(move |en| {
            tr_ref.borrow_mut().push(format!("over:{tag}:{en}"));
        }));
    }

    let tr1 = Rc::clone(&trace);
    shared
        .refresh_cards_hook
        .borrow_mut()
        .replace(Rc::new(move || {
            tr1.borrow_mut().push("refresh:1".to_string());
        }));
    let tr2 = Rc::clone(&trace);
    cloned
        .refresh_cards_hook
        .borrow_mut()
        .replace(Rc::new(move || {
            tr2.borrow_mut().push("refresh:2".to_string());
        }));

    let rich = sample_snapshot_with_unicode_fields();
    cloned.apply_snapshot(&rich);
    assert_eq!(*snap_flags.borrow(), vec![true, true]);
    assert!(!shared.suppress_feedback.get());

    shared.notify_overamp(true);
    cloned.trigger_cards_refresh();
    assert_eq!(
        *trace.borrow(),
        vec![
            "snap:a:85",
            "snap:b:85",
            "over:x:true",
            "over:y:true",
            "refresh:2",
        ]
    );

    // Clear on clone breaks listeners on original; re-registering afterwards works cleanly.
    cloned.clear_hooks();
    trace.borrow_mut().clear();
    shared.apply_snapshot(&rich);
    shared.notify_overamp(false);
    shared.trigger_cards_refresh();
    assert!(trace.borrow().is_empty());

    let after_clear = Rc::new(Cell::new(false));
    let flag = Rc::clone(&after_clear);
    shared.on_overamp(Rc::new(move |v| flag.set(v)));
    cloned.notify_overamp(true);
    assert!(after_clear.get());
}

#[test]
fn audio_shared_dispatch_is_safe_under_reentrant_registration_and_clear() {
    let shared = AudioDomainShared::new();
    let hits = Rc::new(Cell::new(0_usize));
    let late_hits = Rc::new(Cell::new(0_usize));

    // Snapshot listener registers another listener and clears hooks mid-dispatch.
    {
        let s = shared.clone();
        let h = Rc::clone(&hits);
        let lh = Rc::clone(&late_hits);
        shared.on_snapshot(Rc::new(move |_| {
            h.set(h.get() + 1);
            let lh2 = Rc::clone(&lh);
            s.on_snapshot(Rc::new(move |_| lh2.set(lh2.get() + 1)));
            s.clear_hooks();
        }));
    }
    let second_snap = Rc::new(Cell::new(0_usize));
    {
        let ss = Rc::clone(&second_snap);
        shared.on_snapshot(Rc::new(move |_| ss.set(ss.get() + 1)));
    }

    let snap = AudioSnapshot::default();
    shared.apply_snapshot(&snap);
    // Cloned vec runs both original listeners; late registration was cleared before next dispatch.
    assert_eq!(hits.get(), 1);
    assert_eq!(second_snap.get(), 1);
    assert_eq!(late_hits.get(), 0);
    assert!(!shared.suppress_feedback.get());

    shared.apply_snapshot(&snap);
    assert_eq!(hits.get(), 1);
    assert_eq!(second_snap.get(), 1);
    assert_eq!(late_hits.get(), 0);

    // Overamp listener re-entrantly registers a new listener (fires only on the second call).
    let over_late = Rc::new(Cell::new(0_usize));
    {
        let s = shared.clone();
        let ol = Rc::clone(&over_late);
        shared.on_overamp(Rc::new(move |en| {
            if en {
                let ol2 = Rc::clone(&ol);
                s.on_overamp(Rc::new(move |_| ol2.set(ol2.get() + 1)));
            }
        }));
    }
    shared.notify_overamp(true);
    assert_eq!(over_late.get(), 0);
    shared.notify_overamp(false);
    assert_eq!(over_late.get(), 1);

    // Refresh hook replaces itself safely during invocation.
    let phase = Rc::new(Cell::new(0_u8));
    {
        let s = shared.clone();
        let p = Rc::clone(&phase);
        shared
            .refresh_cards_hook
            .borrow_mut()
            .replace(Rc::new(move || {
                p.set(1);
                let p2 = Rc::clone(&p);
                let s2 = s.clone();
                s.refresh_cards_hook.borrow_mut().replace(Rc::new(move || {
                    p2.set(2);
                    s2.refresh_cards_hook.borrow_mut().take();
                }));
            }));
    }
    shared.trigger_cards_refresh();
    assert_eq!(phase.get(), 1);
    shared.trigger_cards_refresh();
    assert_eq!(phase.get(), 2);
    shared.trigger_cards_refresh();
    assert_eq!(phase.get(), 2);
}

#[test]
fn subtab_labels_are_unique_consistent_across_locales_and_badge_is_pure() {
    let zh_meta: [SubtabEntry; 4] = subtab_labels(UiLocale::ZhCn);
    let en_meta: [SubtabEntry; 4] = subtab_labels(UiLocale::EnUs);

    for (loc, d_loc) in ALL_LOCALES {
        let meta = subtab_labels(loc);
        let mut ids = HashSet::new();
        let mut labels = HashSet::new();
        let mut icons = HashSet::new();
        for (i, (id, label, icon)) in meta.iter().enumerate() {
            assert_eq!(*id, EXPECTED_SUBTAB_IDS[i]);
            assert!(ids.insert(*id));
            assert!(labels.insert(*label));
            assert!(icons.insert(*icon));
            assert!(is_valid_symbolic_icon_name(icon), "bad icon {icon:?}");
            assert_pure_copy(d_loc, label, 32, "subtab label");
        }
    }

    for i in 0..4 {
        assert_eq!(zh_meta[i].0, en_meta[i].0);
        assert_eq!(zh_meta[i].2, en_meta[i].2);
        assert_ne!(zh_meta[i].1, en_meta[i].1);
        assert!(en_meta[i].1.is_ascii());
        assert!(!zh_meta[i].1.is_ascii());
    }

    for vol in [0_u16, 1, 50, 75, 100, 101, 150, 999, u16::MAX] {
        let badge = format_audio_context_badge(vol);
        assert_eq!(badge, format!("PipeWire · {vol}%"));
        assert!(badge.starts_with("PipeWire · "));
        assert!(badge.ends_with('%'));
        for (_, d_loc) in ALL_LOCALES {
            assert_pure_copy(d_loc, &badge, 24, "audio context badge");
        }
    }
}

#[test]
fn domain_sanitizer_handles_canonical_17_bidi_65_controls_unicode_ws_and_caps() {
    for ch in ALL_17_BIDI_CHARS {
        let raw = format!("Audio{ch}Card");
        assert_eq!(sanitize_single_line(&raw, 64), "AudioCard");
        assert_eq!(sanitize_single_line_optional(&ch.to_string(), 64), None);
    }

    for ch in canonical_65_controls() {
        let raw = format!("A{ch}B");
        let got = sanitize_single_line(&raw, 64);
        assert!(!has_control_or_bidi(&got), "leaked U+{:04X}", ch as u32);
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(got, expected, "unexpected result for U+{:04X}", ch as u32);
    }

    for ch in NON_CONTROL_UNICODE_WHITESPACE {
        let raw = format!("{ch}PipeWire{ch}Sink{ch}");
        assert_eq!(sanitize_single_line(&raw, 64), "PipeWire Sink");
        assert_eq!(sanitize_single_line_optional(&ch.to_string(), 64), None);
    }

    // UTF-8 scalar-boundary truncation never panics or splits multi-byte characters.
    let utf8_sample = "主输出设备🎧音量正常";
    for cap in [0, 1, 2, 5, 8, 9, 10, 64] {
        let out = sanitize_single_line(utf8_sample, cap);
        assert!(out.chars().count() <= cap, "cap {cap} exceeded: {out:?}");
        assert!(!has_control_or_bidi(&out));
    }
    assert_eq!(sanitize_single_line(utf8_sample, 0), "");
    assert_eq!(sanitize_single_line(utf8_sample, 10), utf8_sample);
}

#[test]
fn audio_shared_apply_snapshot_restores_suppress_feedback_on_panic_and_reentry() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (shared, second_ran) = (AudioDomainShared::new(), Rc::new(Cell::new(false)));
    let (nested_panic_caught, outer_after_nested) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    // Re-entrant nested dispatch that panics must keep `suppress_feedback == true` for outer caller.
    let (s_outer, npc, oan) = (shared.clone(), Rc::clone(&nested_panic_caught), Rc::clone(&outer_after_nested));
    let (ne, spt) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let (ne_cb, spt_cb) = (Rc::clone(&ne), Rc::clone(&spt));
    shared.on_snapshot(Rc::new(move |snap| {
        if spt_cb.get() { panic!("simulated top-level listener panic"); }
        if ne_cb.replace(true) { panic!("simulated nested panic"); }
        let s_inner = s_outer.clone();
        npc.set(catch_unwind(AssertUnwindSafe(|| s_inner.apply_snapshot(snap))).is_err());
        oan.set(s_outer.suppress_feedback.get());
    }));
    let sr = Rc::clone(&second_ran);
    shared.on_snapshot(Rc::new(move |_| sr.set(true)));
    let snap = AudioSnapshot::default();
    shared.apply_snapshot(&snap);
    assert!(nested_panic_caught.get() && outer_after_nested.get() && second_ran.get());
    assert!(!shared.suppress_feedback.get());
    // Top-level listener panic must unwind and restore `suppress_feedback == false`.
    second_ran.set(false);
    spt.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| shared.apply_snapshot(&snap))).is_err());
    assert!(!second_ran.get() && !shared.suppress_feedback.get());
}
