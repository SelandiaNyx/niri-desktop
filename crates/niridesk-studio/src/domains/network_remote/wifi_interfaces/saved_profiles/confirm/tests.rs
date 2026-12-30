//! Synthetic saved network and tunnel reviews for both supported locales.
//! Only public display metadata is constructed. Widget responses cannot
//! obtain a NetworkManager target or call its mutation API.

use super::super::super::{
    prompt::Prompt,
    review_tests::{Host, button, find},
};
use super::*;
use std::{cell::Cell, rc::Rc};

fn sample(kind: &str, active: bool) -> NmSavedConnection {
    NmSavedConnection {
        name: "<Shared>\u{202E} network".into(),
        uuid: "00000000-0000-4000-8000-000000000001".into(),
        conn_type: kind.into(),
        device: (kind == "wireguard" && active).then(|| "lab-tunnel".into()),
        is_vpn_or_tunnel: matches!(kind, "vpn" | "wireguard"),
        state: active.then(|| "activated".into()),
        is_active: active,
        autoconnect: false,
    }
}

fn details(summary: &NmSavedConnection, action: Action) -> Details<'_> {
    Details {
        summary,
        action,
        shared: true,
        primary: false,
        via: (!matches!(action, Action::Automatic(_))).then_some("lab-uplink"),
        wireless: None,
        roaming: None,
        open: false,
    }
}

#[test]
fn vpn_and_wireguard_confirm_the_selected_profile_and_distinct_interfaces() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            for kind in ["vpn", "wireguard"] {
                for (action, undo, apply) in [
                    (Action::Connect, false, true),
                    (Action::Disconnect, false, false),
                    (Action::Disconnect, true, true),
                    (Action::Connect, true, true),
                ] {
                    let active = action == Action::Disconnect;
                    let summary = sample(kind, active);
                    let (dialog, consent) = details(&summary, action).dialog(loc, undo);
                    let delivered = Rc::new(Cell::new(0));
                    let hits = delivered.clone();
                    let prompt = Prompt::default();
                    prompt.bind(&dialog, None, move |answer| {
                        if answer == "confirm" && consent.ready() {
                            hits.set(hits.get() + 1);
                        }
                    });
                    host.show(&dialog);
                    assert!(find::<gtk4::PasswordEntry>(&dialog).is_empty());
                    assert!(dialog.is_response_enabled("confirm"));
                    assert_eq!(
                        dialog.heading().as_deref(),
                        Some(format::title(loc, action, undo))
                    );
                    assert_eq!(dialog.body(), format::impact(loc, action, active, true));
                    let extra = dialog.extra_child().unwrap();
                    let labels = find::<gtk4::Label>(&extra);
                    assert!(
                        labels
                            .iter()
                            .any(|v| v.text() == connection_type_label(kind, loc))
                    );
                    assert!(
                        labels
                            .iter()
                            .all(|v| !v.text().contains('\u{202E}') && !v.uses_markup())
                    );
                    let ids = labels
                        .iter()
                        .filter(|v| v.has_css_class("nd-user-content"))
                        .map(|v| v.text().to_string())
                        .collect::<Vec<_>>();
                    assert!(ids.contains(&format!("<Shared> network\n{}", summary.uuid)));
                    assert!(ids.contains(&"lab-uplink".into()));
                    assert_eq!(
                        ids.contains(&"lab-tunnel".into()),
                        active && kind == "wireguard"
                    );
                    if active {
                        assert_eq!(
                            dialog.response_appearance("confirm"),
                            libadwaita::ResponseAppearance::Destructive
                        );
                    }
                    let answer = if !apply {
                        tr(loc, "取消", "Cancel")
                    } else if undo {
                        tr(loc, "撤销", "Undo")
                    } else {
                        tr(loc, "应用", "Apply")
                    };
                    button(&dialog, answer).emit_clicked();
                    host.dismissed();
                    dialog.emit_by_name::<()>("response", &[&"confirm"]);
                    assert_eq!(delivered.get(), usize::from(apply));
                }
            }
            eprintln!("TUNNEL_REVIEW_GTK_COMPLETED");
        }
    });
}

#[test]
fn roaming_consent_resets_on_undo_and_pinned_reviews_identify_the_actual_ap() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            let summary = sample("802-11-wireless", false);
            for (count, undo) in [(1, false), (2, true)] {
                let mut display = details(&summary, Action::Connect);
                display.open = true;
                display.roaming = Some(("Shared", count));
                let (dialog, consent) = display.dialog(loc, undo);
                host.show(&dialog);
                let extra = dialog.extra_child().unwrap();
                assert!(find::<gtk4::DropDown>(&extra).is_empty());
                let checks = find::<gtk4::CheckButton>(&extra);
                assert_eq!(checks.len(), 2);
                assert!(!consent.ready() && !dialog.is_response_enabled("confirm"));
                checks[1].set_active(true);
                assert!(!consent.ready() && !dialog.is_response_enabled("confirm"));
                checks[0].set_active(true);
                assert!(consent.ready() && dialog.is_response_enabled("confirm"));
                button(&dialog, tr(loc, "取消", "Cancel")).emit_clicked();
                host.dismissed();
            }
            for bssid in ["02:00:00:00:01:22", "02:00:00:00:01:23"] {
                let mut display = details(&summary, Action::Connect);
                display.wireless = Some(("Shared", bssid));
                let (dialog, consent) = display.dialog(loc, false);
                host.show(&dialog);
                assert!(consent.ready());
                assert!(
                    find::<gtk4::Label>(&dialog.extra_child().unwrap())
                        .iter()
                        .any(|v| v.has_css_class("nd-user-content")
                            && v.text() == format!("Shared\n{bssid}"))
                );
                button(&dialog, tr(loc, "取消", "Cancel")).emit_clicked();
                host.dismissed();
            }
            eprintln!("AP_REVIEW_GTK_COMPLETED");
        }
    });
}

#[test]
fn automatic_reviews_distinguish_public_and_private_scope_without_claiming_a_reconnect() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for active in [false, true] {
                let summary = sample("wireguard", active);
                for shared in [false, true] {
                    let action = Action::Automatic(true);
                    let mut display = details(&summary, action);
                    display.shared = shared;
                    let (dialog, consent) = display.dialog(loc, true);
                    assert_eq!(dialog.body(), format::impact(loc, action, active, shared));
                    let extra = dialog.extra_child().unwrap();
                    assert!(
                        !find::<gtk4::Label>(&extra)
                            .iter()
                            .any(|v| v.text() == "lab-uplink")
                    );
                    assert!(consent.ready());
                    assert!(find::<gtk4::PasswordEntry>(&extra).is_empty());
                }
            }
        }
    });
}
