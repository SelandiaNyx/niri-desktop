//! Host-independent draft, accessibility and read-only card checks.
//! Use the preview runtime only. Never open /etc/hosts or request authorization.

use super::*;

fn row(ip: &str, names: &str) -> CustomHostEntry {
    CustomHostEntry {
        ip: ip.to_owned(),
        hostnames: names.split_ascii_whitespace().map(str::to_owned).collect(),
        comment: None,
    }
}

#[test]
fn dual_stack_and_additional_aliases_are_distinct_but_case_and_root_dots_are_not() {
    let v4 = row("192.0.2.2", "api.test service.test");
    assert!(duplicate(&v4, &row("192.0.2.2", "API.test. Service.Test.")));
    assert!(!duplicate(
        &v4,
        &row("2001:db8::2", "api.test service.test")
    ));
    assert!(!duplicate(
        &v4,
        &row("192.0.2.2", "api.test service.test other.test")
    ));
}

#[test]
fn failures_are_localized_without_raw_system_data() {
    for loc in UiLocale::ALL {
        for error in [
            HostsError::Missing,
            HostsError::ReadFailed,
            HostsError::InvalidBlock,
            HostsError::ProtectedName,
            HostsError::InvalidAddress,
            HostsError::InvalidName,
            HostsError::InvalidComment,
            HostsError::Duplicate,
            HostsError::TooMany,
            HostsError::NothingChanged,
            HostsError::NoUndo,
            HostsError::ReadOnly,
        ] {
            let text = review::error_text(loc, error);
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, text),
                Ok(()),
                "{text}"
            );
        }
    }
}

fn check_actions(root: &gtk4::Widget, buttons: &mut usize) {
    if let Some(btn) = root.downcast_ref::<gtk4::Button>()
        && !btn.is::<gtk4::ToggleButton>()
    {
        assert!(!btn.is_sensitive(), "{:?}", btn.label());
        *buttons += 1;
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        check_actions(&widget, buttons);
    }
}

#[test]
fn preview_keeps_all_mutations_disabled_and_drops_without_cycles() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            niridesk_ipc::StudioTab::NetworkRemote,
        );
        let (rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let card = super::super::hosts_card::build_hosts_card(&rt, &coord, loc);
            let mut actions = 0;
            check_actions(card.upcast_ref(), &mut actions);
            assert!(actions >= 7);
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            let viewer = review::text_view(loc, &"x".repeat(2048));
            let diff = viewer.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Hosts {loc:?} card {width}px, review {diff}px, {actions} disabled buttons");
            assert!(width <= 728);
            assert!(diff <= 410);
            let weak = card.downgrade();
            drop(card);
            assert!(weak.upgrade().is_none());
        }
    });
}
