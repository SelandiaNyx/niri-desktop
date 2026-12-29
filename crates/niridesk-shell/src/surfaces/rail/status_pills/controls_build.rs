//! End-zone Quick Controls Pod and System Actions Pod widget construction for `Spatial Rail`.
//!
//! - **Owns**: `ControlsAndActionsSection` and `build_controls_and_actions`.
//! - **Does NOT own**: Model synchronization methods (`controls_sync`) or center-zone widgets
//!   (`center_zone`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, SurfaceAction};
use niridesk_sys::RailControlSlot;
use tokio::sync::mpsc::UnboundedSender;

use super::super::bundled_icons::{build_tinted_ai_robot_texture, build_tinted_deck_sliders_texture};
use super::helpers::{
    BundledIconTintKey, resolve_brightness_scroll_step, resolve_volume_scroll_step,
};
use crate::state::{QuickDeckSection, ShellModel, UiEvent};
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

/// End-zone Quick Controls Pod and System Actions Pod widgets.
pub(in crate::surfaces::rail) struct ControlsAndActionsSection {
    pub controls_pod: gtk4::Box,
    pub actions_pod: gtk4::Box,
    pub vol_btn: gtk4::Button,
    pub vol_icon: gtk4::Image,
    pub volume_state: Rc<Cell<(u16, bool)>>,
    pub brightness_key: Rc<Cell<Option<niridesk_sys::BrightnessKey>>>,
    pub brightness_state: Rc<Cell<(u8, bool)>>,
    pub net_btn: gtk4::Button,
    pub net_icon: gtk4::Image,
    pub bt_btn: gtk4::Button,
    pub bt_icon: gtk4::Image,
    pub wireless_batt_btn: gtk4::Button,
    pub wireless_batt_box: gtk4::Box,
    pub wireless_batt_icon: gtk4::Image,
    pub wireless_batt_label: gtk4::Label,
    pub perf_btn: gtk4::Button,
    pub perf_icon: gtk4::Image,
    pub notif_btn: gtk4::Button,
    pub notif_box: gtk4::Box,
    pub notif_badge_label: gtk4::Label,
    pub notif_icon: gtk4::Image,
    pub ai_btn: gtk4::Button,
    pub ai_icon: gtk4::Image,
    pub deck_btn: gtk4::Button,
    pub deck_icon: gtk4::Image,
    pub(super) last_control_order: RefCell<Vec<RailControlSlot>>,
    pub(super) bundled_icon_tint: Cell<Option<BundledIconTintKey>>,
}

