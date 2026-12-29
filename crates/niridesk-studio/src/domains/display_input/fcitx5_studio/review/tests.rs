//! Input review localization and GTK fixtures. No config probes, live
//! services or session-bus calls are permitted in these tests.

use super::*;

#[test]
fn permitting_network_use_has_its_own_copy_for_every_writing_operation() {
    for loc in UiLocale::ALL {
        for action in [Operation::Save, Operation::Undo, Operation::Recover] {
            let (title, accept) = copy::prompt(loc, action, true);
            let (local, button) = copy::prompt(loc, action, false);
            assert_ne!(title, local);
            assert_ne!(accept, button);
            assert!(accept.contains(tr(loc, "同意发送", "Allow sending")));
        }
    }
}

#[test]
fn profile_and_addon_guards_are_independent_and_show_recovery_counts() {
    let mut status = Readout::inspect(Err(Problem::Unreadable));
    status.history = Ok(History::Empty);
    status.activity = Activity::Running(81);
    status.broken = vec![(File::CloudPinyin, Problem::TooLarge)];
    assert!(!status.allowed(File::Profile));
    assert!(status.allowed(File::Core) && status.allowed(File::ClassicUi));
    assert!(!status.allowed(File::CloudPinyin));
    status.history = Ok(History::Interrupted {
        installed: 2,
        total: 3,
        conflict: true,
    });
    status.progress = vec![
        (File::Electron, Some(true)),
        (File::Chrome, Some(false)),
        (File::Chromium, None),
    ];
    assert!(!status.allowed(File::Core));
    for loc in UiLocale::ALL {
        let text = copy::status(loc, &status);
        assert!(text.contains('2') && text.contains('3'));
        assert!(!text.contains("81"));
        assert!(
            status
                .progress
                .iter()
                .all(|(slot, _)| text.contains(slot.relative()))
        );
    }
}

#[test]
fn errors_do_not_interpolate_raw_data_and_locale_is_consistent() {
    for error in [
        Problem::Unsafe,
        Problem::TooLarge,
        Problem::InvalidText,
        Problem::InvalidFormat,
        Problem::InvalidChoice,
        Problem::Unreadable,
        Problem::History,
        Problem::Interrupted,
        Problem::Changed,
        Problem::Busy,
        Problem::Running,
        Problem::UnknownActivity,
        Problem::Write,
        Problem::Partial,
    ] {
        let has_cjk = |s: &str| s.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'));
        assert!(has_cjk(copy::problem(UiLocale::ZhCn, error)));
        assert!(!has_cjk(copy::problem(UiLocale::EnUs, error)));
    }
}
