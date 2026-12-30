//! Rows shared by net-profiles and net-vpn. Selection retains an opaque
//! profile revision. No control relies on a displayed string, and a switch
//! stays at the verified value while a proposed change is under review.

use super::super::helpers::{connection_icon_name, connection_type_label};
use super::{Card, format, view::caption};
use crate::domains::{BadgeKind, configure_ellipsize, safe_icon, set_badge_state, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::profiles::{Action, Profile};

/// Preserve the last verified value during a review. A rejected or stale
/// dialog must not leave a switch displaying an uncommitted preference.
fn automatic_control(
    loc: UiLocale,
    saved: bool,
    editable: bool,
    review: impl Fn() + 'static,
) -> gtk4::Box {
    let group = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    let label = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
    label.add_css_class("nd-caption");
    group.append(&label);
    let toggle = gtk4::Switch::builder()
        .active(saved)
        .state(saved)
        .valign(gtk4::Align::Center)
        .sensitive(editable)
        .build();
    toggle.update_relation(&[gtk4::accessible::Relation::LabelledBy(
        &[label.upcast_ref()],
    )]);
    toggle.set_tooltip_text(Some(tr(
        loc,
        "审阅是否自动使用此配置",
        "Review automatic use of this profile",
    )));
    set_pointer(&toggle);
    toggle.connect_state_set(move |switch, want| {
        if want == saved {
            return glib::Propagation::Proceed;
        }
        switch.set_active(saved);
        switch.set_state(saved);
        if switch.is_mapped() && switch.is_sensitive() {
            review();
        }
        glib::Propagation::Stop
    });
    group.append(&toggle);

    group
}

pub(super) fn build(profile: &Profile, card: &Card) -> gtk4::Box {
    let loc = card.loc;
    let entry = profile.summary();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    if entry.is_active {
        row.add_css_class("selected")
    }
    let icon = safe_icon(
        Some(connection_icon_name(&entry.conn_type)),
        "network-wired-activated-symbolic",
    );
    icon.set_pixel_size(16);
    icon.add_css_class("nd-nav-icon");
    row.append(&icon);

    let info = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    info.set_hexpand(true);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let (display, real) = format::format_profile_name_display(&entry.name, loc);
    let name = gtk4::Label::new(Some(&display));
    name.add_css_class("nd-row-title");
    if real {
        name.add_css_class("nd-user-content")
    }
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.set_tooltip_text(Some(&format::format_profile_uuid_tooltip(&entry.uuid)));
    configure_ellipsize(&name, 30);
    top.append(&name);
    let kind = gtk4::Label::new(Some(connection_type_label(&entry.conn_type, loc)));
    kind.add_css_class("nd-badge");
    top.append(&kind);
    let state = gtk4::Label::new(None);
    let (badge, label) = if entry.is_active {
        (BadgeKind::Ok, tr(loc, "已激活", "Active"))
    } else if entry.state.is_some() {
        (BadgeKind::Warn, tr(loc, "切换中", "Changing"))
    } else {
        (BadgeKind::Neutral, tr(loc, "未激活", "Inactive"))
    };
    set_badge_state(&state, badge, label);
    top.append(&state);
    info.append(&top);
    if let Some(value) = entry.device.as_ref() {
        let dev = gtk4::Label::new(Some(&format::format_profile_device_display(value)));
        dev.add_css_class("nd-caption");
        dev.add_css_class("nd-user-content");
        dev.add_css_class("nd-tabular");
        dev.set_xalign(0.0);
        configure_ellipsize(&dev, 24);
        info.append(&dev);
    }
    row.append(&info);
    let automatic = profile.automatic_action();
    let blocker = profile.restriction(automatic);
    if let Some(issue) = blocker {
        info.append(&caption(format::issue(loc, issue)));
    } else {
        let view = card.clone();
        let selected = profile.clone();
        row.append(&automatic_control(
            loc,
            entry.autoconnect,
            !card.runtime.read_only_mode,
            move || {
                view.request(selected.clone(), automatic);
            },
        ));
    }
    if entry.is_vpn_or_tunnel || profile.is_physical() {
        let action = profile.runtime_action();
        let issue = profile.restriction(action);
        if let Some(reason) = issue
            && Some(reason) != blocker
        {
            info.append(&caption(format::issue(loc, reason)));
        }
        let text = if action == Action::Connect {
            tr(loc, "连接", "Connect")
        } else {
            tr(loc, "断开", "Disconnect")
        };
        let btn = gtk4::Button::with_label(text);
        btn.add_css_class("nd-pill-btn");
        if action == Action::Disconnect {
            btn.add_css_class("nd-pill-btn-danger")
        }
        btn.set_valign(gtk4::Align::Center);
        btn.set_sensitive(issue.is_none() && !card.runtime.read_only_mode);
        btn.set_tooltip_text(Some(issue.map_or(
            tr(
                loc,
                "审阅此连接对流量的影响",
                "Review the impact on traffic",
            ),
            |why| format::issue(loc, why),
        )));
        let selected = profile.clone();
        let view = card.clone();
        btn.connect_clicked(move |btn| {
            if btn.is_mapped() && btn.is_sensitive() {
                view.request(selected.clone(), action);
            }
        });
        set_pointer(&btn);
        row.append(&btn);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::super::super::review_tests::{Host, find, until};
    use super::*;
    use libadwaita::prelude::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn automatic_switch_opens_exactly_one_review_and_waits_for_verified_state() {
        crate::run_on_adw_test_thread(|| {
            let host = Host::new();
            for loc in UiLocale::ALL {
                for saved in [false, true] {
                    for editable in [false, true] {
                        let calls = Rc::new(Cell::new(0));
                        let count = calls.clone();
                        let group = automatic_control(loc, saved, editable, move || {
                            count.set(count.get() + 1)
                        });
                        let toggle = find::<gtk4::Switch>(&group).pop().unwrap();
                        assert_eq!(toggle.is_active(), saved);
                        toggle.set_active(!saved);
                        assert_eq!(calls.get(), 0);
                        assert_eq!(toggle.is_active(), saved);
                        host.window.set_content(Some(&group));
                        until(|| toggle.is_mapped());
                        toggle.set_active(!saved);
                        assert_eq!(calls.get(), usize::from(editable));
                        assert_eq!(toggle.is_active(), saved);
                        assert_eq!(toggle.state(), saved);
                        host.window.set_content(Some(&host.parent));
                        assert!(!toggle.is_mapped());
                        toggle.set_active(!saved);
                        assert_eq!(calls.get(), usize::from(editable));
                    }
                }
                eprintln!("AUTOCONNECT_SWITCH_GTK_COMPLETED");
            }
        });
    }
}