/// Build the End-Zone Quick Controls Pod and System Actions Pod.
pub(in crate::surfaces::rail) fn build_controls_and_actions(
    model: &ShellModel,
    ui_tx: &UnboundedSender<UiEvent>,
) -> ControlsAndActionsSection {
    let controls_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    controls_pod.add_css_class("nd-controls-pod");
    controls_pod.set_halign(gtk4::Align::Center);
    controls_pod.set_valign(gtk4::Align::Center);

    let volume_state = Rc::new(Cell::new((
        model.snapshot.audio_volume_percent,
        model.audio.overamp_enabled,
    )));
    let brightness_key = Rc::new(Cell::new(model.brightness_live.target));
    let brightness_state = Rc::new(Cell::new((
        model.snapshot.brightness_percent,
        model.brightness_available,
    )));

    // Volume button
    let vol_btn = gtk4::Button::new();
    vol_btn.add_css_class("nd-icon-btn");
    vol_btn.set_cursor_from_name(Some("pointer"));
    let vol_icon = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
    vol_icon.set_pixel_size(16);
    vol_btn.set_child(Some(&vol_icon));
    {
        let tx = ui_tx.clone();
        vol_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Audio));
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::ToggleMute);
        });
        vol_btn.add_controller(mid);
    }
    {
        let tx = ui_tx.clone();
        let vol_state = Rc::clone(&volume_state);
        // `DISCRETE` coalesces smooth trackpad & hi-res mouse wheel increments into crisp wheel
        // notches so volume never rockets 0 -> 100% in a single gesture.
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::VERTICAL
                | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(move |_, _dx, dy| {
            let (cur_vol, overamp) = vol_state.get();
            if let Some((next_vol, delta)) = resolve_volume_scroll_step(dy, cur_vol, overamp) {
                vol_state.set((next_vol, overamp));
                let _ = tx.send(UiEvent::StepVolume(delta));
                return glib::Propagation::Stop;
            }
            if dy.abs() >= 0.05 {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        vol_btn.add_controller(scroll);
    }
    controls_pod.append(&vol_btn);

    // Network status button (avoids breeze-dark 16px `network-wired-symbolic` -> `network-vpn` shield symlink)
    let net_btn = gtk4::Button::new();
    net_btn.add_css_class("nd-icon-btn");
    net_btn.set_cursor_from_name(Some("pointer"));
    let net_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "network-wired-activated-symbolic",
        "network-wireless-signal-excellent-symbolic",
        "network-wireless-symbolic",
    ]));
    net_icon.set_pixel_size(16);
    net_btn.set_child(Some(&net_icon));
    {
        let tx = ui_tx.clone();
        net_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Wifi));
        });
    }
    controls_pod.append(&net_btn);

    // Dedicated Bluetooth status button
    let bt_btn = gtk4::Button::new();
    bt_btn.add_css_class("nd-icon-btn");
    bt_btn.set_cursor_from_name(Some("pointer"));
    let bt_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "network-bluetooth-symbolic",
        "network-bluetooth-activated-symbolic",
        "bluetooth-active-symbolic",
    ]));
    bt_icon.set_pixel_size(16);
    bt_btn.set_child(Some(&bt_icon));
    {
        let tx = ui_tx.clone();
        bt_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Bluetooth));
        });
    }
    controls_pod.append(&bt_btn);

    // Glanceable wireless peripheral battery pill (auto-visible only when devices exist)
    let wireless_batt_btn = gtk4::Button::new();
    wireless_batt_btn.add_css_class("nd-icon-btn");
    wireless_batt_btn.add_css_class("nd-telemetry-cell");
    wireless_batt_btn.set_cursor_from_name(Some("pointer"));
    wireless_batt_btn.set_visible(false);
    let wireless_batt_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    wireless_batt_box.set_halign(gtk4::Align::Center);
    wireless_batt_box.set_valign(gtk4::Align::Center);
    let wireless_batt_icon = gtk4::Image::from_icon_name("input-mouse-symbolic");
    wireless_batt_icon.set_pixel_size(16);
    let wireless_batt_label = gtk4::Label::new(None);
    wireless_batt_label.add_css_class("nd-tabular");
    wireless_batt_label.add_css_class("nd-telemetry-val");
    wireless_batt_box.append(&wireless_batt_icon);
    wireless_batt_box.append(&wireless_batt_label);
    wireless_batt_btn.set_child(Some(&wireless_batt_box));
    {
        let tx = ui_tx.clone();
        wireless_batt_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::None));
            let _ = tx.send(UiEvent::RefreshWirelessBatteries);
        });
    }
    {
        let tx = ui_tx.clone();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: niridesk_ipc::StudioTab::PerformanceGaming,
                card_id: "perf-wireless-battery".to_string(),
            });
        });
        wireless_batt_btn.add_controller(right);
    }
    controls_pod.append(&wireless_batt_btn);

    // Perf mode quick cycle button (symbolic icon: leaf / gauge / rocket / gamepad)
    let perf_btn = gtk4::Button::new();
    perf_btn.add_css_class("nd-icon-btn");
    perf_btn.set_cursor_from_name(Some("pointer"));
    let perf_icon = gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
    perf_icon.set_pixel_size(16);
    perf_btn.set_child(Some(&perf_icon));
    {
        let tx = ui_tx.clone();
        perf_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::CyclePerfMode);
        });
    }
    controls_pod.append(&perf_btn);

    // Notification Bell + Unread counter badge
    let notif_btn = gtk4::Button::new();
    notif_btn.add_css_class("nd-icon-btn");
    notif_btn.set_cursor_from_name(Some("pointer"));
    let notif_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    notif_box.set_halign(gtk4::Align::Center);
    notif_box.set_valign(gtk4::Align::Center);
    let notif_icon = gtk4::Image::from_icon_name(notification_bell_icon_name(false));
    notif_icon.set_pixel_size(16);
    let notif_badge_label = gtk4::Label::new(Some("0"));
    notif_badge_label.add_css_class("nd-badge-unread");
    notif_badge_label.add_css_class("nd-tabular");
    notif_badge_label.set_visible(false);
    notif_box.append(&notif_icon);
    notif_box.append(&notif_badge_label);
    notif_btn.set_child(Some(&notif_box));
    {
        let tx = ui_tx.clone();
        notif_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Notifications,
                action: SurfaceAction::Toggle,
            });
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::ToggleDnd);
        });
        notif_btn.add_controller(mid);
    }
    controls_pod.append(&notif_btn);

    let actions_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    actions_pod.add_css_class("nd-actions-pod");
    actions_pod.set_halign(gtk4::Align::Center);
    actions_pod.set_valign(gtk4::Align::Center);

    // Native AI Assistant Drawer trigger (`Mod+A`) with bundled symbolic robot vector icon
    let ai_icon = gtk4::Image::new();
    ai_icon.set_pixel_size(16);
    if let Some(tex) = build_tinted_ai_robot_texture(model.theme.roles.ink) {
        ai_icon.set_paintable(Some(&tex));
    }
    let ai_btn = gtk4::Button::new();
    ai_btn.add_css_class("nd-icon-btn");
    ai_btn.set_cursor_from_name(Some("pointer"));
    ai_btn.set_child(Some(&ai_icon));
    {
        let tx = ui_tx.clone();
        ai_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Toggle,
            });
        });
    }
    actions_pod.append(&ai_btn);

    // Quick Control Deck trigger (bundled dual-slider icon; left-click Deck, right-click Power Menu,
    // scroll ±5% brightness when available)
    let deck_icon = gtk4::Image::new();
    deck_icon.set_pixel_size(16);
    if let Some(tex) = build_tinted_deck_sliders_texture(model.theme.roles.ink) {
        deck_icon.set_paintable(Some(&tex));
    }
    let deck_btn = gtk4::Button::new();
    deck_btn.add_css_class("nd-icon-btn");
    deck_btn.set_cursor_from_name(Some("pointer"));
    deck_btn.set_child(Some(&deck_icon));
    {
        let tx = ui_tx.clone();
        deck_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::QuickDeck,
                action: SurfaceAction::Toggle,
            });
        });
    }
    {
        let tx = ui_tx.clone();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::PowerMenu,
                action: SurfaceAction::Toggle,
            });
        });
        deck_btn.add_controller(right);
    }
    {
        let tx = ui_tx.clone();
        let bright_state = Rc::clone(&brightness_state);
        let key = brightness_key.clone();
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::VERTICAL
                | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(move |_, _dx, dy| {
            let (cur_b, available) = bright_state.get();
            if let Some((next_b, delta)) = resolve_brightness_scroll_step(dy, cur_b, available) {
                bright_state.set((next_b, available));
                let _ = tx.send(UiEvent::StepBrightness(key.get(), delta));
                return glib::Propagation::Stop;
            }
            if available && dy.abs() >= 0.05 {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        deck_btn.add_controller(scroll);
    }
    actions_pod.append(&deck_btn);

    ControlsAndActionsSection {
        controls_pod,
        actions_pod,
        vol_btn,
        vol_icon,
        volume_state,
        brightness_key,
        brightness_state,
        net_btn,
        net_icon,
        bt_btn,
        bt_icon,
        wireless_batt_btn,
        wireless_batt_box,
        wireless_batt_icon,
        wireless_batt_label,
        perf_btn,
        perf_icon,
        notif_btn,
        notif_box,
        notif_badge_label,
        notif_icon,
        ai_btn,
        ai_icon,
        deck_btn,
        deck_icon,
        last_control_order: RefCell::new(RailControlSlot::CANONICAL.to_vec()),
        bundled_icon_tint: Cell::new(None),
    }
}
