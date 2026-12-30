//! A saved network without a pinned BSSID may roam. Require an explicit
//! acknowledgment even for a single visible AP and each new undo. Primary
//! disconnects and open networks have independent, default-off safeguards.

#[cfg(test)]
mod tests;

use super::{super::helpers::connection_type_label, format, view::caption};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NmSavedConnection,
    net_advanced::profiles::{Action, Change},
};

/// Display-only fields borrowed from the reviewed change. The response
/// still consumes the original operation, never a row label or a UUID.
pub(super) struct Details<'a> {
    summary: &'a NmSavedConnection,
    action: Action,
    shared: bool,
    primary: bool,
    via: Option<&'a str>,
    wireless: Option<(&'a str, &'a str)>,
    roaming: Option<(&'a str, usize)>,
    open: bool,
}

impl<'a> From<&'a Change> for Details<'a> {
    fn from(plan: &'a Change) -> Self {
        Self {
            summary: plan.profile().summary(),
            action: plan.action(),
            shared: plan.profile().shared(),
            primary: plan.primary_disconnect(),
            via: plan.via(),
            wireless: plan.wireless_target(),
            roaming: plan.roaming_network(),
            open: plan.open_wireless(),
        }
    }
}

impl Details<'_> {
    pub(super) fn dialog(self, loc: UiLocale, undo: bool) -> (libadwaita::AlertDialog, Consent) {
        let Self {
            summary,
            action,
            shared,
            primary,
            via,
            wireless,
            roaming,
            open,
        } = self;
        let direct = !summary.is_vpn_or_tunnel && !matches!(action, Action::Automatic(_));
        let effect = if direct {
            format::direct_impact(loc, action, shared, primary)
        } else {
            format::impact(loc, action, summary.is_active, shared)
        };
        let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let target = format!(
            "{}\n{}",
            format::sanitize_profile_display_text(&summary.name, 256),
            format::format_profile_uuid_tooltip(&summary.uuid)
        );
        let selected = caption(&target);
        selected.add_css_class("nd-user-content");
        extra.append(&caption(connection_type_label(&summary.conn_type, loc)));
        extra.append(&selected);
        if summary.conn_type == "wireguard"
            && let Some(device) = &summary.device
        {
            extra.append(&caption(tr(loc, "隧道接口", "Tunnel interface")));
            let label = caption(&format::format_profile_device_display(device));
            label.add_css_class("nd-user-content");
            extra.append(&label);
        }
        if let Some(dev) = via {
            let title = if direct {
                tr(loc, "选定的网络接口", "Selected interface")
            } else {
                tr(loc, "基础网络接口", "Underlying interface")
            };
            extra.append(&caption(title));
            let value = caption(&format::format_profile_device_display(dev));
            value.add_css_class("nd-user-content");
            extra.append(&value);
        }
        if let Some((ssid, address)) = wireless {
            extra.append(&caption(tr(
                loc,
                "无线网络与接入点",
                "Wireless network and access point",
            )));
            let value = caption(&format!("{ssid}\n{address}"));
            value.add_css_class("nd-user-content");
            extra.append(&value);
        }
        let dialog = libadwaita::AlertDialog::builder()
            .heading(format::title(loc, action, undo))
            .body(&effect)
            .extra_child(&extra)
            .build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "confirm",
            if undo {
                tr(loc, "撤销", "Undo")
            } else {
                tr(loc, "应用", "Apply")
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let consent = Consent::new(
            &dialog,
            &extra,
            loc,
            primary,
            open && action == Action::Connect,
            roaming,
        );
        dialog.set_response_appearance(
            "confirm",
            if matches!(action, Action::Disconnect) {
                libadwaita::ResponseAppearance::Destructive
            } else {
                libadwaita::ResponseAppearance::Suggested
            },
        );
        (dialog, consent)
    }
}

#[derive(Clone)]
pub(super) struct Consent(Vec<glib::WeakRef<gtk4::CheckButton>>);

impl Consent {
    pub(super) fn new(
        dialog: &libadwaita::AlertDialog,
        extra: &gtk4::Box,
        loc: UiLocale,
        primary: bool,
        open: bool,
        roaming: Option<(&str, usize)>,
    ) -> Self {
        let mut checks = Vec::new();
        if let Some((ssid, count)) = roaming {
            let network = caption(ssid);
            network.add_css_class("nd-user-content");
            extra.append(&network);
            let detail = tr(
                loc,
                "当前可用的接入点数量",
                "Access points currently available",
            );
            extra.append(&caption(&format!("{detail} · {count}")));
            checks.push(tr(
                loc,
                "允许系统为此网络自动选择和切换接入点",
                "Allow the system to select and switch access points for this network",
            ));
        }
        if primary {
            checks.push(tr(
                loc,
                "我了解设备可能离线",
                "I understand the device may go offline",
            ));
        }
        if open {
            checks.push(tr(
                loc,
                "我了解此网络未加密",
                "I understand this network is unencrypted",
            ));
        }
        let controls: Vec<_> = checks
            .into_iter()
            .map(|text| {
                let button = gtk4::CheckButton::new();
                let label = caption(text);
                button.set_child(Some(&label));
                button.update_property(&[gtk4::accessible::Property::Label(text)]);
                extra.append(&button);
                button
            })
            .collect();
        let consent = Self(controls.iter().map(|v| v.downgrade()).collect());
        dialog.set_response_enabled("confirm", consent.ready());
        for control in controls {
            let weak = dialog.downgrade();
            let state = consent.clone();
            control.connect_toggled(move |_| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.set_response_enabled("confirm", state.ready());
                }
            });
        }
        consent
    }

    pub(super) fn ready(&self) -> bool {
        self.0
            .iter()
            .all(|check| check.upgrade().is_some_and(|v| v.is_active()))
    }

    pub(super) fn accept(&self, change: &mut Change) -> bool {
        self.ready() && (change.roaming_network().is_none() || change.accept_roaming().is_ok())
    }
}
