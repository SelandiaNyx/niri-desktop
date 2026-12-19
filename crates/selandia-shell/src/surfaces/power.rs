//! Surface 7A: Tactile `Power Overlay` (`namespace = "selandia-power"`, `KeyboardMode::Exclusive`).
//!
//! Responsibilities:
//! - Renders a zero-entry tactile session power deck (5 core actions: Lock / Suspend / Log Out /
//!   Reboot / Power Off, plus an optional 6th UEFI Firmware Setup card when `/sys/firmware/efi`
//!   exists — auto-hidden on legacy BIOS systems per `AGENTS.md` Rule 1).
//! - Displays a live tabular (`/proc/uptime`) uptime micro-badge refreshed only on open (0% CPU
//!   when closed).
//! - Probes active `shutdown` / `sleep` blockers via read-only `systemd-inhibit` off-thread
//!   (`gio::spawn_blocking`) with `env_clear()`, `<= 1.5s` timeout + process-group `SIGKILL` reap,
//!   and `<= 32 KiB` output cap; displays a subtle amber banner with `.nyx-user-content` on dynamic
//!   app/reason text, and hides gracefully when absent or idle.
//! - Provides a cancelable `3s -> 2s -> 1s` visual countdown confirmation with progress bar and
//!   explicit Cancel button (`Esc` or click aborts cleanly and tears down the timer; 0 timers when
//!   closed or idle).
//!
//! Explicit non-responsibilities / isolation:
//! - Does NOT modify `state.rs`, `dbus_bridge.rs`, CSS sheets, or system configuration files.
//! - Executes `systemctl reboot --firmware-setup` only after confirmation (zero `sudo`), and
//!   skips it completely in `ephemeral` mode.
//! - Reuses existing GTK 4.12 `.nyx-*` design classes and preserves strict single-language
//!   `ZhCn` / `EnUs` UI copy.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use serde::Deserialize;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

const MAX_CARDS: usize = 6;
const UEFI_CARD_IDX: usize = 5;
const PROC_UPTIME_PATH: &str = "/proc/uptime";
const EFI_FIRMWARE_PATH: &str = "/sys/firmware/efi";
const INHIBITOR_TIMEOUT: Duration = Duration::from_millis(1_500);
const INHIBITOR_MAX_BYTES: usize = 32 * 1024;
const UEFI_REBOOT_TIMEOUT: Duration = Duration::from_millis(4_000);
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

/// Active `block` / `block-weak` systemd inhibitor affecting `shutdown` or `sleep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PowerInhibitor {
    pub who: String,
    pub comm: String,
    pub what: String,
    pub why: String,
    pub mode: String,
}

#[derive(Debug, Deserialize)]
struct JsonInhibitorRow {
    #[serde(default)]
    who: String,
    #[serde(default)]
    comm: String,
    #[serde(default)]
    what: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    mode: String,
}

/// Result of advancing a destructive countdown by 1 second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CountdownTick {
    Running { remaining_secs: u8, fraction: f64 },
    Complete,
}

/// Pure, GLib-free countdown state machine (`3 -> 2 -> 1 -> Complete`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CountdownState {
    total_secs: u8,
    remaining_secs: u8,
}

impl CountdownState {
    pub(crate) const fn new(total_secs: u8) -> Self {
        let clamped = if total_secs == 0 { 1 } else { total_secs };
        Self {
            total_secs: clamped,
            remaining_secs: clamped,
        }
    }

    pub(crate) const fn remaining_secs(self) -> u8 {
        self.remaining_secs
    }

    pub(crate) fn fraction(self) -> f64 {
        (f64::from(self.remaining_secs) / f64::from(self.total_secs)).clamp(0.0, 1.0)
    }

