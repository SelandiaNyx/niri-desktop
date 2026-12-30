//! Render cached APs without merging identical SSIDs from different
//! adapters or radios. Additional results are revealed in small batches.
//! A row only opens a review. It never contains a password field.

use super::super::{
    helpers::{clear_list_after, security_badge_str},
    saved_profiles::issue,
    wifi_actions::WirelessCard,
};
use super::helpers::*;
use crate::domains::{configure_ellipsize, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::net_advanced::profiles::{
    Issue,
    wifi::{Catalog, Hotspot},
};
use std::rc::Rc;

fn note(container: &gtk4::Box, text: &str) {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_max_width_chars(54);
    container.append(&label);
}

pub(in crate::domains::network_remote::wifi_interfaces) fn rebuild_wifi_list(
    container: &gtk4::Box,
    data: &Catalog,
    view: WirelessCard,
) {
    clear_list_after(container, 2);
    let loc = view.loc;
    if data.incomplete {
        note(container, issue(loc, Issue::Incomplete));
    }
    if data.hotspots.is_empty() {
        if !data.incomplete {
            let line = if let Some(why) = data.radio.restriction() {
                issue(loc, why)
            } else if !data.radio.enabled() {
                issue(loc, Issue::WifiOff)
            } else {
                tr(
                    loc,
                    "暂无缓存的接入点，可手动扫描。",
                    "No cached access points. Scan to update the list.",
                )
            };
            note(container, line);
        }
        return;
    }
    batch(container, view, Rc::new(data.hotspots.clone()), 0);
}

fn batch(container: &gtk4::Box, view: WirelessCard, rows: Rc<Vec<Hotspot>>, start: usize) {
    let loc = view.loc;
    for target in rows.iter().skip(start).take(MAX_VISIBLE_APS) {
        let ap = target.summary();
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        card.add_css_class("nd-row");
        if ap.active {
            card.add_css_class("selected");
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = gtk4::Image::from_icon_name(wifi_signal_icon_name(ap.signal_percent));
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        row.append(&icon);
        let meta = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        meta.set_hexpand(true);
        let (name, user) = format_wifi_ssid_display(&ap.ssid, loc);
        let title = gtk4::Label::new(Some(&name));
        title.set_xalign(0.0);
        title.add_css_class("nd-row-title");
        if user {
            title.add_css_class("nd-user-content");
        }
        configure_ellipsize(&title, 30);
        meta.append(&title);
        let detail = format!("{} · {}", target.interface(), target.address());
        let id = gtk4::Label::new(Some(&detail));
        id.set_xalign(0.0);
        id.add_css_class("nd-user-content");
        id.add_css_class("nd-caption");
        id.set_tooltip_text(Some(&detail));
        configure_ellipsize(&id, 34);
        meta.append(&id);
        row.append(&meta);
        let signal = gtk4::Label::new(Some(&format!(
            "{}% · {}",
            ap.signal_percent,
            wifi_band_label(ap.frequency_mhz)
        )));
        signal.add_css_class("nd-badge");
        signal.add_css_class("nd-tabular");
        row.append(&signal);
        let sec = gtk4::Label::new(Some(security_badge_str(ap.security, loc)));
        sec.add_css_class("nd-badge");
        row.append(&sec);
        let action = gtk4::Button::with_label(if ap.active {
            tr(loc, "断开", "Disconnect")
        } else {
            tr(loc, "连接", "Connect")
        });
        action.add_css_class(if ap.active {
            "nd-action-danger"
        } else {
            "nd-pill-btn"
        });
        if let Some(reason) = target.restriction() {
            let why = issue(loc, reason);
            action.set_sensitive(false);
            action.set_tooltip_text(Some(why));
            id.set_tooltip_text(Some(why));
        } else {
            let card = view.clone();
            let selected = target.clone();
            action.connect_clicked(move |button| {
                if button.is_mapped() && button.is_sensitive() {
                    card.review(selected.clone());
                }
            });
        }
        set_pointer(&action);
        row.append(&action);
        card.append(&row);
        container.append(&card);
    }
    let next = start + MAX_VISIBLE_APS;
    if next < rows.len() {
        let more = gtk4::Button::with_label(tr(loc, "显示更多热点", "Show more access points"));
        more.add_css_class("nd-pill-btn");
        more.set_tooltip_text(Some(&format_wifi_overflow_caption(rows.len() - next, loc)));
        set_pointer(&more);
        let list = container.downgrade();
        more.connect_clicked(move |btn| {
            if btn.is_mapped()
                && let Some(list) = list.upgrade()
            {
                list.remove(btn);
                batch(&list, view.clone(), rows.clone(), next);
            }
        });
        container.append(&more);
    }
}
