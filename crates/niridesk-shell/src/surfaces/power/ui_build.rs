//! GTK4 widget construction and weak-referenced signal wiring for `PowerOverlaySurface`.
//!
//! # Responsibilities
//! - Builds the fullscreen layer-shell scrim, uptime badge, inhibitor warning banner, 5/6 power
//!   action cards, and cancelable countdown strip using existing `.nd-*` CSS classes.
//! - Wires ALL click, hide, and capture-phase keyboard handlers with weak references
//!   (`Rc::downgrade` / `ObjectExt::downgrade`) to eliminate GTK widget reference cycles.
//!
//! # Non-Responsibilities
//! - Does NOT implement countdown math (`inhibitors.rs`) or execute power actions directly
//!   (`state_shared.rs`).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab};

use super::inhibitors::{EFI_FIRMWARE_PATH, has_efi_firmware_at};
use super::state_shared::PowerShared;
use super::{PowerEntry, power_entry_badge, power_entry_for_key};

pub(super) fn build_power_overlay_widgets(
    app: &gtk4::Application,
    model: &ShellModel,
    ui_tx: UnboundedSender<UiEvent>,
) -> (
    gtk4::ApplicationWindow,
    gtk4::Label,
    Rc<PowerShared>,
    Rc<Cell<bool>>,
) {
    let loc = model.locale();
    let uefi_available = has_efi_firmware_at(Path::new(EFI_FIRMWARE_PATH));
    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some(tr(loc, "NiriDesk 电源控制", "NiriDesk Power Menu")));
    init_layer_window(
        &window,
        "niridesk-power",
        Layer::Overlay,
        KeyboardMode::Exclusive,
    );

    if crate::wayland_bridge::layer_shell_supported() {
        window.set_exclusive_zone(-1);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            window.set_anchor(edge, true);
            window.set_margin(edge, 0);
        }
    }

    let pending_focus = Rc::new(Cell::new(false));

    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-power-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);

    let deck = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    deck.add_css_class("nd-power-overlay");
    deck.set_halign(gtk4::Align::Center);
    deck.set_valign(gtk4::Align::Center);

    // Header row: title + tabular `/proc/uptime` micro-badge.
    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    header_row.set_hexpand(true);
    header_row.set_valign(gtk4::Align::Center);

    let title_label = gtk4::Label::new(Some(tr(loc, "会话与电源控制", "Session & Power")));
    title_label.add_css_class("nd-section-title");
    title_label.set_halign(gtk4::Align::Start);
    title_label.set_hexpand(true);

    let uptime_badge = gtk4::Label::new(None);
    uptime_badge.add_css_class("nd-caption");
    uptime_badge.add_css_class("nd-tabular");
    uptime_badge.set_halign(gtk4::Align::End);
    uptime_badge.set_visible(false);

    header_row.append(&title_label);
    header_row.append(&uptime_badge);
    deck.append(&header_row);

    // Subtle amber warning banner shown only when active `shutdown`/`sleep` blockers exist.
    let inhibitor_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inhibitor_banner.add_css_class("nd-caps-banner");
    inhibitor_banner.set_halign(gtk4::Align::Center);
    inhibitor_banner.set_valign(gtk4::Align::Center);
    inhibitor_banner.set_visible(false);

    let warn_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
    warn_icon.set_pixel_size(14);
    let inhibitor_prefix = gtk4::Label::new(None);
    inhibitor_prefix.add_css_class("nd-caption");
    let inhibitor_detail = gtk4::Label::new(None);
    inhibitor_detail.add_css_class("nd-caption");
    // Mark dynamic app/reason strings so single-language copy auditing never flags app names.
    inhibitor_detail.add_css_class("nd-user-content");
    inhibitor_detail.set_ellipsize(pango::EllipsizeMode::End);
    inhibitor_detail.set_max_width_chars(56);

    inhibitor_banner.append(&warn_icon);
    inhibitor_banner.append(&inhibitor_prefix);
    inhibitor_banner.append(&inhibitor_detail);
    deck.append(&inhibitor_banner);

    let cards_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    cards_row.set_halign(gtk4::Align::Center);

    let built = PowerEntry::ALL.map(|entry| {
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-power-card");
        btn.set_cursor_from_name(Some("pointer"));
        let card_title = entry.title(loc);
        btn.set_tooltip_text(Some(card_title));
        btn.update_property(&[gtk4::accessible::Property::Label(card_title)]);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        vbox.set_halign(gtk4::Align::Center);
        vbox.set_valign(gtk4::Align::Center);

        let badge_txt = power_entry_badge(entry.index(), entry, loc);
        let key_lbl = gtk4::Label::new(Some(&badge_txt));
        key_lbl.add_css_class("nd-keycap");
        key_lbl.add_css_class("nd-tabular");
        key_lbl.set_halign(gtk4::Align::Center);

        let icon = gtk4::Image::from_icon_name(entry.icon_name());
        icon.set_pixel_size(32);

        let act_lbl = gtk4::Label::new(Some(card_title));
        act_lbl.add_css_class("nd-section-title");

        vbox.append(&key_lbl);
        vbox.append(&icon);
        vbox.append(&act_lbl);
        btn.set_child(Some(&vbox));

        if matches!(entry, PowerEntry::UefiFirmware) && !uefi_available {
            btn.set_visible(false);
        }

        cards_row.append(&btn);
        (btn, key_lbl, act_lbl)
    });

    let cards = built.clone().map(|(b, _, _)| b);
    let card_badges = built.clone().map(|(_, k, _)| k);
    let card_titles = built.map(|(_, _, t)| t);

    let cards_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .build();
    cards_scroller.set_child(Some(&cards_row));
    deck.append(&cards_scroller);

    // Cancelable confirmation / countdown strip (hidden until a destructive card is armed).
    let confirm_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    confirm_bar.set_halign(gtk4::Align::Center);
    confirm_bar.set_valign(gtk4::Align::Center);
    confirm_bar.set_visible(false);

    let confirm_label = gtk4::Label::new(None);
    confirm_label.add_css_class("nd-caption");
    confirm_label.add_css_class("error");
    confirm_label.add_css_class("nd-tabular");

    let confirm_progress = gtk4::LevelBar::for_interval(0.0, 1.0);
    confirm_progress.add_css_class("nd-osd-level");
    confirm_progress.add_css_class("overamp");
    confirm_progress.set_valign(gtk4::Align::Center);
    confirm_progress.set_value(1.0);
    confirm_progress.set_visible(false);

    let cancel_btn = gtk4::Button::with_label(tr(loc, "取消", "Cancel"));
    cancel_btn.add_css_class("nd-chip");
    cancel_btn.set_cursor_from_name(Some("pointer"));
    cancel_btn.set_valign(gtk4::Align::Center);

    confirm_bar.append(&confirm_label);
    confirm_bar.append(&confirm_progress);
    confirm_bar.append(&cancel_btn);
    deck.append(&confirm_bar);

    let status_hint = gtk4::Label::new(None);
    status_hint.add_css_class("nd-caption");
    deck.append(&status_hint);

    scrim.append(&deck);
    {
        let scrim_weak = scrim.downgrade();
        let deck_weak = deck.downgrade();
        let tx_c = ui_tx.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |_, _, x, y| {
            let (Some(scrim_c), Some(deck_c)) = (scrim_weak.upgrade(), deck_weak.upgrade()) else {
                return;
            };
            let inside_deck = scrim_c
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| w == deck_c || w.is_ancestor(&deck_c));
            if !inside_deck {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Close,
                });
            }
        });
        scrim.add_controller(click);
    }
    window.set_child(Some(&scrim));

    install_reliable_focus_grab(&window, &cards[0], &pending_focus);

    let shared = Rc::new(PowerShared {
        cards,
        card_badges,
        card_titles,
        uptime_badge,
        inhibitor_banner,
        inhibitor_prefix,
        inhibitor_detail,
        confirm_bar,
        confirm_label,
        confirm_progress,
        cancel_btn,
        status_hint,
        selected_idx: Cell::new(0),
        confirming_entry: Cell::new(None),
        countdown_state: Cell::new(None),
        confirm_timer: RefCell::new(None),
        inhibitors: RefCell::new(Vec::new()),
        inhibitor_gen: Cell::new(0),
        uptime_secs: Cell::new(None),
        uefi_available: Cell::new(uefi_available),
        locale: Cell::new(loc),
        ephemeral: model.ephemeral,
        ui_tx,
    });

    (window, title_label, shared, pending_focus)
}

