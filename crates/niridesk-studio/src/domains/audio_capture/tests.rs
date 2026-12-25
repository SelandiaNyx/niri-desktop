//! Pure unit tests for Domain 4 (`AudioCapture`) coordinator, level clamping, row-helper metadata,
//! and sub-tab workspace descriptors (no GTK display server required).
//!
//! - **Owns**: Offline verification of `shared_state`, `row_helpers`, and `workspace::subtab_labels`.
//! - **Does NOT own**: Live PipeWire integration tests or sub-tab submodule test suites.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use niridesk_ipc::UiLocale;
use niridesk_sys::AudioSnapshot;

use super::row_helpers::{MuteKind, mute_action_label, mute_icon_name};
use super::shared_state::{
    AudioControlVisualState, AudioDomainShared, clamp_volume_percent, format_audio_context_badge,
};
use super::workspace::subtab_labels;

#[test]
fn volume_clamp_handles_bounds_and_non_finite() {
    assert_eq!(clamp_volume_percent(-12.0), 0);
    assert_eq!(clamp_volume_percent(99.6), 100);
    assert_eq!(clamp_volume_percent(210.0), 150);
    assert_eq!(clamp_volume_percent(f64::NAN), 0);
    assert_eq!(clamp_volume_percent(f64::INFINITY), 0);
    assert_eq!(clamp_volume_percent(f64::NEG_INFINITY), 0);
}

#[test]
fn audio_mute_dimming_and_overamp_threshold_work_accurately() {
    let normal = AudioControlVisualState::from_level(100, false, true);
    assert!(!normal.muted);
    assert!(!normal.overamp);
    assert!((normal.scale_opacity() - 1.0).abs() < f64::EPSILON);

    let overamp = AudioControlVisualState::from_level(101, false, true);
    assert!(!overamp.muted);
    assert!(overamp.overamp);
    assert!((overamp.scale_opacity() - 1.0).abs() < f64::EPSILON);

    let muted_overamp = AudioControlVisualState::from_level(125, true, true);
    assert!(muted_overamp.muted);
    assert!(muted_overamp.overamp);
    assert!((muted_overamp.scale_opacity() - 0.45).abs() < f64::EPSILON);

    let mic_untracked = AudioControlVisualState::from_level(120, true, false);
    assert!(mic_untracked.muted);
    assert!(!mic_untracked.overamp);
    assert!((mic_untracked.scale_opacity() - 0.45).abs() < f64::EPSILON);
}

#[test]
fn mute_toggle_icons_and_labels_are_distinct_and_single_language() {
    for kind in [MuteKind::Output, MuteKind::Microphone, MuteKind::Stream] {
        assert_ne!(mute_icon_name(kind, false), mute_icon_name(kind, true));
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            for muted in [false, true] {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(
                        d_loc,
                        mute_action_label(kind, muted, loc)
                    ),
                    Ok(())
                );
            }
        }
    }
    assert_ne!(
        mute_icon_name(MuteKind::Microphone, true),
        mute_icon_name(MuteKind::Output, true)
    );
}

#[test]
fn audio_shared_dispatch_suppresses_feedback_and_clear_hooks_breaks_listeners() {
    let shared = AudioDomainShared::new();
    let seen_feedback_flag = Rc::new(Cell::new(false));
    let snapshot_hits = Rc::new(Cell::new(0_usize));
    let overamp_last = Rc::new(Cell::new(None));
    let refresh_hits = Rc::new(Cell::new(0_usize));

    {
        let flag = Rc::clone(&seen_feedback_flag);
        let hits = Rc::clone(&snapshot_hits);
        let shared_ref = shared.clone();
        shared.on_snapshot(Rc::new(move |_| {
            flag.set(shared_ref.suppress_feedback.get());
            hits.set(hits.get() + 1);
        }));
    }
    {
        let last = Rc::clone(&overamp_last);
        shared.on_overamp(Rc::new(move |enabled| {
            last.set(Some(enabled));
        }));
    }
    {
        let hits = Rc::clone(&refresh_hits);
        shared
            .refresh_cards_hook
            .borrow_mut()
            .replace(Rc::new(move || {
                hits.set(hits.get() + 1);
            }));
    }

    let snap = AudioSnapshot::default();
    shared.apply_snapshot(&snap);
    assert!(seen_feedback_flag.get());
    assert!(!shared.suppress_feedback.get());
    assert_eq!(snapshot_hits.get(), 1);

    shared.notify_overamp(true);
    assert_eq!(overamp_last.get(), Some(true));

    shared.trigger_cards_refresh();
    assert_eq!(refresh_hits.get(), 1);

    shared.clear_hooks();
    shared.apply_snapshot(&snap);
    shared.notify_overamp(false);
    shared.trigger_cards_refresh();
    assert_eq!(snapshot_hits.get(), 1);
    assert_eq!(overamp_last.get(), Some(true));
    assert_eq!(refresh_hits.get(), 1);
}

#[test]
fn subtab_labels_are_unique_single_language_and_badge_formats_percent() {
    let expected_ids = ["devices", "mixer", "capture", "ocr-colors"];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        let meta = subtab_labels(loc);
        let mut icons = HashSet::new();
        for (i, (id, label, icon)) in meta.iter().enumerate() {
            assert_eq!(*id, expected_ids[i]);
            assert!(!icon.is_empty());
            assert!(icons.insert(*icon));
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, label),
                Ok(())
            );
        }
    }
    assert_eq!(format_audio_context_badge(0), "PipeWire · 0%");
    assert_eq!(format_audio_context_badge(75), "PipeWire · 75%");
    assert_eq!(format_audio_context_badge(150), "PipeWire · 150%");
}
