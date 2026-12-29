//! Headless tests for exact launcher mapping and user-facing state copy.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::{DesktopAppEntry, apps_and_store::parse_desktop_entry_str};
use std::path::Path;

fn launcher(pkg: &str) -> DesktopAppEntry {
    let id = format!("waydroid.{pkg}.desktop");
    parse_desktop_entry_str(
        &id,
        &Path::new("/fixture").join(&id),
        &format!(
            "[Desktop Entry]\nName=Same name\nType=Application\nExec=waydroid app launch {pkg}\n"
        ),
    )
    .unwrap()
}

#[test]
fn exact_case_distinguishes_apps_while_duplicates_are_quarantined() {
    let a = launcher("org.App.one");
    let b = launcher("org.app.one");
    assert_eq!(
        grid::Catalog::project(&[a.clone(), b.clone()], UiLocale::EnUs).len(),
        2
    );
    assert_eq!(
        grid::Catalog::project(&[a.clone(), b, a], UiLocale::EnUs).len(),
        1
    );
}

#[test]
fn only_reviewable_states_disclose_a_launch_action() {
    for loc in UiLocale::ALL {
        assert_eq!(
            validate_single_language_copy(loc, launch::launch_scope(loc)),
            Ok(())
        );
        for mode in [
            None,
            Some(Mode::Missing),
            Some(Mode::Unavailable),
            Some(Mode::ServiceStopped),
            Some(Mode::OtherSession),
            Some(Mode::Idle),
            Some(Mode::Frozen),
            Some(Mode::Running),
        ] {
            for preview in [true, false] {
                let (_, title, note) = status_copy(mode, preview, loc);
                for text in [title, note] {
                    assert_eq!(
                        validate_single_language_copy(loc, text),
                        Ok(()),
                        "{mode:?}: {text}"
                    );
                }
            }
            if let Some(mode) = mode {
                let consequence = launch::consequence(mode, loc);
                assert_eq!(
                    consequence.is_some(),
                    matches!(mode, Mode::Idle | Mode::Frozen | Mode::Running)
                );
                if let Some(text) = consequence {
                    assert_eq!(validate_single_language_copy(loc, text), Ok(()));
                }
            }
        }
    }
}

#[test]
fn shared_launch_button_reviews_direct_or_spoofed_android_entries_only() {
    let mut app = launcher("org.Example.Game");
    assert!(niridesk_sys::WaydroidLaunch::requires_review(&app));
    app.desktop_id = "other.desktop".into();
    assert!(niridesk_sys::WaydroidLaunch::requires_review(&app));
    app.exec_argv[0] = "/fixture/bin/waydroid".into();
    assert!(niridesk_sys::WaydroidLaunch::requires_review(&app));
    app.exec_argv[0] = "other".into();
    assert!(!niridesk_sys::WaydroidLaunch::requires_review(&app));
    for id in ["Waydroid.desktop", "waydroid.org.Example.Game.desktop"] {
        app.desktop_id = id.into();
        assert!(niridesk_sys::WaydroidLaunch::requires_review(&app));
    }
}
