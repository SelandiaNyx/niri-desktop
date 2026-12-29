//! Wireless Peripheral Batteries card sync and row rendering for `Quick Control Deck`.
//!
//! - **What this file owns**: `sync_wireless_batteries`, `compute_wireless_batteries_signature`,
//!   and `build_wireless_battery_device_row`.
//! - **Safety invariants**: Uses `Cell<Option<u64>>` signature caching, sanitizes device names
//!   against control/Bidi chars while keeping `.nd-user-content`, and clamps percentages to
//!   `0..=100` once before updating both the text label and progress bar.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{WirelessBatteryDevice, WirelessChargingState};
use tokio::sync::mpsc::UnboundedSender;

use super::ConnectivitySection;
use super::drawers::sanitize_device_display_name;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::{send_open_studio_card, set_accessible_tooltip};
use crate::surfaces::{clear_box_children, resolve_first_available_icon};

impl ConnectivitySection {
    pub(super) fn sync_wireless_batteries(&self, model: &ShellModel, loc: UiLocale) {
        let devices = &model.wireless_batteries.devices;
        self.wireless_card.set_visible(!devices.is_empty());
        if devices.is_empty() {
            if self.wireless_sig.get().is_some() {
                self.wireless_sig.set(None);
                clear_box_children(&self.wireless_list_box);
            }
            return;
        }

        let wireless_sig = compute_wireless_batteries_signature(devices, loc);
        if self.wireless_sig.get() != Some(wireless_sig) {
            self.wireless_sig.set(Some(wireless_sig));
            clear_box_children(&self.wireless_list_box);
            for dev in devices {
                self.wireless_list_box
                    .append(&build_wireless_battery_device_row(dev, loc, &self.ui_tx));
            }
        }
    }
}

pub(in crate::surfaces::quick_deck) fn compute_wireless_batteries_signature(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    devices.len().hash(&mut h);
    for dev in devices {
        dev.id.hash(&mut h);
        dev.name.hash(&mut h);
        dev.kind.hash(&mut h);
        dev.source.hash(&mut h);
        dev.percent.map(|p| p.min(100)).hash(&mut h);
        dev.charging_state.hash(&mut h);
        dev.level.hash(&mut h);
        dev.needs_udev_permission.hash(&mut h);
    }
    h.finish()
}

fn wireless_charging_badge_label(
    state: WirelessChargingState,
    loc: UiLocale,
) -> Option<&'static str> {
    match state {
        WirelessChargingState::Charging => Some(tr(loc, "充电中", "Charging")),
        WirelessChargingState::Full => Some(tr(loc, "已充满", "Full")),
        WirelessChargingState::Discharging
        | WirelessChargingState::NotCharging
        | WirelessChargingState::Unknown => None,
    }
}

fn build_wireless_battery_device_row(
    dev: &WirelessBatteryDevice,
    loc: UiLocale,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        dev.kind.icon_name(),
        "battery-good-symbolic",
    ]));
    icon.set_pixel_size(16);
    icon.set_valign(gtk4::Align::Center);
    top.append(&icon);

    let clean_name = sanitize_device_display_name(&dev.name);
    let name_lbl = gtk4::Label::new(Some(&clean_name));
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(24);
    name_lbl.set_tooltip_text(Some(&clean_name));
    top.append(&name_lbl);

    if let Some(raw_pct) = dev.percent {
        let pct = raw_pct.min(100);
        if let Some(badge_txt) = wireless_charging_badge_label(dev.charging_state, loc) {
            let badge = gtk4::Label::new(Some(badge_txt));
            badge.add_css_class("nd-keycap");
            badge.set_valign(gtk4::Align::Center);
            top.append(&badge);
        }

        let pct_lbl = gtk4::Label::new(Some(&format!("{pct}%")));
        pct_lbl.add_css_class("nd-tabular");
        pct_lbl.add_css_class("nd-telemetry-value");
        pct_lbl.set_valign(gtk4::Align::Center);
        if pct <= 10 {
            pct_lbl.add_css_class("nd-caption");
            pct_lbl.add_css_class("error");
        } else if pct <= 20 {
            pct_lbl.add_css_class("nd-badge-warn");
        }
        top.append(&pct_lbl);
        row.append(&top);

        let bar = gtk4::ProgressBar::new();
        bar.set_fraction(f64::from(pct) / 100.0);
        bar.set_hexpand(true);
        row.append(&bar);
    } else if let Some(level) = dev.level {
        let (zh, en) = level.labels();
        let label = gtk4::Label::new(Some(tr(loc, zh, en)));
        label.add_css_class("nd-caption");
        top.append(&label);
        row.append(&top);
    } else if dev.needs_udev_permission {
        let perm_btn = gtk4::Button::with_label(tr(loc, "查看访问状态", "View access"));
        perm_btn.add_css_class("nd-action-btn");
        perm_btn.add_css_class("nd-caps-banner");
        perm_btn.set_cursor_from_name(Some("pointer"));
        perm_btn.set_valign(gtk4::Align::Center);
        set_accessible_tooltip(
            &perm_btn,
            tr(
                loc,
                "在设置中心查看外设电量与访问状态",
                "View device battery and access in Studio",
            ),
        );
        {
            let tx = ui_tx.clone();
            perm_btn.connect_clicked(move |_| {
                send_open_studio_card(&tx, StudioTab::PerformanceGaming, "perf-wireless-battery");
            });
        }
        top.append(&perm_btn);
        row.append(&top);
    } else {
        let unk_lbl = gtk4::Label::new(Some("--%"));
        unk_lbl.add_css_class("nd-caption");
        unk_lbl.add_css_class("nd-tabular");
        unk_lbl.set_valign(gtk4::Align::Center);
        top.append(&unk_lbl);
        row.append(&top);
    }

    if !dev.needs_udev_permission {
        row.set_cursor_from_name(Some("pointer"));
        row.set_focusable(true);
        set_accessible_tooltip(
            &row,
            tr(
                loc,
                "在设置中心查看外设电量",
                "View peripheral batteries in Studio",
            ),
        );
        let tx = ui_tx.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |_, _, _, _| {
            send_open_studio_card(&tx, StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
        row.add_controller(click);
        let tx_key = ui_tx.clone();
        let key_ctl = gtk4::EventControllerKey::new();
        key_ctl.connect_key_pressed(move |_, keyval, _, _| {
            if matches!(
                keyval,
                gdk4::Key::Return | gdk4::Key::KP_Enter | gdk4::Key::space
            ) {
                send_open_studio_card(
                    &tx_key,
                    StudioTab::PerformanceGaming,
                    "perf-wireless-battery",
                );
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        row.add_controller(key_ctl);
    }

    row
}
