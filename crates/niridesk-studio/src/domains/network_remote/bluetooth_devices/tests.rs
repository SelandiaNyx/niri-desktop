//! Native, bilingual controls against an in-memory preview. Exercise
//! actual dialog delivery, stale responses, unsupported rows and cleanup
//! without activating a Bluetooth manager or passing around credentials.

use super::*;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::{BluetoothAdapterInfo, BluetoothDeviceInfo};
use std::time::{Duration, Instant};

const ACTIONS: [Action; 9] = [
    Action::Power(true),
    Action::Power(false),
    Action::Scan,
    Action::Connect,
    Action::Disconnect,
    Action::Pair,
    Action::Trust(true),
    Action::Trust(false),
    Action::Forget,
];

fn radio(index: u8) -> BluetoothAdapterInfo {
    BluetoothAdapterInfo {
        object_path: format!("/org/bluez/hci{index}"),
        address: format!("02:10:11:12:13:0{index}"),
        alias: "<same> & radio".into(),
        powered: index == 2,
        discovering: false,
    }
}

fn peer() -> BluetoothDeviceInfo {
    BluetoothDeviceInfo {
        object_path: "/org/bluez/hci2/dev_02_20_21_22_23_24".into(),
        address: "02:20:21:22:23:24".into(),
        name: "<same> & peer".into(),
        icon: String::new(),
        paired: true,
        trusted: false,
        connected: false,
        battery_percent: Some(67),
    }
}

fn find<T: IsA<gtk4::Widget>>(parent: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut result = vec![];
    let mut cursor = parent.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        if let Ok(target) = child.clone().downcast::<T>() {
            result.push(target);
        } else {
            result.extend(find(&child));
        }
    }
    result
}

fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    let main = glib::MainContext::default();
    while !ready() {
        assert!(Instant::now() < end);
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn assert_fits(view: &impl IsA<gtk4::Widget>) {
    let width = view.measure(gtk4::Orientation::Horizontal, -1).0;
    assert!(width <= 728, "minimum width {width}");
}

#[test]
fn action_effects_and_recovery_are_monolingual() {
    for loc in UiLocale::ALL {
        let check = |text| validate_single_language_copy(loc, text).unwrap();
        for action in ACTIONS {
            check(copy::title(loc, action));
            check(copy::effect(loc, action));
            for reversible in [false, true] {
                check(copy::verified(loc, action, reversible));
            }
            if let Some(warning) = copy::consent(loc, action) {
                check(warning);
            }
        }
        use Issue::*;
        for why in [
            Unavailable,
            Permission,
            Session,
            Incomplete,
            Busy,
            Changed,
            PowerOff,
            Occupied,
            ProtectedInput,
            UnknownInput,
            Blocked,
            PairFirst,
            ScanFirst,
            Discovering,
            Cancelled,
            Authentication,
            Unsupported,
            Failed,
            Timeout,
            Unverified,
        ] {
            check(copy::issue(loc, why));
        }
    }
}

#[test]
fn preview_two_radios_and_long_names_are_plain_compact_and_released() {
    crate::run_on_adw_test_thread(|| {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            StudioTab::NetworkRemote,
        );
        let (runtime, initial) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let card = build_bluetooth_card(&runtime, &initial, &coord, loc);
            let weak = card.downgrade();
            assert_fits(&card);
            let refresh = find::<gtk4::Button>(&card)
                .into_iter()
                .find(|b| b.icon_name().as_deref() == Some("view-refresh-symbolic"))
                .unwrap();
            assert!(!refresh.is_sensitive());
            assert!(find::<gtk4::Switch>(&card).is_empty());
            drop(refresh);
            drop(card);
            assert!(weak.upgrade().is_none());
            for index in [1, 2] {
                let mut adapter = radio(index);
                if index == 1 {
                    adapter.alias.clear();
                }
                let header = adapter_controls::heading(&adapter, loc);
                let fields = find::<gtk4::Label>(&header);
                assert!(
                    fields.iter().any(|l| l.has_css_class("nd-user-content")
                        && l.text().contains(&adapter.address))
                );
                assert!(fields.iter().all(|l| !l.uses_markup()));
                assert_fits(&header);
            }
            let mut item = peer();
            for name in ["".to_owned(), "<same> & peripheral".repeat(20)] {
                item.name = name;
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row.append(&device_rows::details(&item, loc));
                for action in device_rows::choices(&item) {
                    row.append(&button(copy::title(loc, action)));
                }
                assert_fits(&row);
                let labels = find::<gtk4::Label>(&row);
                assert!(
                    labels
                        .iter()
                        .any(|l| l.text() == item.address && l.has_css_class("nd-user-content"))
                );
                assert!(labels.iter().any(|l| l.text().contains("67%")));
            }
            item.connected = true;
            assert_eq!(device_rows::choices(&item), [Action::Disconnect]);
            item.paired = false;
            assert!(device_rows::choices(&item).is_empty());
            item.connected = false;
            assert_eq!(device_rows::choices(&item), [Action::Pair]);
            eprintln!("BLUEZ_PREVIEW_GTK_COMPLETED");
        }
    });
}

