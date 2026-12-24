//! Surface 7A: Tactile `Power Overlay` (`namespace = "niridesk-power"`, `KeyboardMode::Exclusive`).
//!
//! Responsibilities:
//! - Renders a zero-entry tactile session power deck (5 core actions: Lock / Suspend / Log Out /
//!   Reboot / Power Off, plus an optional 6th UEFI Firmware Setup card when `/sys/firmware/efi`
//!   exists — auto-hidden on legacy BIOS systems per `AGENTS.md` Rule 1).
//! - Displays a live tabular (`/proc/uptime`) uptime micro-badge refreshed only on open (0% CPU
//!   when closed).
//! - Coordinates off-thread `systemd-inhibit` probing (`gio::spawn_blocking`) via [`inhibitors`],
//!   rendering a subtle amber banner with `.nd-user-content` on dynamic app/reason text and
//!   hiding gracefully when absent or idle.
//! - Provides a cancelable `3s -> 2s -> 1s` visual countdown confirmation with progress bar and
//!   explicit Cancel button (`Esc` or click aborts cleanly and tears down the timer; 0 timers when
//!   closed or idle).
//!
//! Explicit non-responsibilities / isolation:
//! - Pure `/proc/uptime`, EFI probe, inhibitor parser, `resolve_system_bin`, bounded command
//!   runner, and countdown state machine live in [`inhibitors`].
//! - Does NOT modify `state.rs`, `dbus_bridge.rs`, CSS sheets, or system configuration files.
//! - Executes `systemctl reboot --firmware-setup` only after confirmation (zero `sudo`), and
//!   skips it completely in `ephemeral` mode.
//! - Reuses existing GTK 4.12 `.nd-*` design classes and preserves strict single-language
//!   `ZhCn` / `EnUs` UI copy.

mod inhibitors;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

use inhibitors::{
    CountdownState, CountdownTick, EFI_FIRMWARE_PATH, PROC_UPTIME_PATH, PowerInhibitor,
    fetch_inhibitors_bounded, format_inhibitor_banner, format_uptime_localized,
    has_efi_firmware_at, parse_proc_uptime_secs, trigger_uefi_firmware_reboot,
};

const MAX_CARDS: usize = 6;
const UEFI_CARD_IDX: usize = 5;
const LOGOUT_DISARM_SECS: u64 = 5;
pub(crate) const DESTRUCTIVE_COUNTDOWN_SECS: u8 = 3;

/// Internal action enum uniting the 5 shared `PowerActionKind` actions with the optional
/// UEFI firmware setup reboot entry (kept local so `state.rs` and `dbus_bridge.rs` stay untouched).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerEntry {
    Standard(PowerActionKind),
    UefiFirmware,
}

impl PowerEntry {
    pub(crate) const ALL: [Self; MAX_CARDS] = [
        Self::Standard(PowerActionKind::Lock),
        Self::Standard(PowerActionKind::Suspend),
        Self::Standard(PowerActionKind::Logout),
        Self::Standard(PowerActionKind::Reboot),
        Self::Standard(PowerActionKind::PowerOff),
        Self::UefiFirmware,
    ];

    pub(crate) const fn requires_confirmation(self) -> bool {
        match self {
            Self::Standard(kind) => kind.requires_confirmation(),
            Self::UefiFirmware => true,
        }
    }

    /// Destructive power-state transitions use a visible cancelable `3s -> 2s -> 1s` countdown.
    /// Session logout uses a manual 2-step arm/confirm with a 5s auto-disarm so it never logs out
    /// accidentally on a brief distraction.
    pub(crate) const fn uses_countdown(self) -> bool {
        matches!(
            self,
            Self::Standard(PowerActionKind::Reboot)
                | Self::Standard(PowerActionKind::PowerOff)
                | Self::UefiFirmware
        )
    }

    pub(crate) const fn key_badge(self) -> &'static str {
        match self {
            Self::Standard(kind) => kind.key_badge(),
            Self::UefiFirmware => "U",
        }
    }

    pub(crate) const fn title(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Standard(kind), loc) => kind.title(loc),
            (Self::UefiFirmware, UiLocale::ZhCn) => "进入 UEFI 固件",
            (Self::UefiFirmware, UiLocale::EnUs) => "UEFI Setup",
        }
    }

    pub(crate) const fn icon_name(self) -> &'static str {
        match self {
            Self::Standard(kind) => kind.icon_name(),
            Self::UefiFirmware => "preferences-system-symbolic",
        }
    }

    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|e| *e == self).unwrap_or(0)
    }
}

