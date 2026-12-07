//! Surface 7A: Tactile `Power Overlay` (`namespace = "selandia-power"`, `KeyboardMode::Exclusive`).
//!
//! 5-card zero-entry tactile session power deck (`[L] 锁屏`, `[S] 睡眠`, `[E] 注销`,
//! `[R] 重启`, `[P] 关机`) with single-key shortcuts (`L`/`S`/`E`/`R`/`P`/`Esc`),
//! arrow navigation, and inline 2-step confirmation on destructive actions.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_ipc::{ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, UiEvent};
use crate::surfaces::init_layer_window;

pub struct PowerOverlaySurface {
    pub window: gtk4::ApplicationWindow,
    cards: [gtk4::Button; 5],
    status_hint: gtk4::Label,
    selected_idx: Rc<Cell<usize>>,
    confirming_action: Rc<Cell<Option<PowerActionKind>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl PowerOverlaySurface {
    pub fn new(app: &gtk4::Application, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Power Overlay"));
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

        let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim.add_css_class("nyx-power-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let deck = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        deck.add_css_class("nyx-power-overlay");
        deck.set_halign(gtk4::Align::Center);
        deck.set_valign(gtk4::Align::Center);

        let title = gtk4::Label::new(Some("会话与电源控制 · Power Deck"));
        title.add_css_class("nyx-section-title");
        deck.append(&title);

        let cards_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        cards_row.set_halign(gtk4::Align::Center);

        let selected_idx = Rc::new(Cell::new(0usize));
        let confirming_action: Rc<Cell<Option<PowerActionKind>>> = Rc::new(Cell::new(None));

        let status_hint = gtk4::Label::new(Some(
            "按 L 锁屏 · S 睡眠 · E 注销 · R 重启 · P 关机 · Esc 取消",
        ));
        status_hint.add_css_class("nyx-caption");

        let cards = PowerActionKind::ALL.map(|kind| {
            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-power-card");
            btn.set_cursor_from_name(Some("pointer"));

            let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            vbox.set_halign(gtk4::Align::Center);
            vbox.set_valign(gtk4::Align::Center);

            let key_lbl = gtk4::Label::new(Some(kind.key_badge()));
            key_lbl.add_css_class("nyx-keycap");
            key_lbl.set_halign(gtk4::Align::Center);

            let icon = gtk4::Image::from_icon_name(kind.icon_name());
            icon.set_pixel_size(24);

            let zh_lbl = gtk4::Label::new(Some(kind.title_zh()));
            let en_lbl = gtk4::Label::new(Some(kind.subtitle_en()));
            en_lbl.add_css_class("nyx-caption");

            vbox.append(&key_lbl);
            vbox.append(&icon);
            vbox.append(&zh_lbl);
            vbox.append(&en_lbl);
            btn.set_child(Some(&vbox));

            cards_row.append(&btn);
            btn
        });

        deck.append(&cards_row);
        deck.append(&status_hint);
        scrim.append(&deck);
        window.set_child(Some(&scrim));

        let surface = Self {
            window,
            cards,
            status_hint,
            selected_idx,
            confirming_action,
            ui_tx,
        };
        surface.wire_interactions();
        surface.reset_state();
        surface
    }

    pub fn reset_state(&self) {
        self.selected_idx.set(0);
        self.confirming_action.set(None);
        self.sync_visuals();
    }

    fn sync_visuals(&self) {
        sync_power_cards(
            &self.cards,
            &self.status_hint,
            self.selected_idx.get(),
            self.confirming_action.get(),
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
            let tx_c = self.ui_tx.clone();
            self.cards[idx].connect_clicked(move |_| {
                sel_c.set(idx);
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, &tx_c);
            });
        }

        let cards_c = self.cards.clone();
        let hint_c = self.status_hint.clone();
        let sel_c = Rc::clone(&self.selected_idx);
        let conf_c = Rc::clone(&self.confirming_action);
        let tx_c = self.ui_tx.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk4::Key::Escape {
                if conf_c.get().is_some() {
                    conf_c.set(None);
                    sync_power_cards(&cards_c, &hint_c, sel_c.get(), None);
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
                sync_power_cards(&cards_c, &hint_c, next, None);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Right || keyval == gdk4::Key::Tab {
                let next = (sel_c.get() + 1) % 5;
                sel_c.set(next);
                conf_c.set(None);
                sync_power_cards(&cards_c, &hint_c, next, None);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter || keyval == gdk4::Key::space {
                let kind = PowerActionKind::ALL[sel_c.get()];
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, &tx_c);
                return glib::Propagation::Stop;
            }

            let shortcut_kind = match keyval.to_lower() {
                gdk4::Key::l => Some((0, PowerActionKind::Lock)),
                gdk4::Key::s => Some((1, PowerActionKind::Suspend)),
                gdk4::Key::e => Some((2, PowerActionKind::Logout)),
                gdk4::Key::r => Some((3, PowerActionKind::Reboot)),
                gdk4::Key::p => Some((4, PowerActionKind::PowerOff)),
                _ => None,
            };

            if let Some((idx, kind)) = shortcut_kind {
                sel_c.set(idx);
                trigger_or_confirm_power(kind, &cards_c, &hint_c, &sel_c, &conf_c, &tx_c);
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
        sync_power_cards(cards, hint, sel.get(), Some(kind));
    }
}

fn sync_power_cards(
    cards: &[gtk4::Button; 5],
    hint: &gtk4::Label,
    selected_idx: usize,
    confirming: Option<PowerActionKind>,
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
        hint.set_text(&format!(
            "请再次按 [{}] 或 Enter 确认{} · 按 Esc 取消",
            kind.key_badge(),
            kind.title_zh()
        ));
    } else {
        hint.set_text("按 L 锁屏 · S 睡眠 · E 注销 · R 重启 · P 关机 · Esc 取消");
    }
}
