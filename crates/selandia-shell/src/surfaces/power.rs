//! Surface 7A: Tactile `Power Overlay` (`namespace = "selandia-power"`, `KeyboardMode::Exclusive`).
//!
//! 5-card zero-entry tactile session power deck with single-key shortcuts (`L`/`S`/`E`/`R`/`P`,
//! `1`..`5`, arrow navigation, `Enter`, `Esc`), inline 2-step confirmation on destructive actions,
//! and strict single-language `ZhCn` / `EnUs` copy.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

pub struct PowerOverlaySurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    cards: [gtk4::Button; 5],
    card_badges: [gtk4::Label; 5],
    card_titles: [gtk4::Label; 5],
    status_hint: gtk4::Label,
    selected_idx: Rc<Cell<usize>>,
    confirming_action: Rc<Cell<Option<PowerActionKind>>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl PowerOverlaySurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "Selandia 电源控制", "Selandia Power Menu")));
        init_layer_window(
            &window,
            "selandia-power",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(-1);
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                window.set_anchor(edge, true);
                window.set_margin(edge, 0);
            }
        }

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));

        let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim.add_css_class("nyx-power-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let deck = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        deck.add_css_class("nyx-power-overlay");
        deck.set_halign(gtk4::Align::Center);
        deck.set_valign(gtk4::Align::Center);

        let title_label = gtk4::Label::new(Some(tr(loc, "会话与电源控制", "Session & Power")));
        title_label.add_css_class("nyx-section-title");
        deck.append(&title_label);

        let cards_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        cards_row.set_halign(gtk4::Align::Center);

        let selected_idx = Rc::new(Cell::new(0usize));
        let confirming_action: Rc<Cell<Option<PowerActionKind>>> = Rc::new(Cell::new(None));

        let status_hint = gtk4::Label::new(None);
        status_hint.add_css_class("nyx-caption");

        let built = PowerActionKind::ALL.map(|kind| {
            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-power-card");
            btn.set_cursor_from_name(Some("pointer"));

            let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            vbox.set_halign(gtk4::Align::Center);
            vbox.set_valign(gtk4::Align::Center);

            let key_lbl = gtk4::Label::new(Some(kind.display_badge(loc)));
            key_lbl.add_css_class("nyx-keycap");
            key_lbl.set_halign(gtk4::Align::Center);

            let icon = gtk4::Image::from_icon_name(kind.icon_name());
            icon.set_pixel_size(24);

            let act_lbl = gtk4::Label::new(Some(kind.title(loc)));

            vbox.append(&key_lbl);
            vbox.append(&icon);
            vbox.append(&act_lbl);
            btn.set_child(Some(&vbox));

            cards_row.append(&btn);
            (btn, key_lbl, act_lbl)
        });

        let cards = built.clone().map(|(b, _, _)| b);
        let card_badges = built.clone().map(|(_, k, _)| k);
        let card_titles = built.map(|(_, _, t)| t);

        deck.append(&cards_row);
        deck.append(&status_hint);
        scrim.append(&deck);
        window.set_child(Some(&scrim));

        install_reliable_focus_grab(&window, &cards[0], &pending_focus);

        let surface = Self {
            window,
            title_label,
            cards,
            card_badges,
            card_titles,
            status_hint,
            selected_idx,
            confirming_action,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.wire_interactions();
        surface.reset_state();
        surface
    }

    pub fn grab_initial_focus(&self) {
        let idx = self.selected_idx.get().min(4);
        trigger_reliable_focus_grab(&self.cards[idx], &self.pending_focus);
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "Selandia 电源控制", "Selandia Power Menu")));
        self.title_label
            .set_text(tr(loc, "会话与电源控制", "Session & Power"));
        for (idx, kind) in PowerActionKind::ALL.into_iter().enumerate() {
            self.card_badges[idx].set_text(kind.display_badge(loc));
            self.card_titles[idx].set_text(kind.title(loc));
        }
        self.sync_visuals();
    }

    pub fn reset_state(&self) {
        self.selected_idx.set(0);
        self.confirming_action.set(None);
        self.sync_visuals();
    }

    pub fn set_confirming_action(&self, action: Option<PowerActionKind>) {
        self.confirming_action.set(action);
        self.sync_visuals();
    }

    fn sync_visuals(&self) {
        sync_power_cards(
            &self.cards,
            &self.status_hint,
            self.selected_idx.get(),
            self.confirming_action.get(),
            self.locale.get(),
        );
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        if keyval == 0xff1b {
            if self.confirming_action.get().is_some() {
                self.confirming_action.set(None);
                self.sync_visuals();
                return false;
            }
            return true;
        }
        match keyval {
            0xff51 => {
                let next = (self.selected_idx.get() + 4) % 5;
                self.selected_idx.set(next);
                self.confirming_action.set(None);
                self.sync_visuals();
            }
            0xff53 | 0xff09 => {
                let next = (self.selected_idx.get() + 1) % 5;
                self.selected_idx.set(next);
                self.confirming_action.set(None);
                self.sync_visuals();
            }
            _ => {}
        }
        false
    }

    fn wire_interactions(&self) {
        for (idx, kind) in PowerActionKind::ALL.into_iter().enumerate() {
            let cards_c = self.cards.clone();
            let hint_c = self.status_hint.clone();
            let sel_c = Rc::clone(&self.selected_idx);
            let conf_c = Rc::clone(&self.confirming_action);
            let loc_c = Rc::clone(&self.locale);
            let tx_c = self.ui_tx.clone();
            self.cards[idx].connect_clicked(move |_| {
                sel_c.set(idx);
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, loc_c.get(), &tx_c);
            });
        }

        let cards_c = self.cards.clone();
        let hint_c = self.status_hint.clone();
        let sel_c = Rc::clone(&self.selected_idx);
        let conf_c = Rc::clone(&self.confirming_action);
        let loc_c = Rc::clone(&self.locale);
        let tx_c = self.ui_tx.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            let loc = loc_c.get();
            if keyval == gdk4::Key::Escape {
                if conf_c.get().is_some() {
                    conf_c.set(None);
                    sync_power_cards(&cards_c, &hint_c, sel_c.get(), None, loc);
                } else {
                    let _ = tx_c.send(UiEvent::Surface {
                        surface: ShellSurface::PowerMenu,
                        action: SurfaceAction::Close,
                    });
                }
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Left || keyval == gdk4::Key::h {
                let next = (sel_c.get() + 4) % 5;
                sel_c.set(next);
                conf_c.set(None);
                sync_power_cards(&cards_c, &hint_c, next, None, loc);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Right
                || keyval == gdk4::Key::l
                || keyval == gdk4::Key::Tab
                || keyval == gdk4::Key::ISO_Left_Tab
            {
                let next = if keyval == gdk4::Key::ISO_Left_Tab {
                    (sel_c.get() + 4) % 5
                } else {
                    (sel_c.get() + 1) % 5
                };
                sel_c.set(next);
                conf_c.set(None);
                sync_power_cards(&cards_c, &hint_c, next, None, loc);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Return
                || keyval == gdk4::Key::KP_Enter
                || keyval == gdk4::Key::space
            {
                let kind = PowerActionKind::ALL[sel_c.get()];
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, loc, &tx_c);
                return glib::Propagation::Stop;
            }

            let shortcut_kind = match keyval.to_lower() {
                gdk4::Key::l | gdk4::Key::_1 => Some((0, PowerActionKind::Lock)),
                gdk4::Key::s | gdk4::Key::_2 => Some((1, PowerActionKind::Suspend)),
                gdk4::Key::e | gdk4::Key::_3 => Some((2, PowerActionKind::Logout)),
                gdk4::Key::r | gdk4::Key::_4 => Some((3, PowerActionKind::Reboot)),
                gdk4::Key::p | gdk4::Key::_5 => Some((4, PowerActionKind::PowerOff)),
                _ => None,
            };

            if let Some((idx, kind)) = shortcut_kind {
                sel_c.set(idx);
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, loc, &tx_c);
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
        self.window.add_controller(key_ctrl);
    }
}