/// Shared widget and reactive state bundle for closures inside `PowerOverlaySurface`.
struct PowerShared {
    cards: [gtk4::Button; MAX_CARDS],
    card_badges: [gtk4::Label; MAX_CARDS],
    card_titles: [gtk4::Label; MAX_CARDS],
    uptime_badge: gtk4::Label,
    inhibitor_banner: gtk4::Box,
    inhibitor_prefix: gtk4::Label,
    inhibitor_detail: gtk4::Label,
    confirm_bar: gtk4::Box,
    confirm_label: gtk4::Label,
    confirm_progress: gtk4::LevelBar,
    cancel_btn: gtk4::Button,
    status_hint: gtk4::Label,
    selected_idx: Cell<usize>,
    confirming_entry: Cell<Option<PowerEntry>>,
    countdown_state: Cell<Option<CountdownState>>,
    confirm_timer: RefCell<Option<glib::SourceId>>,
    inhibitors: RefCell<Vec<PowerInhibitor>>,
    inhibitor_gen: Cell<u64>,
    uptime_secs: Cell<Option<u64>>,
    uefi_available: Cell<bool>,
    locale: Cell<UiLocale>,
    ephemeral: bool,
    ui_tx: UnboundedSender<UiEvent>,
}

impl PowerShared {
    fn visible_count(&self) -> usize {
        if self.uefi_available.get() {
            MAX_CARDS
        } else {
            UEFI_CARD_IDX
        }
    }

    fn cancel_timer(&self) {
        if let Some(src) = self.confirm_timer.borrow_mut().take() {
            src.remove();
        }
        self.countdown_state.set(None);
    }

    fn cancel_confirmation(&self) {
        self.cancel_timer();
        self.confirming_entry.set(None);
        self.sync_visuals();
    }

    fn sync_uptime(&self) {
        let loc = self.locale.get();
        if let Some(secs) = self.uptime_secs.get() {
            self.uptime_badge
                .set_text(&format_uptime_localized(secs, loc));
            self.uptime_badge.set_visible(true);
        } else {
            self.uptime_badge.set_text("");
            self.uptime_badge.set_visible(false);
        }
    }

    fn sync_inhibitors(&self) {
        let loc = self.locale.get();
        let list = self.inhibitors.borrow();
        if list.is_empty() {
            self.inhibitor_banner.set_visible(false);
            self.inhibitor_prefix.set_text("");
            self.inhibitor_detail.set_text("");
            return;
        }
        let (prefix, detail) = format_inhibitor_banner(&list, loc);
        self.inhibitor_prefix.set_text(&prefix);
        self.inhibitor_detail.set_text(&detail);
        self.inhibitor_banner.set_visible(true);
    }

