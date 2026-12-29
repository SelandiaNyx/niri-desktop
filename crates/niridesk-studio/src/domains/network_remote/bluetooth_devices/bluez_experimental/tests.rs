//! Pure language and risk coverage. No service, runtime or filesystem.

use super::*;

#[test]
fn bluez_setting_copy_never_promises_device_or_runtime_changes() {
    use Problem::*;
    for loc in UiLocale::ALL {
        for issue in [
            MissingFile,
            NoField,
            Ambiguous,
            Private,
            Unsafe,
            Changed,
            Cancelled,
            HelperUnavailable,
            Unconfirmed,
            Failed,
        ] {
            niridesk_design::validate_single_language_copy(loc, copy::failure(loc, issue)).unwrap();
        }
        for state in [State::Unverified, State::Stopped, State::Running] {
            for to in [Setting::Enabled, Setting::Disabled, Setting::Template] {
                let message = copy::confirm(loc, Setting::Enabled, to, state);
                niridesk_design::validate_single_language_copy(loc, &message).unwrap();
                niridesk_design::validate_single_language_copy(loc, copy::action(loc, false, to))
                    .unwrap();
                assert!(!message.contains("电量") && !message.contains("battery"));
                let expected = if loc == UiLocale::ZhCn {
                    ["所有用户", "兼容性", "不会重启"]
                } else {
                    ["all users", "disrupt", "will not restart"]
                };
                for term in expected {
                    assert!(message.contains(term), "{message}");
                }
            }
        }
    }
}
