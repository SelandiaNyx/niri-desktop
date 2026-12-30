//! End-zone `ControlsAndActionsSection` model synchronization methods: notification badge,
//! wireless batteries, tinted bundled SVG icons, dynamic control ordering, tooltips, volume,
//! network, Bluetooth, and performance mode pills.
//!
//! - **Owns**: `impl ControlsAndActionsSection`.
//! - **Does NOT own**: Widget construction (`controls_build`) or pure helpers (`helpers`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::RailControlSlot;

use super::super::bundled_icons::{build_tinted_ai_robot_texture, build_tinted_deck_sliders_texture};
use super::super::set_accessible_tooltip;
use super::controls_build::ControlsAndActionsSection;
use super::helpers::{BundledIconTintKey, WirelessPillSeverity, summarize_rail_wireless_battery};
use crate::state::ShellModel;
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

impl ControlsAndActionsSection {
    /// Fast `O(1)` update of the notification unread counter & DND icon during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.notif_icon
            .set_icon_name(Some(notification_bell_icon_name(dnd_enabled)));
        if unread > 0 {
            let txt = if unread > 99 {
                "99+".to_string()
            } else {
                unread.to_string()
            };
            self.notif_badge_label.set_text(&txt);
            self.notif_badge_label.set_visible(true);
        } else {
            self.notif_badge_label.set_visible(false);
        }
    }

    /// Update the glanceable `Spatial Rail` wireless peripheral battery pill from `model`.
    pub fn sync_wireless_batteries(&self, model: &ShellModel) {
        if !model.rail_layout.show_wireless_battery {
            self.wireless_batt_btn.set_visible(false);
            self.wireless_batt_btn.set_tooltip_text(None);
            return;
        }
        let loc = model.locale();
        for cls in ["warn", "hot", "destructive"] {
            self.wireless_batt_btn.remove_css_class(cls);
        }
        for cls in ["nd-badge-warn", "error"] {
            self.wireless_batt_icon.remove_css_class(cls);
            self.wireless_batt_label.remove_css_class(cls);
        }

        let Some(summary) =
            summarize_rail_wireless_battery(&model.wireless_batteries.devices, loc)
        else {
            self.wireless_batt_btn.set_visible(false);
            self.wireless_batt_btn.set_tooltip_text(None);
            return;
        };

        let icon_name =
            resolve_first_available_icon(&[summary.icon_name, "battery-good-symbolic"]);
        self.wireless_batt_icon.set_icon_name(Some(icon_name));
        self.wireless_batt_label.set_text(&summary.label_text);
        match summary.severity {
            WirelessPillSeverity::Normal => {}
            WirelessPillSeverity::Warning | WirelessPillSeverity::PermissionNeeded => {
                self.wireless_batt_btn.add_css_class("warn");
                self.wireless_batt_icon.add_css_class("nd-badge-warn");
                self.wireless_batt_label.add_css_class("nd-badge-warn");
            }
            WirelessPillSeverity::Critical => {
                self.wireless_batt_btn.add_css_class("hot");
                self.wireless_batt_btn.add_css_class("destructive");
                self.wireless_batt_icon.add_css_class("error");
                self.wireless_batt_label.add_css_class("error");
            }
        }
        set_accessible_tooltip(&self.wireless_batt_btn, &summary.tooltip);
        self.wireless_batt_btn.set_visible(true);
    }

    /// Retint the bundled symbolic AI Robot and Quick Deck icons when theme ink/open state changes.
    pub fn sync_bundled_icons(&self, model: &ShellModel) {
        let r = &model.theme.roles;
        let ai_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-ai");
        let deck_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-deck");
        let key = BundledIconTintKey {
            ink: (r.ink.r, r.ink.g, r.ink.b),
            accent: (r.accent.r, r.accent.g, r.accent.b),
            ai_open,
            deck_open,
        };
        if self.bundled_icon_tint.replace(Some(key)) == Some(key) {
            return;
        }
        let ai_tint = if ai_open { r.accent } else { r.ink };
        let deck_tint = if deck_open { r.accent } else { r.ink };
        if let Some(tex) = build_tinted_ai_robot_texture(ai_tint) {
            self.ai_icon.set_paintable(Some(&tex));
        }
        if let Some(tex) = build_tinted_deck_sliders_texture(deck_tint) {
            self.deck_icon.set_paintable(Some(&tex));
        }
    }

    /// Synchronize Volume, Network, Bluetooth, Wireless Battery, Perf Mode, Notifications,
    /// and AI / Deck action buttons from `model`.
    pub fn sync_from_model(&self, model: &ShellModel, loc: UiLocale) {
        self.brightness_key.set(model.brightness_live.target);
        self.brightness_state.set((
            model.snapshot.brightness_percent,
            model.brightness_available,
        ));
        self.sync_bundled_icons(model);
        self.sync_action_tooltips(model, loc);
        self.sync_volume_pill(model, loc);
        self.sync_network_pill(model, loc);
        self.sync_bluetooth_pill(model, loc);
        self.sync_wireless_batteries(model);
        self.sync_perf_pill(model, loc);
        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );
        self.perf_btn.set_visible(model.rail_layout.show_perf_button);
        self.ai_btn.set_visible(model.rail_layout.show_ai_button);
        self.sync_control_order(&model.rail_layout.end_controls_order);
    }

    fn sync_control_order(&self, desired: &[RailControlSlot]) {
        if *self.last_control_order.borrow() == desired {
            return;
        }
        *self.last_control_order.borrow_mut() = desired.to_vec();
        let mut prev: Option<gtk4::Widget> = None;
        for slot in desired {
            let w: &gtk4::Widget = match slot {
                RailControlSlot::Volume => self.vol_btn.upcast_ref(),
                RailControlSlot::Network => self.net_btn.upcast_ref(),
                RailControlSlot::Bluetooth => self.bt_btn.upcast_ref(),
                RailControlSlot::WirelessBattery => self.wireless_batt_btn.upcast_ref(),
                RailControlSlot::PerfMode => self.perf_btn.upcast_ref(),
                RailControlSlot::Notifications => self.notif_btn.upcast_ref(),
            };
            self.controls_pod.reorder_child_after(w, prev.as_ref());
            prev = Some(w.clone());
        }
    }

    fn sync_action_tooltips(&self, model: &ShellModel, loc: UiLocale) {
        set_accessible_tooltip(
            &self.notif_btn,
            tr(
                loc,
                "通知中心 (Mod+N) · 中键切换勿扰",
                "Notification Center (Mod+N) · Middle-click DND",
            ),
        );
        set_accessible_tooltip(&self.ai_btn, tr(loc, "AI 智能助手 (Mod+A)", "AI Assistant (Mod+A)"));
        let deck_tip = if model.brightness_available {
            match loc {
                UiLocale::ZhCn => format!(
                    "快捷控制舱 · 亮度 {}% · 滚轮调节 · 右键电源菜单",
                    model.snapshot.brightness_percent
                ),
                UiLocale::EnUs => format!(
                    "Quick Control Deck · Brightness {}% · Scroll · Right-click Power",
                    model.snapshot.brightness_percent
                ),
            }
        } else {
            tr(
                loc,
                "快捷控制舱 · 右键电源菜单",
                "Quick Control Deck · Right-click Power",
            )
            .to_string()
        };
        set_accessible_tooltip(&self.deck_btn, &deck_tip);
    }

    fn sync_volume_pill(&self, model: &ShellModel, loc: UiLocale) {
        self.volume_state.set((
            model.snapshot.audio_volume_percent,
            model.audio.overamp_enabled,
        ));
        let vol_icon_name =
            if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
                "audio-volume-muted-symbolic"
            } else if model.snapshot.audio_volume_percent < 35 {
                "audio-volume-low-symbolic"
            } else if model.snapshot.audio_volume_percent < 75 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
        self.vol_icon.set_icon_name(Some(vol_icon_name));
        let vol_tip = match loc {
            UiLocale::ZhCn => format!(
                "音量 {}%{} · 滚轮调节 · 中键静音",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    "（静音）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Volume {}%{} · Scroll to adjust · Middle-click mute",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    " (Muted)"
                } else {
                    ""
                }
            ),
        };
        set_accessible_tooltip(&self.vol_btn, &vol_tip);
    }

    fn sync_network_pill(&self, model: &ShellModel, loc: UiLocale) {
        // Explicit `network-wired-activated-symbolic` avoids breeze-dark 16px `network-vpn` symlink.
        let (net_candidates, net_tip): (&[&str], String) = match &model.network_status {
            Some(st) if !st.connected => (
                &[
                    "network-offline-symbolic",
                    "network-wired-unavailable-symbolic",
                ],
                tr(
                    loc,
                    "网络未连接 · 点击打开快捷控制舱",
                    "Network Disconnected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st)
                if st.primary_connection_type.contains("wireless")
                    || st.primary_connection_type.contains("wifi") =>
            {
                (
                    &[
                        "network-wireless-signal-excellent-symbolic",
                        "network-wireless-connected-100-symbolic",
                        "network-wireless-symbolic",
                    ],
                    tr(
                        loc,
                        "Wi-Fi 已连接 · 点击打开快捷控制舱",
                        "Wi-Fi Connected · Click for Quick Deck",
                    )
                    .to_string(),
                )
            }
            Some(st) if st.primary_connection_type.contains("ethernet") => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络已连接 · 点击打开快捷控制舱",
                    "Ethernet Connected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st) if st.wifi_enabled => (
                &[
                    "network-wireless-signal-excellent-symbolic",
                    "network-wireless-connected-100-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "无线网络就绪 · 点击打开快捷控制舱",
                    "Wi-Fi Ready · Click for Quick Deck",
                )
                .to_string(),
            ),
            _ => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络 · 点击打开快捷控制舱",
                    "Wired Network · Click for Quick Deck",
                )
                .to_string(),
            ),
        };
        self.net_icon
            .set_icon_name(Some(resolve_first_available_icon(net_candidates)));
        set_accessible_tooltip(&self.net_btn, &net_tip);
    }

    fn sync_bluetooth_pill(&self, model: &ShellModel, loc: UiLocale) {
        let bt_powered = model.bluetooth.powered() == Some(true);
        let bt_connected_count = model
            .bluetooth
            .devices
            .iter()
            .filter(|d| d.connected)
            .count();
        let (bt_candidates, bt_dim, bt_tip): (&[&str], bool, String) =
            if bt_powered && bt_connected_count > 0 {
                (
                    &[
                        "network-bluetooth-activated-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    false,
                    match loc {
                        UiLocale::ZhCn => {
                            format!("蓝牙已连接（{bt_connected_count} 台）· 点击打开快捷控制舱")
                        }
                        UiLocale::EnUs => {
                            format!("Bluetooth Connected ({bt_connected_count}) · Click for Quick Deck")
                        }
                    },
                )
            } else if bt_powered {
                (
                    &[
                        "network-bluetooth-symbolic",
                        "network-bluetooth-activated-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    false,
                    tr(
                        loc,
                        "蓝牙已开启 · 点击打开快捷控制舱",
                        "Bluetooth On · Click for Quick Deck",
                    )
                    .to_string(),
                )
            } else {
                (
                    &[
                        "network-bluetooth-inactive-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-disabled-symbolic",
                    ],
                    true,
                    if model.bluetooth.powered().is_none() {
                        tr(loc, "蓝牙状态未知 · 点击打开快捷控制舱", "Bluetooth unavailable · Click for Quick Deck")
                    } else {
                        tr(loc, "蓝牙已关闭 · 点击打开快捷控制舱", "Bluetooth Off · Click for Quick Deck")
                    }.to_string(),
                )
            };
        self.bt_icon
            .set_icon_name(Some(resolve_first_available_icon(bt_candidates)));
        if bt_dim {
            self.bt_icon.add_css_class("dim");
        } else {
            self.bt_icon.remove_css_class("dim");
        }
        set_accessible_tooltip(&self.bt_btn, &bt_tip);
    }

    fn sync_perf_pill(&self, model: &ShellModel, loc: UiLocale) {
        self.perf_icon
            .set_icon_name(Some(perf_mode_icon_name(model.snapshot.perf_mode)));
        let perf_tip = match loc {
            UiLocale::ZhCn => format!(
                "性能档位：{}{} · 点击切换 (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    "（自动）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Performance: {}{} · Click to cycle (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    " (Auto)"
                } else {
                    ""
                }
            ),
        };
        set_accessible_tooltip(&self.perf_btn, &perf_tip);
    }
}
