//! Surface 7A: Tactile `Power Overlay` (`namespace = "selandia-power"`, `KeyboardMode::Exclusive`).
//!
//! 5-card zero-entry tactile session power deck with single-key shortcuts (`L`/`S`/`E`/`R`/`P`,
//! `1`..`5`, arrow navigation, `Enter`, `Esc`), inline 2-step confirmation on destructive actions,
//! and strict single-language `ZhCn` / `EnUs` copy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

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
    confirm_timer: Rc<RefCell<Option<glib::SourceId>>>,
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
        let confirm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        let status_hint = gtk4::Label::new(None);
        status_hint.add_css_class("nyx-caption");

        let built = PowerActionKind::ALL.map(|kind| {
            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-power-card");
            btn.set_cursor_from_name(Some("pointer"));
            let card_title = kind.title(loc);
            btn.set_tooltip_text(Some(card_title));
            btn.update_property(&[gtk4::accessible::Property::Label(card_title)]);

            let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            vbox.set_halign(gtk4::Align::Center);
            vbox.set_valign(gtk4::Align::Center);

            let idx = PowerActionKind::ALL
                .iter()
                .position(|k| *k == kind)
                .unwrap_or(0);
            let badge_txt = power_card_badge(idx, kind, loc);
            let key_lbl = gtk4::Label::new(Some(&badge_txt));
            key_lbl.add_css_class("nyx-keycap");
            key_lbl.add_css_class("nyx-tabular");
            key_lbl.set_halign(gtk4::Align::Center);

            let icon = gtk4::Image::from_icon_name(kind.icon_name());
            icon.set_pixel_size(32);

            let act_lbl = gtk4::Label::new(Some(kind.title(loc)));
            act_lbl.add_css_class("nyx-section-title");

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

        let cards_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .build();
        cards_scroller.set_child(Some(&cards_row));
        deck.append(&cards_scroller);
        deck.append(&status_hint);
        scrim.append(&deck);
        {
            let scrim_c = scrim.clone();
            let deck_c = deck.clone();
            let tx_c = ui_tx.clone();
            let click = gtk4::GestureClick::new();
            click.set_button(1);
            click.connect_released(move |_, _, x, y| {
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

        let surface = Self {
            window,
            title_label,
            cards,
            card_badges,
            card_titles,
            status_hint,
            selected_idx,
            confirming_action,
            confirm_timer,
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
            let card_title = kind.title(loc);
            self.card_badges[idx].set_text(&power_card_badge(idx, kind, loc));
            self.card_titles[idx].set_text(card_title);
            self.cards[idx].set_tooltip_text(Some(card_title));
            self.cards[idx].update_property(&[gtk4::accessible::Property::Label(card_title)]);
        }
        self.sync_visuals();
    }

    pub fn reset_state(&self) {
        if let Some(src) = self.confirm_timer.borrow_mut().take() {
            src.remove();
        }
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
                if let Some(src) = self.confirm_timer.borrow_mut().take() {
                    src.remove();
                }
                self.confirming_action.set(None);
                self.sync_visuals();
                return false;
            }
            return true;
        }
        match keyval {
            0xff51 => {
                if let Some(src) = self.confirm_timer.borrow_mut().take() {
                    src.remove();
                }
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
            0x0031..=0x0035 => {
                let idx = (keyval - 0x0031) as usize;
                let kind = PowerActionKind::ALL[idx];
                self.selected_idx.set(idx);
                if kind.requires_confirmation() {
                    if self.confirming_action.get() == Some(kind) {
                        self.confirming_action.set(None);
                    } else {
                        self.confirming_action.set(Some(kind));
                    }
                } else {
                    self.confirming_action.set(None);
                }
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
            let timer_c = Rc::clone(&self.confirm_timer);
            let loc_c = Rc::clone(&self.locale);
            let tx_c = self.ui_tx.clone();
            self.cards[idx].connect_clicked(move |_| {
                sel_c.set(idx);
                trigger_or_confirm_power(
                    kind,
                    &cards_c,
                    &hint_c,
                    &sel_c,
                    &conf_c,
                    &timer_c,
                    loc_c.get(),
                    &tx_c,
                );
            });
        }

        let cards_c = self.cards.clone();
        let hint_c = self.status_hint.clone();
        let sel_c = Rc::clone(&self.selected_idx);
        let conf_c = Rc::clone(&self.confirming_action);
        let timer_c = Rc::clone(&self.confirm_timer);
        let loc_c = Rc::clone(&self.locale);
        let tx_c = self.ui_tx.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            let loc = loc_c.get();
            if keyval == gdk4::Key::Escape {
                if conf_c.get().is_some() {
                    if let Some(src) = timer_c.borrow_mut().take() {
                        src.remove();
                    }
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

            if keyval == gdk4::Key::Left || keyval == gdk4::Key::Up || keyval == gdk4::Key::h {
                if let Some(src) = timer_c.borrow_mut().take() {
                    src.remove();
                }
                let next = (sel_c.get() + 4) % 5;
                sel_c.set(next);
                conf_c.set(None);
                sync_power_cards(&cards_c, &hint_c, next, None, loc);
                let _ = cards_c[next].grab_focus();
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Right
                || keyval == gdk4::Key::Down
                || keyval == gdk4::Key::Tab
                || keyval == gdk4::Key::ISO_Left_Tab
            {
                if let Some(src) = timer_c.borrow_mut().take() {
                    src.remove();
                }
                let next = if keyval == gdk4::Key::ISO_Left_Tab {
                    (sel_c.get() + 4) % 5
                } else {
                    (sel_c.get() + 1) % 5
                };
                sel_c.set(next);
                conf_c.set(None);
                sync_power_cards(&cards_c, &hint_c, next, None, loc);
                let _ = cards_c[next].grab_focus();
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Return
                || keyval == gdk4::Key::KP_Enter
                || keyval == gdk4::Key::space
            {
                let kind = PowerActionKind::ALL[sel_c.get()];
                trigger_or_confirm_power(
                    kind,
                    &cards_c,
                    &hint_c,
                    &sel_c,
                    &conf_c,
                    &timer_c,
                    loc,
                    &tx_c,
                );
                return glib::Propagation::Stop;
            }

            if let Some((idx, kind)) = power_action_for_key(keyval) {
                sel_c.set(idx);
                let _ = cards_c[idx].grab_focus();
                trigger_or_confirm_power(
                    kind,
                    &cards_c,
                    &hint_c,
                    &sel_c,
                    &conf_c,
                    &timer_c,
                    loc,
                    &tx_c,
                );
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
        self.window.add_controller(key_ctrl);
    }
}

#[allow(clippy::too_many_arguments)]
fn trigger_or_confirm_power(
    kind: PowerActionKind,
    cards: &[gtk4::Button; 5],
    hint: &gtk4::Label,
    sel: &Rc<Cell<usize>>,
    confirming: &Rc<Cell<Option<PowerActionKind>>>,
    confirm_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    if let Some(src) = confirm_timer.borrow_mut().take() {
        src.remove();
    }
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
        let cards_c = cards.clone();
        let hint_c = hint.clone();
        let sel_c = Rc::clone(sel);
        let conf_c = Rc::clone(confirming);
        let timer_c = Rc::clone(confirm_timer);
        let src = glib::timeout_add_local_once(Duration::from_secs(5), move || {
            *timer_c.borrow_mut() = None;
            conf_c.set(None);
            sync_power_cards(&cards_c, &hint_c, sel_c.get(), None, locale);
        });
        *confirm_timer.borrow_mut() = Some(src);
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
            card.add_css_class("nyx-action-danger");
        } else {
            card.remove_css_class("confirming");
            card.remove_css_class("nyx-action-danger");
        }
    }

    if let Some(kind) = confirming {
        hint.add_css_class("error");
        let num = PowerActionKind::ALL
            .iter()
            .position(|k| *k == kind)
            .map_or(1, |i| i + 1);
        let txt = match locale {
            UiLocale::ZhCn => {
                format!("危险操作：请再次按 {num} 或 Enter 确认{} · Esc 取消", kind.title(locale))
            }
            UiLocale::EnUs => format!(
                "Armed: Press {num} / [{}] or Enter again to confirm {} · Esc to cancel",
                kind.key_badge(),
                kind.title(locale)
            ),
        };
        hint.set_text(&txt);
    } else {
        hint.remove_css_class("error");
        hint.set_text(tr(
            locale,
            "方向键或数字键 1-5 选择 · Enter 确认 · Esc 取消",
            "Keys 1–5 or L Lock · S Suspend · E Log Out · R Reboot · P Power Off · Esc Cancel",
        ));
    }
}

pub(crate) fn power_card_badge(idx: usize, kind: PowerActionKind, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{}", idx + 1),
        UiLocale::EnUs => format!("{} · {}", idx + 1, kind.key_badge()),
    }
}

pub(crate) fn power_action_for_key(keyval: gdk4::Key) -> Option<(usize, PowerActionKind)> {
    match keyval.to_lower() {
        gdk4::Key::l | gdk4::Key::_1 | gdk4::Key::KP_1 => Some((0, PowerActionKind::Lock)),
        gdk4::Key::s | gdk4::Key::_2 | gdk4::Key::KP_2 => Some((1, PowerActionKind::Suspend)),
        gdk4::Key::e | gdk4::Key::_3 | gdk4::Key::KP_3 => Some((2, PowerActionKind::Logout)),
        gdk4::Key::r | gdk4::Key::_4 | gdk4::Key::KP_4 => Some((3, PowerActionKind::Reboot)),
        gdk4::Key::p | gdk4::Key::_5 | gdk4::Key::KP_5 => Some((4, PowerActionKind::PowerOff)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_menu_numeric_hotkeys_1_to_5_map_cleanly_with_destructive_safety() {
        let cases = [
            (gdk4::Key::_1, gdk4::Key::KP_1, 0, PowerActionKind::Lock, false),
            (gdk4::Key::_2, gdk4::Key::KP_2, 1, PowerActionKind::Suspend, false),
            (gdk4::Key::_3, gdk4::Key::KP_3, 2, PowerActionKind::Logout, true),
            (gdk4::Key::_4, gdk4::Key::KP_4, 3, PowerActionKind::Reboot, true),
            (gdk4::Key::_5, gdk4::Key::KP_5, 4, PowerActionKind::PowerOff, true),
        ];
        for (k, kp, idx, kind, destructive) in cases {
            assert_eq!(power_action_for_key(k), Some((idx, kind)));
            assert_eq!(power_action_for_key(kp), Some((idx, kind)));
            assert_eq!(kind.requires_confirmation(), destructive);
            assert_eq!(power_card_badge(idx, kind, UiLocale::ZhCn), format!("{}", idx + 1));
        }
        assert_eq!(power_action_for_key(gdk4::Key::a), None);
    }
}
