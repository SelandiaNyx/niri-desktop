//! Real GTK widgets, exclusively synthetic settings. No StudioRuntime,
//! audio server, user files, service manager or system bus are required.

use super::*;
use libadwaita::prelude::AlertDialogExt;
use niridesk_sys::audio_guard::AudioSetting;

#[test]
fn localized_audio_review_keeps_scope_and_control_state_unambiguous() {
    let mut texts = std::collections::BTreeSet::new();
    for loc in UiLocale::ALL {
        texts.clear();
        for bits in 0u8..32 {
            let opts = EchoCancelOptions {
                noise_suppression: bits & 1 != 0,
                gain_control: bits & 2 != 0,
                high_pass_filter: bits & 4 != 0,
                voice_detection: bits & 8 != 0,
                monitor_mode: bits & 16 != 0,
            };
            let text = dialog::describe_echo(opts, loc);
            assert_eq!(niridesk_design::contains_cjk(&text), loc == UiLocale::ZhCn);
            assert!(texts.insert(text));
        }
        let custom = badge(Some(AudioSetting::Custom), loc);
        assert_eq!(custom.0, BadgeKind::Warn);
        assert_ne!(custom, badge(Some(AudioSetting::Disabled), loc));
        for code in [
            "audio-no-device",
            "audio-no-module",
            "audio-no-change",
            "audio-inventory",
            "audio-unavailable",
        ] {
            let error = SystemOpsError::Validation(code.to_owned());
            let text = dialog::message(loc, &error);
            assert!(!text.contains(code));
            assert_eq!(niridesk_design::contains_cjk(text), loc == UiLocale::ZhCn);
        }
    }
}

#[test]
fn audio_review_is_cancel_first_and_constrained_on_small_screens() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for target in [AudioTarget::Usb, AudioTarget::Pulse, AudioTarget::Echo] {
                let controls = Controls::new(target, loc);
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                controls.append(&row);
                let (kind, text) = badge(Some(AudioSetting::Custom), loc);
                set_badge_state(&controls.badge, kind, text);
                let width = row.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width < 360, "controls too wide {width}");
                let long = format!("DAC <b>literal</b> & {}", "x".repeat(4096));
                for undo in [false, true] {
                    let after = if undo {
                        AudioSetting::Absent
                    } else {
                        match target {
                            AudioTarget::Usb => AudioSetting::Usb(1),
                            AudioTarget::Echo => AudioSetting::Echo(EchoCancelOptions::default()),
                            AudioTarget::Pulse => AudioSetting::Pulse,
                        }
                    };
                    let dialog = dialog::dialog(undo, after, target, &long, loc);
                    if target == AudioTarget::Pulse {
                        assert_eq!(
                            dialog
                                .body()
                                .contains(tr(loc, "增加延迟", "increase latency")),
                            !undo
                        );
                    }
                    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                    assert_eq!(dialog.close_response(), "cancel");
                    let child = dialog.extra_child().unwrap();
                    assert!(child.measure(gtk4::Orientation::Horizontal, -1).0 < 728);
                }
            }
            eprintln!("AUDIO_REVIEW_GTK_COMPLETED {loc:?}");
        }
    });
}
