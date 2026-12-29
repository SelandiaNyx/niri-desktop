//! Copy and unmapped preview checks. No credentials, system bus, device or
//! connection are required. The preview must not even schedule discovery.

use super::*;
use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::StudioTab;

const LOCALES: [(UiLocale, DesignLocale); 2] = [
    (UiLocale::ZhCn, DesignLocale::ZhCn),
    (UiLocale::EnUs, DesignLocale::EnUs),
];

#[test]
fn scopes_changes_and_unverified_results_have_distinct_localized_messages() {
    use DnsIssue::*;
    for (loc, design) in LOCALES {
        let check = |text: &str| {
            assert!(!text.trim().is_empty());
            assert_eq!(
                validate_single_language_copy(design, text),
                Ok(()),
                "{text}"
            );
        };
        check(copy::choose(loc));
        for issue in [
            Unavailable,
            Unsupported,
            Ambiguous,
            Complex,
            Manual,
            Unknown,
            Session,
            Remote,
            Permission,
            Unsaved,
            Changed,
            Busy,
            Unchanged,
            Cancelled,
            Failed,
            Timeout,
            Unverified,
        ] {
            check(copy::issue(issue, loc));
        }
        let mut titles = std::collections::HashSet::new();
        for scope in DnsScope::ALL {
            check(copy::scope(scope, loc));
            for undo in [false, true] {
                let title = copy::title(scope, undo, loc);
                check(title);
                assert!(titles.insert(title));
                check(copy::success(scope, undo, loc));
            }
        }
        assert_ne!(
            copy::success(DnsScope::Live, false, loc),
            copy::success(DnsScope::Live, true, loc)
        );
        assert_ne!(copy::issue(Changed, loc), copy::issue(Unverified, loc));
    }
}

#[test]
fn preview_has_no_target_no_writable_presets_no_refresh_and_releases_widgets() {
    fn inspect(widget: &gtk4::Widget, found: &mut usize) {
        if let Some(dropdown) = widget.downcast_ref::<gtk4::DropDown>() {
            assert!(dropdown.has_css_class("nd-user-content"));
            assert_eq!(dropdown.selected(), 0);
            assert_eq!(dropdown.model().unwrap().n_items(), 1);
            assert!(!dropdown.is_sensitive());
            *found += 1;
            return;
        }
        if let Some(button) = widget.downcast_ref::<gtk4::Button>() {
            assert!(!button.is_sensitive());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            inspect(&current, found);
        }
    }
    crate::run_on_adw_test_thread(|| {
        let overlay = libadwaita::ToastOverlay::new();
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(overlay, host.clone(), StudioTab::NetworkRemote);
        let (rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for (loc, _) in LOCALES {
            let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            let hooks = NetSyncHooks::default();
            let handle = build_interfaces_and_dns_section(&body, &rt, &coord, &hooks, loc);
            assert!(handle.borrow().is_none() && hooks.refresh_interfaces.borrow().is_none());
            assert!(body.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            let mut count = 0;
            inspect(body.upcast_ref(), &mut count);
            assert_eq!(count, 1);
            let weak = body.downgrade();
            drop(body);
            assert!(weak.upgrade().is_none());
            eprintln!("DNS_PREVIEW_GTK_COMPLETED");
        }
    });
}