    fn sync_visuals(&self) {
        let loc = self.locale.get();
        let uefi = self.uefi_available.get();
        let count = self.visible_count();
        let sel = self.selected_idx.get().min(count.saturating_sub(1));
        self.selected_idx.set(sel);
        let confirming = self
            .confirming_entry
            .get()
            .filter(|e| uefi || !matches!(e, PowerEntry::UefiFirmware));
        let countdown = self.countdown_state.get();

        for (i, card) in self.cards.iter().enumerate() {
            let entry = PowerEntry::ALL[i];
            let visible = uefi || !matches!(entry, PowerEntry::UefiFirmware);
            card.set_visible(visible);
            if i == sel && visible {
                card.add_css_class("selected");
            } else {
                card.remove_css_class("selected");
            }
            if confirming == Some(entry) && visible {
                card.add_css_class("confirming");
                card.add_css_class("nd-action-danger");
            } else {
                card.remove_css_class("confirming");
                card.remove_css_class("nd-action-danger");
            }
        }

        if let Some(entry) = confirming {
            let num = entry.index() + 1;
            if entry.uses_countdown() {
                let state =
                    countdown.unwrap_or_else(|| CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS));
                self.confirm_label
                    .set_text(&format_countdown_prompt(entry, state.remaining_secs(), loc));
                self.confirm_progress.set_value(state.fraction());
                self.confirm_progress.set_visible(true);
            } else {
                let txt = match loc {
                    UiLocale::ZhCn => format!("请再次按 {num} 或 Enter 确认{}", entry.title(loc)),
                    UiLocale::EnUs => format!(
                        "Press {num} / [{}] or Enter again to confirm {}",
                        entry.key_badge(),
                        entry.title(loc)
                    ),
                };
                self.confirm_label.set_text(&txt);
                self.confirm_progress.set_visible(false);
            }
            self.confirm_bar.set_visible(true);
            self.status_hint.set_visible(false);
        } else {
            self.confirm_bar.set_visible(false);
            self.confirm_progress.set_visible(false);
            self.status_hint.remove_css_class("error");
            self.status_hint.set_visible(true);
            let hint_txt = if uefi {
                tr(
                    loc,
                    "方向键或数字键 1-6 选择 · Enter 确认 · Esc 取消",
                    "Keys 1–6 or L Lock · S Suspend · E Log Out · R Reboot · P Power Off · U UEFI · Esc Cancel",
                )
            } else {
                tr(
                    loc,
                    "方向键或数字键 1-5 选择 · Enter 确认 · Esc 取消",
                    "Keys 1–5 or L Lock · S Suspend · E Log Out · R Reboot · P Power Off · Esc Cancel",
                )
            };
            self.status_hint.set_text(hint_txt);
        }
    }

    fn execute_entry(&self, entry: PowerEntry) {
        self.cancel_timer();
        self.confirming_entry.set(None);
        // Bump generation so any in-flight inhibitor probe finishes silently after close.
        self.inhibitor_gen
            .set(self.inhibitor_gen.get().wrapping_add(1));
        let _ = self.ui_tx.send(UiEvent::Surface {
            surface: ShellSurface::PowerMenu,
            action: SurfaceAction::Close,
        });
        match entry {
            PowerEntry::Standard(kind) => {
                let _ = self.ui_tx.send(UiEvent::ExecutePowerAction(kind));
            }
            PowerEntry::UefiFirmware => {
                if self.ephemeral {
                    tracing::info!("ephemeral mode: skipping UEFI firmware setup reboot");
                    return;
                }
                gio::spawn_blocking(|| {
                    if let Err(err) = trigger_uefi_firmware_reboot() {
                        tracing::warn!(error = %err, "failed to reboot into UEFI firmware setup");
                    }
                });
            }
        }
    }

    fn trigger_or_confirm(self: &Rc<Self>, entry: PowerEntry) {
        let already_armed = self.confirming_entry.get() == Some(entry);
        self.cancel_timer();

        if !entry.requires_confirmation() || already_armed {
            self.execute_entry(entry);
            return;
        }

        self.confirming_entry.set(Some(entry));
        if entry.uses_countdown() {
            let state = CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS);
            self.countdown_state.set(Some(state));
            self.sync_visuals();

            let shared_c = Rc::clone(self);
            let src = glib::timeout_add_local(Duration::from_secs(1), move || {
                // Guard against stale callbacks if state changed externally.
                if shared_c.confirming_entry.get() != Some(entry) {
                    *shared_c.confirm_timer.borrow_mut() = None;
                    shared_c.countdown_state.set(None);
                    return glib::ControlFlow::Break;
                }
                let Some(mut st) = shared_c.countdown_state.get() else {
                    *shared_c.confirm_timer.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                match st.tick() {
                    CountdownTick::Running { .. } => {
                        shared_c.countdown_state.set(Some(st));
                        shared_c.sync_visuals();
                        glib::ControlFlow::Continue
                    }
                    CountdownTick::Complete => {
                        *shared_c.confirm_timer.borrow_mut() = None;
                        shared_c.countdown_state.set(None);
                        shared_c.execute_entry(entry);
                        glib::ControlFlow::Break
                    }
                }
            });
            *self.confirm_timer.borrow_mut() = Some(src);
        } else {
            self.countdown_state.set(None);
            self.sync_visuals();

            let shared_c = Rc::clone(self);
            let src = glib::timeout_add_local_once(
                Duration::from_secs(LOGOUT_DISARM_SECS),
                move || {
                    *shared_c.confirm_timer.borrow_mut() = None;
                    if shared_c.confirming_entry.get() == Some(entry) {
                        shared_c.confirming_entry.set(None);
                        shared_c.sync_visuals();
                    }
                },
            );
            *self.confirm_timer.borrow_mut() = Some(src);
        }
    }

    fn move_selection(&self, delta: isize) -> usize {
        self.cancel_timer();
        let count = self.visible_count() as isize;
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).rem_euclid(count) as usize;
        self.selected_idx.set(next);
        self.confirming_entry.set(None);
        self.sync_visuals();
        next
    }

    fn refresh_uptime(&self) {
        let parsed = std::fs::read_to_string(PROC_UPTIME_PATH)
            .ok()
            .and_then(|raw| parse_proc_uptime_secs(&raw));
        self.uptime_secs.set(parsed);
        self.sync_uptime();
    }

    fn spawn_inhibitor_probe(self: &Rc<Self>) {
        let next_gen = self.inhibitor_gen.get().wrapping_add(1);
        self.inhibitor_gen.set(next_gen);
        self.inhibitors.borrow_mut().clear();
        self.sync_inhibitors();

        if self.ephemeral {
            return;
        }

        let shared_weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let blockers = gio::spawn_blocking(fetch_inhibitors_bounded)
                .await
                .unwrap_or_default();
            let Some(shared) = shared_weak.upgrade() else {
                return;
            };
            if shared.inhibitor_gen.get() != next_gen {
                return;
            }
            *shared.inhibitors.borrow_mut() = blockers;
            shared.sync_inhibitors();
        });
    }
}

