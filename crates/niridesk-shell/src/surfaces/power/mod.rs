//! Surface 7A: Tactile `Power Overlay` (`namespace = "niridesk-power"`, `KeyboardMode::Exclusive`).
//!
//! Responsibilities:
//! - Declares [`PowerEntry`] (5 core actions + optional 6th UEFI Firmware Setup card auto-hidden
//!   on legacy BIOS systems per `AGENTS.md` Rule 1) and [`PowerOverlaySurface`].
//! - Coordinates submodules:
//!   - [`state_shared`]: `PowerShared` state, weak-captured countdown/disarm timers, and probing.
//!   - [`ui_build`]: widget construction and weak-referenced signal/keyboard wiring (zero cycles).
//!   - [`inhibitors`]: pure `/proc/uptime`, EFI probe, `systemd-inhibit` parser, and countdown math.
//! - Preserves strict single-language `ZhCn` / `EnUs` UI copy and zero-`sudo` execution.

mod inhibitors;
mod state_shared;
mod ui_build;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::trigger_reliable_focus_grab;

use inhibitors::CountdownState;
use state_shared::PowerShared;
#[cfg(test)]
use state_shared::format_countdown_prompt;

pub(super) const MAX_CARDS: usize = 6;
pub(super) const UEFI_CARD_IDX: usize = 5;
pub(super) const LOGOUT_DISARM_SECS: u64 = 5;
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
        let (window, title_label, shared, pending_focus) =
            ui_build::build_power_overlay_widgets(app, model, ui_tx);
        ui_build::wire_interactions(&window, &shared);
        shared.refresh_uptime();
        shared.sync_visuals();
        Self {
            window,
            title_label,
            shared,
            pending_focus,
        }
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
