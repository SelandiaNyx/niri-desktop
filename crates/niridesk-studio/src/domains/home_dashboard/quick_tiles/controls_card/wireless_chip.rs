//! Header wireless peripheral battery chip for Home Card 2 (`"home-quick"`).
//!
//! - **Owns**: `build_wireless_chip` returning the header pill button and its decoupled
//!   [`WirelessChipSyncFn`] updater.
//! - **Does NOT own**: Pure device selection/classification (`models_and_classify.rs`) or
//!   wireless battery probing (`niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Captures a `glib::WeakRef<gtk4::Button>` inside
//!   `sync_wireless_chip` to prevent strong reference cycles; sanitizes untrusted raw peripheral
//!   names before display while keeping `.nd-user-content`; clamps displayed percentage to `0..=100`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::WirelessBatterySnapshot;

use super::super::models_and_classify::build_wireless_chip_view;
use super::display_sanitize::{WIRELESS_NAME_MAX_CHARS, sanitize_display_text};
use crate::domains::home_dashboard::auto_fixes::WirelessChipSyncFn;
use crate::domains::{
    DomainCoordinator, configure_ellipsize, safe_icon, set_badge_state, set_pointer,
};

/// Build the header wireless battery pill button and its cycle-free sync callback.
pub(super) fn build_wireless_chip(
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Button, WirelessChipSyncFn) {
    let wireless_chip_btn = gtk4::Button::new();
    wireless_chip_btn.add_css_class("nd-pill-btn");
    wireless_chip_btn.set_valign(gtk4::Align::Center);
    wireless_chip_btn.set_visible(false);
    wireless_chip_btn.set_tooltip_text(Some(tr(
        loc,
        "前往无线外设电量中心查看全部无线设备电量",
        "Open Wireless Device Batteries",
    )));
    set_pointer(&wireless_chip_btn);
    {
        let coord_jump = coord.clone();
        wireless_chip_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }

    let chip_weak = wireless_chip_btn.downgrade();
    let sync_wireless_chip: WirelessChipSyncFn = Rc::new(move |snap: &WirelessBatterySnapshot| {
        let Some(chip_w) = chip_weak.upgrade() else {
            return;
        };
        if let Some(view) = build_wireless_chip_view(&snap.devices, loc) {
            let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let icon = safe_icon(Some(view.icon_name), "battery-good-symbolic");
            icon.set_pixel_size(14);
            chip_box.append(&icon);

            if let Some(ref raw_name) = view.raw_device_name {
                let safe_name = sanitize_display_text(raw_name, WIRELESS_NAME_MAX_CHARS);
                if !safe_name.is_empty() {
                    let name_lbl = gtk4::Label::new(Some(&safe_name));
                    name_lbl.add_css_class("nd-caption");
                    name_lbl.add_css_class("nd-user-content");
                    configure_ellipsize(&name_lbl, 20);
                    chip_box.append(&name_lbl);
                }
            } else if let Some(ref loc_lbl) = view.localized_label {
                let sum_lbl = gtk4::Label::new(Some(loc_lbl));
                sum_lbl.add_css_class("nd-caption");
                chip_box.append(&sum_lbl);
            }

            let pct_badge = gtk4::Label::new(None);
            set_badge_state(
                &pct_badge,
                view.badge_kind,
                &format!("{}%", view.pct.min(100)),
            );
            pct_badge.add_css_class("nd-badge-inline");
            pct_badge.add_css_class("nd-tabular");
            chip_box.append(&pct_badge);

            chip_w.set_child(Some(&chip_box));
            chip_w.set_visible(true);
        } else if let Some((device, level)) = snap
            .devices
            .iter()
            .filter_map(|d| d.level.map(|level| (d, level)))
            .min_by_key(|(_, level)| *level)
        {
            // A coarse reading has no trustworthy percentage. Retain the
            // existing pill while showing the reported level without a bar.
            use crate::domains::BadgeKind;
            use niridesk_sys::WirelessBatteryLevel::*;
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let icon = safe_icon(Some(device.kind.icon_name()), "battery-good-symbolic");
            icon.set_pixel_size(14);
            row.append(&icon);
            let label = gtk4::Label::new(None);
            let (zh, en) = level.labels();
            let kind = match level {
                Critical => BadgeKind::Err,
                Low => BadgeKind::Warn,
                _ => BadgeKind::Ok,
            };
            set_badge_state(&label, kind, tr(loc, zh, en));
            label.add_css_class("nd-badge-inline");
            row.append(&label);
            chip_w.set_child(Some(&row));
            chip_w.set_visible(true);
        } else {
            chip_w.set_visible(false);
        }
    });

    (wireless_chip_btn, sync_wireless_chip)
}