pub struct PowerOverlaySurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    shared: Rc<PowerShared>,
    pending_focus: Rc<Cell<bool>>,
}

impl Drop for PowerOverlaySurface {
    fn drop(&mut self) {
        self.shared.cancel_timer();
        self.shared
            .inhibitor_gen
            .set(self.shared.inhibitor_gen.get().wrapping_add(1));
    }
}

impl PowerOverlaySurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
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

        if gtk4_layer_shell::is_supported() {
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

        let surface = Self {
            window,
            title_label,
            shared,
            pending_focus,
        };
        surface.wire_interactions();
        surface.shared.refresh_uptime();
        surface.shared.sync_visuals();
        surface
    }

    pub fn grab_initial_focus(&self) {
        let idx = self
            .shared
            .selected_idx
            .get()
            .min(self.shared.visible_count().saturating_sub(1));
        trigger_reliable_focus_grab(&self.shared.cards[idx], &self.pending_focus);
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.shared.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk 电源控制", "NiriDesk Power Menu")));
        self.title_label
            .set_text(tr(loc, "会话与电源控制", "Session & Power"));
        self.shared.cancel_btn.set_label(tr(loc, "取消", "Cancel"));
        for (idx, entry) in PowerEntry::ALL.into_iter().enumerate() {
            let card_title = entry.title(loc);
            self.shared.card_badges[idx].set_text(&power_entry_badge(idx, entry, loc));
            self.shared.card_titles[idx].set_text(card_title);
            self.shared.cards[idx].set_tooltip_text(Some(card_title));
            self.shared.cards[idx]
                .update_property(&[gtk4::accessible::Property::Label(card_title)]);
        }
        self.shared.sync_uptime();
        self.shared.sync_inhibitors();
        self.shared.sync_visuals();
    }

    /// Resets transient confirmation state and refreshes uptime + inhibitor blockers when opened.
    pub fn reset_state(&self) {
        self.shared.cancel_timer();
        self.shared.selected_idx.set(0);
        self.shared.confirming_entry.set(None);
        self.shared.refresh_uptime();
        self.shared.spawn_inhibitor_probe();
        self.shared.sync_visuals();
    }

    /// Sets the confirming state directly without starting an uncontrolled timer (used by
    /// synchronous widget audits and offscreen tests).
    pub fn set_confirming_action(&self, action: Option<PowerActionKind>) {
        self.shared.cancel_timer();
        let entry = action.map(PowerEntry::Standard);
        self.shared.confirming_entry.set(entry);
        if let Some(e) = entry
            && e.uses_countdown()
        {
            self.shared
                .countdown_state
                .set(Some(CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS)));
        }
        self.shared.sync_visuals();
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        if keyval == 0xff1b {
            if self.shared.confirming_entry.get().is_some() {
                self.shared.cancel_confirmation();
                return false;
            }
            return true;
        }
        match keyval {
            0xff51 => {
                self.shared.move_selection(-1);
            }
            0xff53 | 0xff09 => {
                self.shared.move_selection(1);
            }
            0x0031..=0x0036 => {
                let idx = (keyval - 0x0031) as usize;
                if idx < self.shared.visible_count() {
                    let entry = PowerEntry::ALL[idx];
                    self.shared.cancel_timer();
                    self.shared.selected_idx.set(idx);
                    if entry.requires_confirmation() {
                        if self.shared.confirming_entry.get() == Some(entry) {
                            self.shared.confirming_entry.set(None);
                        } else {
                            self.shared.confirming_entry.set(Some(entry));
                            if entry.uses_countdown() {
                                self.shared
                                    .countdown_state
                                    .set(Some(CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS)));
                            }
                        }
                    } else {
                        self.shared.confirming_entry.set(None);
                    }
                    self.shared.sync_visuals();
                }
            }
            _ => {}
        }
        false
    }

    fn wire_interactions(&self) {
        // Ensure zero active timers and discard stale inhibitor probes whenever the overlay hides.
        {
            let shared_c = Rc::clone(&self.shared);
            self.window.connect_hide(move |_| {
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
            let shared_c = Rc::clone(&self.shared);
            self.shared.cancel_btn.connect_clicked(move |_| {
                shared_c.cancel_confirmation();
                let idx = shared_c
                    .selected_idx
                    .get()
                    .min(shared_c.visible_count().saturating_sub(1));
                let _ = shared_c.cards[idx].grab_focus();
            });
        }

        for (idx, entry) in PowerEntry::ALL.into_iter().enumerate() {
            let shared_c = Rc::clone(&self.shared);
            self.shared.cards[idx].connect_clicked(move |_| {
                if idx >= shared_c.visible_count() {
                    return;
                }
                shared_c.selected_idx.set(idx);
                shared_c.trigger_or_confirm(entry);
            });
        }

        let shared_c = Rc::clone(&self.shared);
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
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
        self.window.add_controller(key_ctrl);
    }
}

fn format_countdown_prompt(entry: PowerEntry, remaining_secs: u8, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "将于 {remaining_secs} 秒后执行{} · 再次确认立即执行",
            entry.title(locale)
        ),
        UiLocale::EnUs => format!(
            "{} in {remaining_secs}s · press again to run now",
            entry.title(locale)
        ),
    }
}

