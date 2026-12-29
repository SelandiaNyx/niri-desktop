//! Bilingual battery card copy and detached-widget rendering fixtures.
//! No runtime probes or external device commands.

use super::{
    copy::*, layout::build_card_layout, render_wireless_battery_snapshot, widgets::WeakCardWidgets,
};
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::WirelessBatterySnapshot;

#[test]
fn passive_battery_labels_are_localized_and_explain_manual_wake() {
    for loc in UiLocale::ALL {
        for label in [
            card_title(loc),
            card_subtitle(loc),
            probing_badge_copy(loc),
            devices_group_title(loc),
            devices_probing_caption(loc),
            refresh_button_label(loc),
            upower_probing_badge(loc),
            unreported_group_title(loc),
            open_controls(loc),
            controls_hint(loc),
        ] {
            niridesk_design::validate_single_language_copy(loc, label).unwrap();
            assert!(!label.contains("65-niridesk"));
        }
        assert!(controls_hint(loc).contains(if loc == UiLocale::ZhCn {
            "唤醒"
        } else {
            "wake"
        }));
    }
}

#[test]
fn peripheral_battery_private_widget_snapshot_lifetime() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let handles = build_card_layout(loc);
            let overlay = gtk4::Overlay::new();
            let coord = crate::domains::DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                niridesk_ipc::StudioTab::PerformanceGaming,
            );
            let (runtime, _) = crate::runtime::StudioRuntime::initialize_fast(true).unwrap();
            super::kernel::bind(&runtime, &coord, &handles.kernel, loc);
            let row = handles.kernel.first_child().unwrap();
            assert!(!row.last_child().unwrap().is_sensitive());
            let weak = WeakCardWidgets::from_handles(&handles);
            render_wireless_battery_snapshot(
                &weak.upgrade_for_render().unwrap(),
                &WirelessBatterySnapshot::default(),
                loc,
            );
            let coarse = niridesk_sys::upower_properties_to_device(
                "/org/freedesktop/UPower/devices/mouse_1",
                5,
                true,
                false,
                &"Mouse".repeat(80),
                "",
                Some(75.0),
                2,
                "",
                "",
                7,
            )
            .unwrap();
            assert_eq!(coarse.percent, None);
            let snapshot = WirelessBatterySnapshot {
                devices: vec![coarse],
                upower_available: true,
                ..Default::default()
            };
            render_wireless_battery_snapshot(&weak.upgrade_for_render().unwrap(), &snapshot, loc);
            let badge = handles
                .devices_list
                .first_child()
                .unwrap()
                .last_child()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            assert_eq!(
                badge.text().as_str(),
                if loc == UiLocale::ZhCn {
                    "电量较高"
                } else {
                    "High"
                }
            );
            assert!(handles.summary_badge.text().contains("1 / 1"));
            let width = handles.card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Peripheral battery {loc:?} width {width}");
            assert!(width <= 728);
            assert!(!handles.unreported_box.is_visible());
            drop(handles);
            assert!(weak.upgrade_for_render().is_none());
        }
    });
}
