//! Broadway / nested display check. The read-only runtime and synthetic
//! interface rows never consult a host bus, netdev or NetworkManager.

use super::super::super::vpn_proxy_hosts::vpn_card::render_wireguard_interfaces;
use super::*;
use libadwaita::prelude::AlertDialogExt;
use niridesk_ipc::StudioTab;
use niridesk_sys::WireGuardInterfaceInfo;

fn widgets(parent: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut result = vec![];
    let mut cursor = parent.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        result.extend(widgets(&child));
        result.push(child);
    }
    result
}

#[test]
fn both_cards_preview_without_network_access_and_release_callbacks() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::NetworkRemote,
        );
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for (primary, open) in [(false, false), (true, false), (false, true)] {
                let dialog = libadwaita::AlertDialog::builder().build();
                let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                dialog.add_response("confirm", tr(loc, "确认", "Confirm"));
                let consent = confirm::Consent::new(&dialog, &extra, loc, primary, open, None);
                let check = widgets(&extra)
                    .into_iter()
                    .find_map(|w| w.downcast::<gtk4::CheckButton>().ok());
                assert_eq!(check.is_some(), primary || open);
                assert_eq!(consent.ready(), !primary && !open);
                assert_eq!(dialog.is_response_enabled("confirm"), !primary && !open);
                if let Some(check) = check {
                    check.set_active(true);
                    assert!(dialog.is_response_enabled("confirm"));
                    check.set_active(false);
                    assert!(!dialog.is_response_enabled("confirm"));
                    let weak = dialog.downgrade();
                    drop(dialog);
                    assert!(weak.upgrade().is_none());
                }
            }
            let dialog = libadwaita::AlertDialog::builder().build();
            dialog.add_response("confirm", tr(loc, "确认", "Confirm"));
            let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let radio =
                confirm::Consent::new(&dialog, &extra, loc, false, true, Some(("Office", 2)));
            let checks: Vec<_> = widgets(&extra)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::CheckButton>().ok())
                .collect();
            assert_eq!(checks.len(), 2);
            assert!(widgets(&extra).iter().all(|w| !w.is::<gtk4::DropDown>()));
            assert!(
                widgets(&extra)
                    .iter()
                    .any(|w| w.has_css_class("nd-user-content"))
            );
            assert!(!radio.ready());
            assert!(!dialog.is_response_enabled("confirm"));
            checks[0].set_active(true);
            assert!(!radio.ready());
            checks[1].set_active(true);
            assert!(radio.ready() && dialog.is_response_enabled("confirm"));
            checks[0].set_active(false);
            assert!(!radio.ready() && !dialog.is_response_enabled("confirm"));
            drop(checks);
            drop(extra);
            assert!(!radio.ready());
            for tunnels in [false, true] {
                let hooks = NetSyncHooks::default();
                let card = build(&runtime, &coord, &hooks, loc, tunnels);
                let weak = card.downgrade();
                let w = card.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(w <= 728, "minimum width {w}");
                let mut count = 0;
                for btn in widgets(&card)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk4::Button>().ok())
                {
                    assert!(!btn.is_sensitive());
                    count += 1;
                }
                assert_eq!(count, 2);
                assert!(
                    hooks.refresh_vpn.borrow().is_none()
                        && hooks.refresh_profiles.borrow().is_none()
                );
                drop(card);
                assert!(weak.upgrade().is_none());
            }
            let list = build_list();
            let inputs = ["up", "down", "unknown"].map(|state| WireGuardInterfaceInfo {
                interface: "proxy\u{202E}link".into(),
                operstate: state.into(),
                traffic: Some((0, u64::MAX)),
            });
            render_wireguard_interfaces(&list, &inputs, loc);
            let labels: Vec<_> = widgets(&list)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                .collect();
            assert!(
                labels
                    .iter()
                    .all(|label| !label.text().contains('\u{202E}'))
            );
            assert_eq!(
                labels
                    .iter()
                    .filter(|label| label.has_css_class("nd-user-content"))
                    .count(),
                3
            );
            assert!(
                labels
                    .iter()
                    .any(|label| label.text() == tr(loc, "状态未知", "Unknown"))
            );
            assert!(list.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            eprintln!("NM_PROFILE_PREVIEW_GTK_COMPLETED");
        }
    });
}