fn trigger_or_confirm_power(
    kind: PowerActionKind,
    cards: &[gtk4::Button; 5],
    hint: &gtk4::Label,
    sel: &Rc<Cell<usize>>,
    confirming: &Rc<Cell<Option<PowerActionKind>>>,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    if !kind.requires_confirmation() || confirming.get() == Some(kind) {
        confirming.set(None);
        let _ = tx.send(UiEvent::Surface {
            surface: ShellSurface::PowerMenu,
            action: SurfaceAction::Close,
        });
        let _ = tx.send(UiEvent::ExecutePowerAction(kind));
    } else {
        confirming.set(Some(kind));
        sync_power_cards(cards, hint, sel.get(), Some(kind), locale);
    }
}

fn sync_power_cards(
    cards: &[gtk4::Button; 5],
    hint: &gtk4::Label,
    selected_idx: usize,
    confirming: Option<PowerActionKind>,
    locale: UiLocale,
) {
    for (i, card) in cards.iter().enumerate() {
        let kind = PowerActionKind::ALL[i];
        if i == selected_idx {
            card.add_css_class("selected");
        } else {
            card.remove_css_class("selected");
        }
        if confirming == Some(kind) {
            card.add_css_class("confirming");
        } else {
            card.remove_css_class("confirming");
        }
    }

    if let Some(kind) = confirming {
        let txt = match locale {
            UiLocale::ZhCn => format!("请再次按 Enter 确认{} · 按 Esc 取消", kind.title(locale)),
            UiLocale::EnUs => format!(
                "Press [{}] or Enter again to confirm {} · Esc to cancel",
                kind.key_badge(),
                kind.title(locale)
            ),
        };
        hint.set_text(&txt);
    } else {
        hint.set_text(tr(
            locale,
            "方向键或数字键 1-5 选择 · Enter 确认 · Esc 取消",
            "Press L Lock · S Suspend · E Log Out · R Reboot · P Power Off · Esc Cancel",
        ));
    }
}
