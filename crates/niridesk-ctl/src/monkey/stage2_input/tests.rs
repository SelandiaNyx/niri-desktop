//! Focused unit tests for Stage 2 helpers, invariants, and parsers.
//!
//! Runs completely offline with zero live daemon or Wayland compositor dependencies.

use niridesk_ipc::{DaemonRequest, MonkeyAction, OsdPayload, UiLocale};

use super::super::types::MonkeyRng;
use super::geometry_fuzz::{
    KEYVALS, MODIFIERS_POOL, SCROLL_POOL, build_fuzz_action, geometry_probe_surfaces,
};
use super::osd_focus::{build_osd_request, check_osd_focus_invariants, parse_focused_window_id};

#[test]
fn geometry_probe_surfaces_match_expected_namespaces() {
    let namespaces: Vec<&str> = geometry_probe_surfaces()
        .iter()
        .map(|s| s.namespace())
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
}

#[test]
fn fuzz_action_generation_cycles_variants_within_bounds() {
    let mut rng = MonkeyRng::new(0x5A17_BEEF);
    let mut saw_key = 0usize;
    let mut saw_pointer = 0usize;
    let mut saw_toggle = 0usize;

    for step in 0..90 {
        match build_fuzz_action(step, &mut rng) {
            MonkeyAction::SyntheticKey {
                keyval, modifiers, ..
            } => {
                assert_eq!(step % 3, 0);
                assert!(KEYVALS.contains(&keyval));
                assert!(MODIFIERS_POOL.contains(&modifiers));
                saw_key += 1;
            }
            MonkeyAction::SyntheticPointer {
                x,
                y,
                button,
                scroll_dy,
                ..
            } => {
                assert_eq!(step % 3, 1);
                assert!((-16.0..=1280.0).contains(&x));
                assert!((-16.0..=900.0).contains(&y));
                assert!(matches!(button, None | Some(1) | Some(2) | Some(3)));
                assert!(SCROLL_POOL.contains(&scroll_dy));
                saw_pointer += 1;
            }
            MonkeyAction::RapidSurfaceToggle { iterations, .. } => {
                assert_eq!(step % 3, 2);
                assert!((4..=20).contains(&iterations));
                saw_toggle += 1;
            }
            other => panic!("unexpected fuzz action variant: {other:?}"),
        }
    }

    assert_eq!((saw_key, saw_pointer, saw_toggle), (30, 30, 30));
}

#[test]
fn osd_request_rotation_respects_bounds_and_locales() {
    for (idx, expected) in [
        (0usize, "volume"),
        (1, "brightness"),
        (2, "mic_mute"),
        (3, "custom"),
        (4, "toast"),
    ] {
        match (expected, build_osd_request(idx, UiLocale::ZhCn)) {
            ("volume", DaemonRequest::Osd(OsdPayload::Volume { percent, muted, .. })) => {
                assert!(percent <= 100);
                assert!(!muted);
            }
            ("brightness", DaemonRequest::Osd(OsdPayload::Brightness { percent, .. })) => {
                assert!((1..=100).contains(&percent));
            }
            ("mic_mute", DaemonRequest::Osd(OsdPayload::MicMute { muted })) => {
                assert!(muted);
            }
            ("custom", DaemonRequest::Osd(OsdPayload::Custom { label, progress, .. })) => {
                assert_eq!(label, "已复制 #39C5BB");
                assert_eq!(progress, Some(0.5));
            }
            (
                "toast",
                DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood { count, urgency }),
            ) => {
                assert_eq!((count, urgency), (1, 1));
            }
            (tag, req) => panic!("mismatch for {tag}: {req:?}"),
        }
    }

    if let DaemonRequest::Osd(OsdPayload::Custom { label, .. }) =
        build_osd_request(3, UiLocale::EnUs)
    {
        assert_eq!(label, "Copied #39C5BB");
    } else {
        panic!("expected Custom OSD payload for idx 3");
    }
}

#[test]
fn osd_focus_invariants_detect_steals_and_pass_when_stable() {
    let base_app = Some("foot".to_string());
    let mut failures = Vec::new();
    check_osd_focus_invariants(9, &base_app, &base_app, Some(Some(7)), Some(Some(7)), &mut failures);
    assert!(failures.is_empty());

    let osd_app = Some("niridesk-osd".to_string());
    check_osd_focus_invariants(19, &base_app, &osd_app, Some(Some(7)), Some(Some(7)), &mut failures);
    assert!(failures.iter().any(|f| f.contains("CRITICAL FOCUS STEAL")));
    assert!(failures.iter().any(|f| f.contains("altered focused_app_id")));

    failures.clear();
    let toast_app = Some("niridesk-toast".to_string());
    check_osd_focus_invariants(
        29,
        &base_app,
        &toast_app,
        Some(Some(7)),
        Some(Some(9)),
        &mut failures,
    );
    assert_eq!(failures.len(), 3);
}

#[test]
fn parse_focused_window_id_handles_null_id_and_invalid_json() {
    assert_eq!(
        parse_focused_window_id(r#"{"Ok":{"FocusedWindow":null}}"#),
        Some(None)
    );
    assert_eq!(
        parse_focused_window_id(r#"{"Ok":{"FocusedWindow":{"id":42,"title":"x"}}}"#),
        Some(Some(42))
    );
    assert_eq!(
        parse_focused_window_id(r#"{"Ok":{"FocusedWindow":{"title":"missing-id"}}}"#),
        Some(None)
    );
    assert_eq!(parse_focused_window_id(r#"{"Err":"nope"}"#), None);
    assert_eq!(parse_focused_window_id("not-json"), None);
}