pub(crate) fn power_entry_badge(idx: usize, entry: PowerEntry, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{}", idx + 1),
        UiLocale::EnUs => format!("{} · {}", idx + 1, entry.key_badge()),
    }
}

pub(crate) fn power_entry_for_key(
    keyval: gdk4::Key,
    uefi_available: bool,
) -> Option<(usize, PowerEntry)> {
    match keyval.to_lower() {
        gdk4::Key::l | gdk4::Key::_1 | gdk4::Key::KP_1 => {
            Some((0, PowerEntry::Standard(PowerActionKind::Lock)))
        }
        gdk4::Key::s | gdk4::Key::_2 | gdk4::Key::KP_2 => {
            Some((1, PowerEntry::Standard(PowerActionKind::Suspend)))
        }
        gdk4::Key::e | gdk4::Key::_3 | gdk4::Key::KP_3 => {
            Some((2, PowerEntry::Standard(PowerActionKind::Logout)))
        }
        gdk4::Key::r | gdk4::Key::_4 | gdk4::Key::KP_4 => {
            Some((3, PowerEntry::Standard(PowerActionKind::Reboot)))
        }
        gdk4::Key::p | gdk4::Key::_5 | gdk4::Key::KP_5 => {
            Some((4, PowerEntry::Standard(PowerActionKind::PowerOff)))
        }
        gdk4::Key::u | gdk4::Key::_6 | gdk4::Key::KP_6 if uefi_available => {
            Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
        }
        _ => None,
    }
}

#[allow(dead_code)]
pub(crate) fn power_card_badge(idx: usize, kind: PowerActionKind, locale: UiLocale) -> String {
    power_entry_badge(idx, PowerEntry::Standard(kind), locale)
}

#[allow(dead_code)]
pub(crate) fn power_action_for_key(keyval: gdk4::Key) -> Option<(usize, PowerActionKind)> {
    match power_entry_for_key(keyval, false) {
        Some((idx, PowerEntry::Standard(kind))) => Some((idx, kind)),
        _ => None,
    }
}
