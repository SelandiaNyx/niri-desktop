//! Passive snapshots and plain read errors. An unreadable source is not an
//! empty network. Keep kernel and NM observations independent, release old
//! actions immediately on refresh, and discard callbacks from previous visits.

use super::super::{super::vpn_proxy_hosts::vpn_card, helpers::format_profiles_count_badge};
use super::{Card, format, row};
use crate::domains::{BadgeKind, clear_box_children, set_badge_state};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    WireGuardInterfaceInfo,
    net_advanced::profiles::{self, Inventory, Issue},
    probe_wireguard_interfaces,
};

type Kernel = Option<std::io::Result<Vec<WireGuardInterfaceInfo>>>;

pub(super) fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_hexpand(true);
    label.add_css_class("nd-caption");
    label
}

fn note(rows: &gtk4::Box, copy: &str) {
    let message = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    message.add_css_class("nd-row");
    message.append(&caption(copy));
    rows.append(&message);
}

impl Card {
    pub(super) fn load(&self) {
        if !self.mapped() || self.runtime.read_only_mode {
            return;
        }
        let history = &self.hooks.profiles;
        let epoch = self.advance();
        self.set_sensitive(false);
        if history.busy.get() {
            self.notice(tr(
                self.loc,
                "正在核对上一项操作…",
                "Checking the previous action…",
            ));
            return;
        }
        let loc = self.loc;
        self.notice(match history.outcome.take() {
            Some(Ok((_,true)))=>tr(loc,"已连接，配置版本有变化。断开前将重新核对这次连接。","Connected. The profile revision changed. This connection will be checked again before disconnection."),
            Some(Ok((action,false))) => format::verified(loc, action),
            Some(Err(why)) => format::issue(loc, why),
            None => "",
        });
        let revision = history.revision.get();
        let tunnels = self.kernel.is_some();
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        clear_box_children(&rows);
        note(
            &rows,
            tr(loc, "正在读取已保存的配置…", "Reading saved profiles…"),
        );
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::join!(profiles::list(), async move {
                    if tunnels {
                        Some(probe_wireguard_interfaces().await)
                    } else {
                        None
                    }
                })
            },
            move |(saved, kernel)| {
                if view.epoch.get() != epoch
                    || view.hooks.profiles.revision.get() != revision
                    || !view.mapped()
                {
                    return;
                }
                view.render(saved, kernel);
            },
        );
    }

    fn render(&self, saved: Result<Inventory, Issue>, kernel: Kernel) {
        let loc = self.loc;
        let (Some(rows), Some(badge)) = (self.rows.upgrade(), self.badge.upgrade()) else {
            return;
        };
        self.set_sensitive(true);
        clear_box_children(&rows);
        let tunnels = self.kernel.is_some();
        let mut unknown = false;
        let kernel = if let Some(list) = self.kernel.as_ref().and_then(glib::WeakRef::upgrade) {
            clear_box_children(&list);
            if let Some(Ok(items)) = kernel {
                vpn_card::render_wireguard_interfaces(&list, &items, loc);
                unknown = items
                    .iter()
                    .any(|i| !matches!(i.operstate.as_str(), "up" | "down"));
                items
            } else {
                note(
                    &list,
                    tr(
                        loc,
                        "无法核对内核接口。",
                        "Kernel interfaces could not be verified.",
                    ),
                );
                unknown = true;
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let mut count = 0;
        let mut summaries = Vec::new();
        match &saved {
            Ok(inventory) => {
                if inventory.incomplete() {
                    unknown = true;
                    note(&rows, format::issue(loc, Issue::Incomplete));
                }
                for item in inventory.profiles() {
                    let entry = item.summary();
                    if tunnels && !entry.is_vpn_or_tunnel {
                        continue;
                    }
                    if entry.state.is_some() && !entry.is_active {
                        unknown = true
                    }
                    if tunnels {
                        summaries.push(entry.clone())
                    }
                    rows.append(&row::build(item, self));
                    count += 1;
                }
                if count == 0 && !inventory.incomplete() {
                    note(
                        &rows,
                        if tunnels {
                            tr(loc, "未找到已保存的隧道配置。", "No saved tunnel profiles.")
                        } else {
                            tr(
                                loc,
                                "未找到已保存的网络配置。",
                                "No saved network profiles.",
                            )
                        },
                    );
                }
            }
            Err(reason) => {
                unknown = true;
                note(&rows, format::issue(loc, *reason));
            }
        }
        if unknown {
            set_badge_state(&badge, BadgeKind::Warn, tr(loc, "待核实", "Unverified"));
        } else if tunnels {
            let active = vpn_card::count_active_vpn_tunnels(&kernel, &summaries);
            set_badge_state(
                &badge,
                if active > 0 {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                },
                &vpn_card::format_vpn_active_badge(active, loc),
            );
        } else {
            set_badge_state(
                &badge,
                if count > 0 {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                &format_profiles_count_badge(count, loc),
            );
        }

        let Some(button) = self.undo.upgrade() else {
            return;
        };
        self.can_undo.set(false);
        let history = self.hooks.profiles.undo.borrow().clone();
        let Some(receipt) = history.filter(|r| !tunnels || r.profile().summary().is_vpn_or_tunnel)
        else {
            button.set_visible(false);
            return;
        };
        button.set_visible(true);
        let reason = if !saved
            .as_ref()
            .is_ok_and(|list| list.profiles().contains(receipt.profile()))
        {
            Some(Issue::Changed)
        } else {
            receipt.restriction()
        };
        self.can_undo.set(reason.is_none());
        button.set_sensitive(self.can_undo.get());
        button.set_tooltip_text(Some(reason.map_or(
            tr(
                loc,
                "审阅上一次更改的撤销操作",
                "Review undoing the last change",
            ),
            |why| format::issue(loc, why),
        )));
    }
}
