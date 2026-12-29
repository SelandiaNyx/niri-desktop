//! Home displays a passive battery summary and a link to more details.
//! Device names are untrusted. A missing percentage says nothing about
//! udev, daemon settings, or whether the receiver has a battery at all.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::probe_wireless_battery_snapshot;

use super::super::health_render::WirelessChipSyncFn;
use super::sanitize::format_wireless_devices;
use crate::domains::{DomainCoordinator, make_pill_button, safe_icon};
use crate::runtime::StudioRuntime;

pub(super) fn attach_wireless_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    ov_body: &gtk4::Box,
    on_wireless_snapshot: WirelessChipSyncFn,
    loc: UiLocale,
) {
    let strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    strip.add_css_class("nd-autofix-banner");
    strip.set_visible(false);
    let icon = safe_icon(Some("battery-good-symbolic"), "dialog-information-symbolic");
    icon.set_pixel_size(18);
    icon.add_css_class("nd-autofix-icon");
    let title = gtk4::Label::new(Some(tr(
        loc,
        "部分外设暂未报告电量",
        "Some peripherals have no battery reading",
    )));
    title.add_css_class("nd-nav-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_hexpand(true);

    let hub = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    hub.set_valign(gtk4::Align::Center);
    let jump = coord.clone();
    hub.connect_clicked(move |_| {
        jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
    });
    strip.append(&icon);
    strip.append(&title);
    strip.append(&hub);
    ov_body.append(&strip);

    // One task per page instance. Only this instance's weak strip may
    // publish to its summary chip after navigation or a complete refresh.
    let strip = strip.downgrade();
    let rt = runtime.clone();
    let work = coord.clone();
    coord.on_hydrated_once(move || {
        let strip = strip.clone();
        let notify = on_wireless_snapshot.clone();
        work.spawn_scoped(
            &rt,
            async { probe_wireless_battery_snapshot(None).await },
            move |snap| {
                let Some(strip) = strip.upgrade() else { return };
                notify(&snap);
                let names: Vec<_> = snap
                    .devices
                    .iter()
                    .filter(|d| !d.has_reading())
                    .map(|d| d.name.as_str())
                    .take(3)
                    .collect();
                strip.set_visible(!names.is_empty());
                strip.set_tooltip_text(format_wireless_devices(&names).as_deref());
            },
        );
    });
}