pub(super) fn wire_interactions(window: &gtk4::ApplicationWindow, shared: &Rc<PowerShared>) {
    // Ensure zero active timers and discard stale inhibitor probes whenever the overlay hides.
    {
        let shared_weak = Rc::downgrade(shared);
        window.connect_hide(move |_| {
            let Some(shared_c) = shared_weak.upgrade() else {
                return;
            };
            shared_c.cancel_timer();
            shared_c.confirming_entry.set(None);
            shared_c
                .inhibitor_gen
                .set(shared_c.inhibitor_gen.get().wrapping_add(1));
            shared_c.sync_visuals();
        });
    }

    // Cancel button aborts countdown confirmation and returns focus to the selected card.
    {
        let shared_weak = Rc::downgrade(shared);
        shared.cancel_btn.connect_clicked(move |_| {
            let Some(shared_c) = shared_weak.upgrade() else {
                return;
            };
            shared_c.cancel_confirmation();
            let idx = shared_c
                .selected_idx
                .get()
                .min(shared_c.visible_count().saturating_sub(1));
            let _ = shared_c.cards[idx].grab_focus();
        });
    }

    for (idx, entry) in PowerEntry::ALL.into_iter().enumerate() {
        let shared_weak = Rc::downgrade(shared);
        shared.cards[idx].connect_clicked(move |_| {
            let Some(shared_c) = shared_weak.upgrade() else {
                return;
            };
            if idx >= shared_c.visible_count() {
                return;
            }
            shared_c.selected_idx.set(idx);
            shared_c.trigger_or_confirm(entry);
        });
    }

    let shared_weak = Rc::downgrade(shared);
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
        let Some(shared_c) = shared_weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if keyval == gdk4::Key::Escape {
            if shared_c.confirming_entry.get().is_some() {
                shared_c.cancel_confirmation();
            } else {
                shared_c.cancel_timer();
                shared_c
                    .inhibitor_gen
                    .set(shared_c.inhibitor_gen.get().wrapping_add(1));
                let _ = shared_c.ui_tx.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Close,
                });
            }
            return glib::Propagation::Stop;
        }

        if keyval == gdk4::Key::Left || keyval == gdk4::Key::Up || keyval == gdk4::Key::h {
            let next = shared_c.move_selection(-1);
            let _ = shared_c.cards[next].grab_focus();
            return glib::Propagation::Stop;
        }

        if keyval == gdk4::Key::Right
            || keyval == gdk4::Key::Down
            || keyval == gdk4::Key::Tab
            || keyval == gdk4::Key::ISO_Left_Tab
        {
            let delta = if keyval == gdk4::Key::ISO_Left_Tab {
                -1
            } else {
                1
            };
            let next = shared_c.move_selection(delta);
            let _ = shared_c.cards[next].grab_focus();
            return glib::Propagation::Stop;
        }

        if keyval == gdk4::Key::Return
            || keyval == gdk4::Key::KP_Enter
            || keyval == gdk4::Key::space
        {
            let idx = shared_c
                .selected_idx
                .get()
                .min(shared_c.visible_count().saturating_sub(1));
            let entry = PowerEntry::ALL[idx];
            shared_c.trigger_or_confirm(entry);
            return glib::Propagation::Stop;
        }

        if let Some((idx, entry)) = power_entry_for_key(keyval, shared_c.uefi_available.get()) {
            shared_c.selected_idx.set(idx);
            let _ = shared_c.cards[idx].grab_focus();
            shared_c.trigger_or_confirm(entry);
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    });
    window.add_controller(key_ctrl);
}
