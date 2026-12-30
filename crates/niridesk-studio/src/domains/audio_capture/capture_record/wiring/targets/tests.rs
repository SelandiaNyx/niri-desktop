//! Pure model checks for connector identity, unplug/replug, unsupported
//! chooser sources and localized labels. Never access a real monitor list.

use super::*;

#[test]
fn absent_duplicate_and_reserved_names_are_never_replaced_with_screen() {
    let saved = Target::Output("Panel A".into());
    for names in [
        vec![],
        vec!["panel a"],
        vec!["Panel A", "Panel A"],
        vec![
            "window",
            "portal",
            "all",
            "screen",
            "focused",
            "",
            "-v",
            "bad\nname",
            "bad/name",
        ],
    ] {
        let options = choices(
            UiLocale::EnUs,
            &saved,
            names.into_iter().map(Into::into).collect(),
            &[],
        );
        let previous = options.iter().find(|entry| entry.target == saved).unwrap();
        assert!(!previous.available);
        assert!(previous.label.contains("Panel A"));
        assert!(
            options
                .iter()
                .filter(|entry| entry.available)
                .all(|entry| matches!(&entry.target, Target::Screen)
                    || entry.target == Target::Output("panel a".into()))
        );
    }
    let restored = choices(
        UiLocale::EnUs,
        &saved,
        vec!["Panel B".into(), "Panel A".into()],
        &[],
    );
    assert_eq!(
        restored
            .iter()
            .filter(|entry| entry.target == saved && entry.available)
            .count(),
        1
    );
}

#[test]
fn chooser_capabilities_and_connector_labels_stay_distinct() {
    for loc in UiLocale::ALL {
        let base = choices(loc, &Target::FocusedWindow, vec![], &[Target::Portal]);
        assert!(!base[1].available);
        assert!(base[2].available);
        for item in &base {
            assert!(niridesk_design::validate_single_language_copy(loc, &item.label).is_ok());
        }
        let long = "Output ".repeat(16);
        let supported = choices(
            loc,
            &Target::FocusedWindow,
            vec![format!("{long}1"), format!("{long}2")],
            &[Target::FocusedWindow, Target::Portal],
        );
        assert!(supported[1].available);
        assert_ne!(supported[3].label, supported[4].label);
        assert!(supported[3].label.chars().count() < 24);
    }
}