#[test]
fn power_switch_is_per_adapter_and_cannot_display_an_unconfirmed_value() {
    crate::run_on_adw_test_thread(|| {
        let window = libadwaita::Window::builder().default_width(640).build();
        window.present();
        for loc in UiLocale::ALL {
            for saved in [false, true] {
                for restriction in [Some(Issue::Occupied), None] {
                    let calls = Rc::new(Cell::new(0));
                    let count = calls.clone();
                    let toggle =
                        adapter_controls::power_control(saved, loc, restriction, move || {
                            count.set(count.get() + 1)
                        });
                    toggle.set_active(!saved);
                    assert_eq!(calls.get(), 0);
                    window.set_content(Some(&toggle));
                    until(|| toggle.is_mapped());
                    toggle.set_active(!saved);
                    assert_eq!(calls.get(), usize::from(restriction.is_none()));
                    assert_eq!(toggle.is_active(), saved);
                    assert_eq!(toggle.state(), saved);
                    window.set_content(None::<&gtk4::Widget>);
                    toggle.set_active(!saved);
                    assert_eq!(calls.get(), usize::from(restriction.is_none()));
                }
            }
            eprintln!("BLUEZ_POWER_GTK_COMPLETED");
        }
        window.destroy();
    });
}

#[test]
fn dialog_names_both_endpoints_requires_default_off_consent_and_delivers_once() {
    crate::run_on_adw_test_thread(|| {
        let window = libadwaita::Window::builder()
            .default_width(650)
            .default_height(620)
            .build();
        let parent = gtk4::Button::new();
        window.set_content(Some(&parent));
        window.present();
        until(|| parent.is_mapped());
        for loc in UiLocale::ALL {
            let prompt = confirm::Prompt::default();
            for (i, action) in ACTIONS.into_iter().enumerate() {
                let adapter = radio(2);
                let peer = peer();
                let device = (!matches!(action, Action::Power(_) | Action::Scan)).then_some(&peer);
                let undo = matches!(action, Action::Trust(false) | Action::Power(false));
                let (dialog, guard) = confirm::Details {
                    adapter: &adapter,
                    device,
                    action,
                    input: true,
                }
                .dialog(loc, undo);
                let delivered = Rc::new(Cell::new(0));
                let count = delivered.clone();
                let needs_consent = copy::consent(loc, action).is_some();
                assert_eq!(guard.ready(), !needs_consent);
                prompt.bind(&dialog, move |response| {
                    if response == "confirm" && guard.ready() {
                        count.set(count.get() + 1);
                    }
                });
                dialog.present(Some(&parent));
                until(|| dialog.is_mapped() && window.visible_dialog().is_some());
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response(), "cancel");
                assert!(!dialog.is_heading_use_markup() && !dialog.is_body_use_markup());
                assert_fits(&dialog);
                let labels = find::<gtk4::Label>(&dialog);
                for text in [&adapter.alias, &adapter.address]
                    .into_iter()
                    .chain(device.into_iter().flat_map(|p| [&p.name, &p.address]))
                {
                    assert!(
                        labels.iter().any(
                            |l| l.text() == text.as_str() && l.has_css_class("nd-user-content")
                        )
                    );
                }
                assert_eq!(dialog.is_response_enabled("confirm"), !needs_consent);
                if needs_consent {
                    let check = find::<gtk4::CheckButton>(&dialog).pop().unwrap();
                    for active in [true, false, true] {
                        check.set_active(active);
                        assert_eq!(dialog.is_response_enabled("confirm"), active);
                    }
                }
                let apply = i % 3 != 0;
                let text = if apply {
                    copy::title(loc, action)
                } else {
                    tr(loc, "取消", "Cancel")
                };
                find::<gtk4::Button>(&dialog)
                    .into_iter()
                    .find(|b| b.label().as_deref() == Some(text))
                    .unwrap()
                    .emit_clicked();
                until(|| window.visible_dialog().is_none());
                dialog.emit_by_name::<()>("response", &[&"confirm"]);
                assert_eq!(delivered.get(), usize::from(apply));
            }
            // Closing the view, replacing its review or an unexpected
            // response must never apply an old request.
            let stale = libadwaita::AlertDialog::builder().build();
            let next = libadwaita::AlertDialog::builder().build();
            prompt.bind(&stale, |_| panic!("stale response"));
            prompt.bind(&next, |_| panic!("withdrawn response"));
            stale.emit_by_name::<()>("response", &[&"confirm"]);
            prompt.withdraw();
            next.emit_by_name::<()>("response", &[&"confirm"]);
            let weak = next.downgrade();
            drop(next);
            assert!(weak.upgrade().is_none());
            eprintln!("BLUEZ_REVIEW_GTK_COMPLETED");
        }
        window.destroy();
    });
}
