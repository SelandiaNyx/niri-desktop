//! Pure reviewed-setting and per-device confirmation fixtures. No USB traffic.
use super::*;
use niridesk_rgb::PollingRate;

const SOURCE: MouseSettings = MouseSettings {
    dpi: DpiPair { x: 900, y: 1400 },
    polling: PollingRate::Hz125,
    idle_seconds: 150,
};
const TARGET: MouseSettings = MouseSettings {
    polling: PollingRate::Hz500,
    ..SOURCE
};

#[test]
fn history_requires_a_read_and_preserves_an_unedited_axis() {
    let history = History::default();
    let edit = RazerSharedState::new();
    edit.polling.set(TARGET.polling);
    edit.sleep_secs.set(TARGET.idle_seconds);
    assert!(history.change(900, &edit).is_none());
    assert!(history.undo().is_none());
    history.receive(Request::Read, Some(SOURCE));
    let change = history.change(900, &edit).unwrap();
    assert_eq!(
        change,
        Request::Change {
            before: SOURCE,
            after: TARGET,
            undo: false
        }
    );
    history.receive(change, Some(TARGET));
    history.receive(Request::Read, Some(TARGET));
    let undo = history.undo().unwrap();
    assert_eq!(
        undo,
        Request::Change {
            before: TARGET,
            after: SOURCE,
            undo: true
        }
    );
    history.receive(undo, Some(SOURCE));
    assert!(history.undo().is_none());
    history.receive(change, Some(TARGET));
    history.receive(Request::Read, Some(SOURCE));
    assert!(history.undo().is_none());
    history.receive(Request::Read, None);
    assert!(history.change(1000, &edit).is_none());
}

#[test]
fn confirmation_contains_device_wake_notice_and_exact_axis_values() {
    for loc in UiLocale::ALL {
        for request in [
            Request::Read,
            Request::Change {
                before: SOURCE,
                after: TARGET,
                undo: false,
            },
            Request::Change {
                before: TARGET,
                after: SOURCE,
                undo: true,
            },
        ] {
            let (title, body, accept) = confirmation(request, "1532:00c4 · hidraw3", loc);
            assert!(body.contains("1532:00c4 · hidraw3"));
            assert!(body.contains(if loc == UiLocale::ZhCn {
                "唤醒"
            } else {
                "wake"
            }));
            if request != Request::Read {
                assert!(body.contains("900 × 1400"));
                assert!(body.contains("125 Hz"));
                assert!(body.contains("500 Hz"));
            }
            for value in [title, accept] {
                niridesk_design::validate_single_language_copy(loc, value).unwrap();
            }
        }
        for error in [
            ReviewError::Invalid,
            ReviewError::Conflict,
            ReviewError::Restored,
            ReviewError::Unavailable,
            ReviewError::Unconfirmed,
        ] {
            niridesk_design::validate_single_language_copy(
                loc,
                &failure_copy(Failure::Review(error), loc),
            )
            .unwrap();
        }
    }
}

#[test]
fn peripheral_mouse_projection_bilingual_width_and_lifetime() {
    use super::super::controls::{build_razer_controls, wire_razer_reactive_bindings};
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            // A synthetic reading exercises control bindings and lifecycle
            // without constructing a control capability or a HID session.
            let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
            let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let state = RazerSharedState::new();
            let built =
                build_razer_controls(&runtime, &panel, &state, Some(AccessStatus::ReadWrite), loc);
            wire_razer_reactive_bindings(&state, &built, loc);
            assert!(!built.editor.is_visible());
            assert!(!built.read_btn.is_sensitive());
            assert!(!built.apply_btn.is_visible());
            assert!(!built.undo_btn.is_visible());
            let project = project_settings(&state, &built, loc);
            project(SOURCE);
            assert_eq!(built.dpi_spin.value_as_int(), i32::from(SOURCE.dpi.x));
            assert_eq!(state.sleep_secs.get(), SOURCE.idle_seconds);
            assert_eq!(state.polling.get(), SOURCE.polling);
            assert!(!state.suppress_ui.get());
            built.editor.set_visible(true);
            built.apply_btn.set_visible(true);
            built.undo_btn.set_visible(true);
            let width = panel.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Peripheral mouse {loc:?} width {width}");
            assert!(width <= 728);
            let spin = built.dpi_spin.downgrade();
            drop(built);
            drop(panel);
            assert!(spin.upgrade().is_none());
            project(TARGET);
        }
    });
}