    pub(crate) fn tick(&mut self) -> CountdownTick {
        if self.remaining_secs <= 1 {
            self.remaining_secs = 0;
            CountdownTick::Complete
        } else {
            self.remaining_secs -= 1;
            CountdownTick::Running {
                remaining_secs: self.remaining_secs,
                fraction: self.fraction(),
            }
        }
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
        let confirming = self.confirming_entry.get().filter(|e| {
            uefi || !matches!(e, PowerEntry::UefiFirmware)
        });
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
                card.add_css_class("nyx-action-danger");
            } else {
                card.remove_css_class("confirming");
                card.remove_css_class("nyx-action-danger");
            }
        }

        if let Some(entry) = confirming {
            let num = entry.index() + 1;
            if entry.uses_countdown() {
                let state = countdown.unwrap_or_else(|| CountdownState::new(DESTRUCTIVE_COUNTDOWN_SECS));
                self.confirm_label
                    .set_text(&format_countdown_prompt(entry, state.remaining_secs(), loc));
                self.confirm_progress.set_value(state.fraction());
                self.confirm_progress.set_visible(true);
            } else {
                let txt = match loc {
                    UiLocale::ZhCn => format!(
                        "请再次按 {num} 或 Enter 确认{}",
                        entry.title(loc)
                    ),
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
        self.inhibitor_gen.set(self.inhibitor_gen.get().wrapping_add(1));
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

impl PowerOverlaySurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let uefi_available = has_efi_firmware_at(Path::new(EFI_FIRMWARE_PATH));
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

        let pending_focus = Rc::new(Cell::new(false));

        let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim.add_css_class("nyx-power-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let deck = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        deck.add_css_class("nyx-power-overlay");
        deck.set_halign(gtk4::Align::Center);
        deck.set_valign(gtk4::Align::Center);

        // Header row: title + tabular `/proc/uptime` micro-badge.
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        header_row.set_hexpand(true);
        header_row.set_valign(gtk4::Align::Center);

        let title_label = gtk4::Label::new(Some(tr(loc, "会话与电源控制", "Session & Power")));
        title_label.add_css_class("nyx-section-title");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_hexpand(true);

        let uptime_badge = gtk4::Label::new(None);
        uptime_badge.add_css_class("nyx-caption");
        uptime_badge.add_css_class("nyx-tabular");
        uptime_badge.set_halign(gtk4::Align::End);
        uptime_badge.set_visible(false);

        header_row.append(&title_label);
        header_row.append(&uptime_badge);
        deck.append(&header_row);

        // Subtle amber warning banner shown only when active `shutdown`/`sleep` blockers exist.
        let inhibitor_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        inhibitor_banner.add_css_class("nyx-caps-banner");
        inhibitor_banner.set_halign(gtk4::Align::Center);
        inhibitor_banner.set_valign(gtk4::Align::Center);
        inhibitor_banner.set_visible(false);

        let warn_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        warn_icon.set_pixel_size(14);
        let inhibitor_prefix = gtk4::Label::new(None);
        inhibitor_prefix.add_css_class("nyx-caption");
        let inhibitor_detail = gtk4::Label::new(None);
        inhibitor_detail.add_css_class("nyx-caption");
        // Mark dynamic app/reason strings so single-language copy auditing never flags app names.
        inhibitor_detail.add_css_class("nyx-user-content");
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
            btn.add_css_class("nyx-power-card");
            btn.set_cursor_from_name(Some("pointer"));
            let card_title = entry.title(loc);
            btn.set_tooltip_text(Some(card_title));
            btn.update_property(&[gtk4::accessible::Property::Label(card_title)]);

            let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            vbox.set_halign(gtk4::Align::Center);
            vbox.set_valign(gtk4::Align::Center);

            let badge_txt = power_entry_badge(entry.index(), entry, loc);
            let key_lbl = gtk4::Label::new(Some(&badge_txt));
            key_lbl.add_css_class("nyx-keycap");
            key_lbl.add_css_class("nyx-tabular");
            key_lbl.set_halign(gtk4::Align::Center);

            let icon = gtk4::Image::from_icon_name(entry.icon_name());
            icon.set_pixel_size(32);

            let act_lbl = gtk4::Label::new(Some(card_title));
            act_lbl.add_css_class("nyx-section-title");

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
        confirm_label.add_css_class("nyx-caption");
        confirm_label.add_css_class("error");
        confirm_label.add_css_class("nyx-tabular");

        let confirm_progress = gtk4::LevelBar::for_interval(0.0, 1.0);
        confirm_progress.add_css_class("nyx-osd-level");
        confirm_progress.add_css_class("overamp");
        confirm_progress.set_valign(gtk4::Align::Center);
        confirm_progress.set_value(1.0);
        confirm_progress.set_visible(false);

        let cancel_btn = gtk4::Button::with_label(tr(loc, "取消", "Cancel"));
        cancel_btn.add_css_class("nyx-chip");
        cancel_btn.set_cursor_from_name(Some("pointer"));
        cancel_btn.set_valign(gtk4::Align::Center);

        confirm_bar.append(&confirm_label);
        confirm_bar.append(&confirm_progress);
        confirm_bar.append(&cancel_btn);
        deck.append(&confirm_bar);

        let status_hint = gtk4::Label::new(None);
        status_hint.add_css_class("nyx-caption");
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
            .set_title(Some(tr(loc, "Selandia 电源控制", "Selandia Power Menu")));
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

/// Returns `true` when the kernel exposes a UEFI firmware directory at `path`.
/// Uses pure filesystem inspection so legacy BIOS machines gracefully hide the UEFI entry.
pub(crate) fn has_efi_firmware_at(path: &Path) -> bool {
    path.is_dir()
}

/// Parses integer uptime seconds from Linux `/proc/uptime` content (e.g. `"172860.87 3937100.81"`).
/// Avoids floating-point rounding by validating and parsing integer digits directly.
pub(crate) fn parse_proc_uptime_secs(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    if first.is_empty() {
        return None;
    }
    let (int_part, frac_part) = match first.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (first, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    int_part.parse::<u64>().ok()
}

/// Formats uptime seconds into strict single-language copy with compact tabular layout.
pub(crate) fn format_uptime_localized(secs: u64, locale: UiLocale) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    match locale {
        UiLocale::ZhCn => {
            if days > 0 {
                format!("已运行 {days}天 {hours:02}时 {mins:02}分")
            } else if hours > 0 {
                format!("已运行 {hours}时 {mins:02}分")
            } else if mins > 0 {
                format!("已运行 {mins}分")
            } else {
                "已运行 不足 1 分".to_string()
            }
        }
        UiLocale::EnUs => {
            if days > 0 {
                format!("Up {days}d {hours:02}h {mins:02}m")
            } else if hours > 0 {
                format!("Up {hours}h {mins:02}m")
            } else if mins > 0 {
                format!("Up {mins}m")
            } else {
                "Up <1m".to_string()
            }
        }
    }
}

fn is_blocking_mode(mode: &str) -> bool {
    matches!(mode, "block" | "block-weak")
}

fn is_known_inhibit_what(what: &str) -> bool {
    !what.is_empty()
        && what.split(':').all(|tok| {
            matches!(
                tok,
                "shutdown"
                    | "sleep"
                    | "idle"
                    | "handle-power-key"
                    | "handle-suspend-key"
                    | "handle-hibernate-key"
                    | "handle-lid-switch"
                    | "handle-reboot-key"
            )
        })
}

fn blocks_shutdown_or_sleep(what: &str) -> bool {
    what.split(':')
        .any(|tok| matches!(tok, "shutdown" | "sleep"))
}

/// Parses `systemd-inhibit --list --no-legend --no-pager` output in either JSON (`--json=short`,
/// systemd >= 255) or plain columnar text format (older systemd fallback).
///
/// Only active `block` / `block-weak` locks affecting `shutdown` or `sleep` are returned; routine
/// `delay` locks (e.g. NetworkManager / UPower / Chrome) and `handle-power-key` hooks are ignored.
pub(crate) fn parse_inhibitors_output(raw: &str) -> Vec<PowerInhibitor> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        let Ok(rows) = serde_json::from_str::<Vec<JsonInhibitorRow>>(trimmed) else {
            return Vec::new();
        };
        return rows
            .into_iter()
            .filter(|r| is_blocking_mode(&r.mode) && blocks_shutdown_or_sleep(&r.what))
            .map(|r| PowerInhibitor {
                who: r.who.trim().to_string(),
                comm: r.comm.trim().to_string(),
                what: r.what.trim().to_string(),
                why: r.why.trim().to_string(),
                mode: r.mode.trim().to_string(),
            })
            .collect();
    }

    let mut out = Vec::new();
    for line in trimmed.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // Minimum: WHO UID USER PID COMM WHAT WHY MODE (8 tokens).
        if tokens.len() < 8 {
            continue;
        }
        let mode_idx = tokens.len() - 1;
        let mode = tokens[mode_idx];
        if !is_blocking_mode(mode) {
            continue;
        }
        // Anchor on `(UID, USER, PID, COMM, WHAT)` so multi-word `WHO` and `WHY` parse cleanly.
        let mut matched = None;
        for uid_idx in 1..mode_idx.saturating_sub(4) {
            let what_idx = uid_idx + 4;
            if what_idx >= mode_idx {
                break;
            }
            let uid_ok = tokens[uid_idx].parse::<u32>().is_ok();
            let pid_ok = tokens[uid_idx + 2].parse::<u32>().is_ok();
            if uid_ok && pid_ok && is_known_inhibit_what(tokens[what_idx]) {
                matched = Some(uid_idx);
                break;
            }
        }
        let Some(uid_idx) = matched else {
            continue;
        };
        let what = tokens[uid_idx + 4];
        if !blocks_shutdown_or_sleep(what) {
            continue;
        }
        let who = tokens[..uid_idx].join(" ");
        let comm = tokens[uid_idx + 3].to_string();
        let why = tokens[uid_idx + 5..mode_idx].join(" ");
        out.push(PowerInhibitor {
            who,
            comm,
            what: what.to_string(),
            why,
            mode: mode.to_string(),
        });
    }
    out
}

/// Splits inhibitor banner copy into a strict single-language prefix and a dynamic detail string
/// (tagged `.nyx-user-content` in the widget tree).
pub(crate) fn format_inhibitor_banner(
    inhibitors: &[PowerInhibitor],
    locale: UiLocale,
) -> (String, String) {
    let count = inhibitors.len();
    let prefix = match (count, locale) {
        (1, UiLocale::ZhCn) => "检测到活跃阻塞：".to_string(),
        (n, UiLocale::ZhCn) => format!("检测到 {n} 项活跃阻塞："),
        (1, UiLocale::EnUs) => "Active blocker:".to_string(),
        (n, UiLocale::EnUs) => format!("{n} active blockers:"),
    };
    let detail = if count == 1 {
        let item = &inhibitors[0];
        let name = if item.who.is_empty() {
            item.comm.as_str()
        } else {
            item.who.as_str()
        };
        if item.why.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", item.why)
        }
    } else {
        inhibitors
            .iter()
            .take(3)
            .map(|item| {
                if item.who.is_empty() {
                    item.comm.as_str()
                } else {
                    item.who.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    (prefix, detail)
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

fn read_stream_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    let mut scratch = [0u8; 4096];
    loop {
        match reader.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&scratch[..take]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id())
        && pid > 1
    {
        // SAFETY: Child was spawned in its own process group via `process_group(0)` and `pid > 1`.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Runs a subprocess with `env_clear()`, its own process group, bounded wall-clock timeout,
/// process-group `SIGKILL` + `wait()` on timeout, and a hard stdout memory cap.
fn run_bounded_command(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<(bool, Vec<u8>), String> {
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stdout_handle = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || read_stream_bounded(s, max_output_bytes)));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group_and_reap(&mut child);
                    break Err("command timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                break Err(err.to_string());
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let st = status?;
    Ok((st.success(), stdout))
}

fn fetch_inhibitors_bounded() -> Vec<PowerInhibitor> {
    let deadline = Instant::now() + INHIBITOR_TIMEOUT;
    let exe = Path::new("systemd-inhibit");

    // Prefer untruncated JSON output (systemd >= 255), falling back to plain columns on older builds.
    if let Ok((true, bytes)) = run_bounded_command(
        exe,
        &["--list", "--no-legend", "--no-pager", "--json=short"],
        INHIBITOR_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining < Duration::from_millis(50) {
        return Vec::new();
    }

    if let Ok((true, bytes)) = run_bounded_command(
        exe,
        &["--list", "--no-legend", "--no-pager"],
        remaining,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    Vec::new()
}

fn trigger_uefi_firmware_reboot() -> Result<(), String> {
    let (ok, _) = run_bounded_command(
        Path::new("systemctl"),
        &["reboot", "--firmware-setup"],
        UEFI_REBOOT_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    )?;
    if ok {
        Ok(())
    } else {
        Err("systemctl reboot --firmware-setup exited non-zero".to_string())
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

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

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
            assert_eq!(
                power_card_badge(idx, kind, UiLocale::ZhCn),
                format!("{}", idx + 1)
            );
        }
        assert_eq!(power_action_for_key(gdk4::Key::a), None);
    }

    #[test]
    fn parse_proc_uptime_handles_valid_edge_and_malformed_inputs() {
        assert_eq!(parse_proc_uptime_secs("172860.87 3937100.81\n"), Some(172_860));
        assert_eq!(parse_proc_uptime_secs("0.50 1.25"), Some(0));
        assert_eq!(parse_proc_uptime_secs("42"), Some(42));
        assert_eq!(parse_proc_uptime_secs(""), None);
        assert_eq!(parse_proc_uptime_secs("   \n"), None);
        assert_eq!(parse_proc_uptime_secs("-12.0 1.0"), None);
        assert_eq!(parse_proc_uptime_secs("abc 1.0"), None);
        assert_eq!(parse_proc_uptime_secs("12.3x 1.0"), None);
        assert_eq!(parse_proc_uptime_secs("12. 1.0"), None);
        assert_eq!(parse_proc_uptime_secs("99999999999999999999999999"), None);
    }

    #[test]
    fn format_uptime_localized_renders_zh_and_en_cleanly() {
        assert_eq!(format_uptime_localized(18, UiLocale::ZhCn), "已运行 不足 1 分");
        assert_eq!(format_uptime_localized(18, UiLocale::EnUs), "Up <1m");
        assert_eq!(format_uptime_localized(7 * 60, UiLocale::ZhCn), "已运行 7分");
        assert_eq!(format_uptime_localized(7 * 60, UiLocale::EnUs), "Up 7m");
        assert_eq!(
            format_uptime_localized(3 * 3_600 + 5 * 60, UiLocale::ZhCn),
            "已运行 3时 05分"
        );
        assert_eq!(
            format_uptime_localized(3 * 3_600 + 5 * 60, UiLocale::EnUs),
            "Up 3h 05m"
        );
        assert_eq!(
            format_uptime_localized(172_860, UiLocale::ZhCn),
            "已运行 2天 00时 01分"
        );
        assert_eq!(
            format_uptime_localized(172_860, UiLocale::EnUs),
            "Up 2d 00h 01m"
        );
        for secs in [0, 59, 60, 3_600, 172_860] {
            validate_single_language_copy(
                UiLocale::ZhCn,
                &format_uptime_localized(secs, UiLocale::ZhCn),
            )
            .expect("ZhCn uptime copy must stay strictly single-language");
            validate_single_language_copy(
                UiLocale::EnUs,
                &format_uptime_localized(secs, UiLocale::EnUs),
            )
            .expect("EnUs uptime copy must stay strictly single-language");
        }
    }

    #[test]
    fn parse_inhibitors_plain_filters_active_blockers_and_handles_multiword_who() {
        let sample = "\
NetworkManager 0    root        975  NetworkManager sleep            Network pause   delay
Google Chrome  1000 selandia    6856 chrome         shutdown         Saving state    delay
niri           1000 selandia    1728 niri           handle-power-key Power key       block
System Update  0    root        4242 pacman         shutdown         Upgrading pkgs  block
Backup Runner  1000 selandia    5500 rsync          sleep:idle       Nightly sync    block-weak
";
        let got = parse_inhibitors_output(sample);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].who, "System Update");
        assert_eq!(got[0].comm, "pacman");
        assert_eq!(got[0].what, "shutdown");
        assert_eq!(got[0].why, "Upgrading pkgs");
        assert_eq!(got[0].mode, "block");
        assert_eq!(got[1].who, "Backup Runner");
        assert_eq!(got[1].what, "sleep:idle");
        assert_eq!(got[1].mode, "block-weak");
    }

    #[test]
    fn parse_inhibitors_json_handles_active_blockers_and_compound_what() {
        let json = r#"[
            {"who":"NetworkManager","uid":0,"user":"root","pid":975,"comm":"NetworkManager","what":"sleep","why":"Pause net","mode":"delay"},
            {"who":"niri","uid":1000,"user":"user","pid":1728,"comm":"niri","what":"handle-power-key","why":"Power key","mode":"block"},
            {"who":"pacman","uid":0,"user":"root","pid":8888,"comm":"pacman","what":"shutdown:sleep","why":"Installing linux-zen","mode":"block"}
        ]"#;
        let got = parse_inhibitors_output(json);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].who, "pacman");
        assert_eq!(got[0].why, "Installing linux-zen");
    }

    #[test]
    fn parse_inhibitors_empty_malformed_and_delay_only_return_empty() {
        assert!(parse_inhibitors_output("").is_empty());
        assert!(parse_inhibitors_output("   \n\t\n").is_empty());
        assert!(parse_inhibitors_output("not valid output at all\nfoo bar").is_empty());
        assert!(parse_inhibitors_output("[{broken json").is_empty());
        let delay_only = "UPower 0 root 984 upowerd sleep Pause polling delay\n";
        assert!(parse_inhibitors_output(delay_only).is_empty());
    }

    #[test]
    fn parse_inhibitors_ignores_non_shutdown_sleep_blockers() {
        let sample = "\
niri   1000 user 1728 niri handle-power-key:handle-lid-switch Power keys block
mpv    1000 user 3333 mpv  idle                               Playing    block
";
        assert!(parse_inhibitors_output(sample).is_empty());
    }

    #[test]
    fn has_efi_firmware_at_detects_directory_presence_and_absence() {
        let unique = format!(
            "selandia-power-efi-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        assert!(!has_efi_firmware_at(&dir));
        std::fs::create_dir_all(&dir).expect("create temp efi dir");
        assert!(has_efi_firmware_at(&dir));
        let file_path = dir.join("not-a-dir");
        std::fs::write(&file_path, b"x").expect("create temp file");
        assert!(!has_efi_firmware_at(&file_path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn countdown_state_ticks_down_and_completes_exactly() {
        let mut st = CountdownState::new(3);
        assert_eq!(st.remaining_secs(), 3);
        assert!((st.fraction() - 1.0).abs() < f64::EPSILON);

        match st.tick() {
            CountdownTick::Running {
                remaining_secs,
                fraction,
            } => {
                assert_eq!(remaining_secs, 2);
                assert!((fraction - (2.0 / 3.0)).abs() < 1e-6);
            }
            CountdownTick::Complete => panic!("expected Running at 2s"),
        }
        match st.tick() {
            CountdownTick::Running {
                remaining_secs,
                fraction,
            } => {
                assert_eq!(remaining_secs, 1);
                assert!((fraction - (1.0 / 3.0)).abs() < 1e-6);
            }
            CountdownTick::Complete => panic!("expected Running at 1s"),
        }
        assert_eq!(st.tick(), CountdownTick::Complete);
        assert_eq!(st.remaining_secs(), 0);
        // Repeated ticks after completion remain safely Complete.
        assert_eq!(st.tick(), CountdownTick::Complete);
    }

    #[test]
    fn countdown_state_clamps_zero_duration_to_one_second() {
        let mut st = CountdownState::new(0);
        assert_eq!(st.remaining_secs(), 1);
        assert!((st.fraction() - 1.0).abs() < f64::EPSILON);
        assert_eq!(st.tick(), CountdownTick::Complete);
    }

    #[test]
    fn power_entry_key_mapping_respects_uefi_availability() {
        assert_eq!(power_entry_for_key(gdk4::Key::u, false), None);
        assert_eq!(power_entry_for_key(gdk4::Key::_6, false), None);
        assert_eq!(power_entry_for_key(gdk4::Key::KP_6, false), None);
        assert_eq!(
            power_entry_for_key(gdk4::Key::u, true),
            Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
        );
        assert_eq!(
            power_entry_for_key(gdk4::Key::_6, true),
            Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
        );
        assert_eq!(
            power_entry_for_key(gdk4::Key::KP_6, true),
            Some((UEFI_CARD_IDX, PowerEntry::UefiFirmware))
        );
        assert!(PowerEntry::UefiFirmware.requires_confirmation());
        assert!(PowerEntry::UefiFirmware.uses_countdown());
        assert!(PowerEntry::Standard(PowerActionKind::Reboot).uses_countdown());
        assert!(PowerEntry::Standard(PowerActionKind::PowerOff).uses_countdown());
        assert!(!PowerEntry::Standard(PowerActionKind::Logout).uses_countdown());
    }

    #[test]
    fn power_entry_badges_and_copy_obey_single_language_in_zh_and_en() {
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            for (idx, entry) in PowerEntry::ALL.into_iter().enumerate() {
                validate_single_language_copy(locale, entry.title(locale))
                    .expect("card title must obey single-language policy");
                validate_single_language_copy(locale, &power_entry_badge(idx, entry, locale))
                    .expect("card badge must obey single-language policy");
                if entry.uses_countdown() {
                    validate_single_language_copy(
                        locale,
                        &format_countdown_prompt(entry, 3, locale),
                    )
                    .expect("countdown prompt must obey single-language policy");
                }
            }
        }
    }

    #[test]
    fn inhibitor_banner_summary_formats_single_and_multiple_blockers() {
        let one = vec![PowerInhibitor {
            who: "pacman".to_string(),
            comm: "pacman".to_string(),
            what: "shutdown".to_string(),
            why: "System upgrade".to_string(),
            mode: "block".to_string(),
        }];
        let (p_zh, d_zh) = format_inhibitor_banner(&one, UiLocale::ZhCn);
        assert_eq!(p_zh, "检测到活跃阻塞：");
        assert_eq!(d_zh, "pacman (System upgrade)");
        validate_single_language_copy(UiLocale::ZhCn, &p_zh).expect("zh prefix valid");

        let (p_en, d_en) = format_inhibitor_banner(&one, UiLocale::EnUs);
        assert_eq!(p_en, "Active blocker:");
        assert_eq!(d_en, "pacman (System upgrade)");
        validate_single_language_copy(UiLocale::EnUs, &p_en).expect("en prefix valid");

        let two = vec![
            one[0].clone(),
            PowerInhibitor {
                who: "rsync".to_string(),
                comm: "rsync".to_string(),
                what: "sleep".to_string(),
                why: "Backup".to_string(),
                mode: "block".to_string(),
            },
        ];
        let (p2_zh, d2_zh) = format_inhibitor_banner(&two, UiLocale::ZhCn);
        assert_eq!(p2_zh, "检测到 2 项活跃阻塞：");
        assert_eq!(d2_zh, "pacman, rsync");
        validate_single_language_copy(UiLocale::ZhCn, &p2_zh).expect("zh multi prefix valid");
    }

    #[test]
    fn bounded_command_enforces_timeout_output_cap_and_env_clear() {
        // 1. Timeout reaps subprocess cleanly.
        let started = Instant::now();
        let res = run_bounded_command(
            Path::new("/bin/sh"),
            &["-c", "sleep 5"],
            Duration::from_millis(120),
            1024,
        );
        assert!(res.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));

        // 2. Output cap trims stdout memory strictly to max_output_bytes.
        let (ok, out) = run_bounded_command(
            Path::new("/bin/sh"),
            &["-c", "head -c 20000 /dev/zero | tr '\\0' 'A'"],
            Duration::from_secs(2),
            1024,
        )
        .expect("bounded stdout command succeeds");
        assert!(ok);
        assert_eq!(out.len(), 1024);

        // 3. env_clear() strips ambient environment variables, keeping only PATH and LC_ALL.
        let (ok, env_out) = run_bounded_command(
            Path::new("/bin/sh"),
            &["-c", "env"],
            Duration::from_secs(2),
            4096,
        )
        .expect("env command succeeds");
        assert!(ok);
        let env_text = String::from_utf8_lossy(&env_out);
        for line in env_text.lines() {
            if let Some((k, _)) = line.split_once('=') {
                assert!(
                    matches!(k, "PATH" | "LC_ALL" | "PWD" | "SHLVL" | "_"),
                    "unexpected leaked env var: {k}"
                );
            }
        }
    }
}
