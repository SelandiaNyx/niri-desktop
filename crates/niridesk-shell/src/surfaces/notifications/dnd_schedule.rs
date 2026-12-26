//! Timed Do Not Disturb (DND) snooze presets & fault-isolated quiet-hours scheduler.
//!
//! - **Responsibility**: Manages one-click DND snooze timers (`30m` / `1h` / `2h` / `Off`) and
//!   optional daily quiet-hours window persistence (`dnd_schedule.json` via
//!   `niridesk_sys::system_ops::notification_rules`).
//! - **Explicitly does NOT touch**: `state.rs` or `daemon/*`; drives DND changes purely via the
//!   existing `UiEvent::ToggleDnd` event guarded by live `last_dnd_enabled` state.
//! - **Zero-idle-timer guarantee**: No GLib timer is registered when neither a snooze nor quiet
//!   hours is active. When a user manually disables DND during a snooze, the snooze timer is
//!   cancelled cleanly so DND never flips unexpectedly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::notification_rules::{
    DndScheduleConfig, default_dnd_schedule_path, load_dnd_schedule_from, save_dnd_schedule_to,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{UiEvent, local_clock_parts};

/// Quick DND snooze duration presets displayed in the notification drawer header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DndSnoozePreset {
    Off,
    Minutes30,
    Hours1,
    Hours2,
}

impl DndSnoozePreset {
    pub(crate) const ALL: [Self; 4] = [Self::Minutes30, Self::Hours1, Self::Hours2, Self::Off];

    pub(crate) fn duration_secs(self) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Minutes30 => Some(30 * 60),
            Self::Hours1 => Some(60 * 60),
            Self::Hours2 => Some(2 * 60 * 60),
        }
    }

    pub(crate) fn label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Minutes30 => tr(loc, "30分钟", "30m"),
            Self::Hours1 => tr(loc, "1小时", "1h"),
            Self::Hours2 => tr(loc, "2小时", "2h"),
            Self::Off => tr(loc, "关闭", "Off"),
        }
    }
}

/// Runtime state for timed DND snooze and optional quiet-hours scheduling.
pub(crate) struct DndScheduleController {
    pub active_preset: Cell<Option<DndSnoozePreset>>,
    snooze_timer: RefCell<Option<glib::SourceId>>,
    quiet_timer: RefCell<Option<glib::SourceId>>,
    pub config: RefCell<DndScheduleConfig>,
    pub quiet_auto_engaged: Cell<bool>,
    /// Set when the user manually turns DND off while inside the active quiet-hours window;
    /// auto-clears only once local time leaves the quiet window (or when the user re-enables DND
    /// or changes the quiet-hours schedule).
    pub quiet_manual_override: Cell<bool>,
    last_observed_dnd: Cell<Option<bool>>,
    ephemeral: bool,
}

impl DndScheduleController {
    pub(crate) fn new(ephemeral: bool) -> Self {
        let cfg = if ephemeral {
            DndScheduleConfig::default()
        } else {
            load_dnd_schedule_from(&default_dnd_schedule_path())
        };
        Self {
            active_preset: Cell::new(None),
            snooze_timer: RefCell::new(None),
            quiet_timer: RefCell::new(None),
            config: RefCell::new(cfg),
            quiet_auto_engaged: Cell::new(false),
            quiet_manual_override: Cell::new(false),
            last_observed_dnd: Cell::new(None),
            ephemeral,
        }
    }

    /// Return `true` if a one-shot snooze timer is currently armed.
    #[cfg(test)]
    pub(crate) fn has_active_snooze_timer(&self) -> bool {
        self.snooze_timer.borrow().is_some()
    }

    /// Cancel any active snooze timer (zero residual timers when idle).
    pub(crate) fn cancel_snooze(&self) {
        let src = self.snooze_timer.borrow_mut().take();
        if let Some(src) = src {
            src.remove();
        }
        self.active_preset.set(None);
    }

    /// Cancel both snooze and quiet-hours timers on controller or drawer teardown.
    pub(super) fn cancel_timers(&self) {
        self.cancel_snooze();
        let src = self.quiet_timer.borrow_mut().take();
        if let Some(src) = src {
            src.remove();
        }
    }

    /// Start or clear a timed DND snooze. Only sends `UiEvent::ToggleDnd` when live state differs.
    pub(crate) fn apply_snooze(
        self: &Rc<Self>,
        preset: DndSnoozePreset,
        last_dnd_enabled: &Rc<Cell<bool>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        self.cancel_snooze();
        let Some(secs) = preset.duration_secs() else {
            self.quiet_auto_engaged.set(false);
            if self
                .config
                .borrow()
                .is_quiet_at_minute(current_minute_of_day())
            {
                self.quiet_manual_override.set(true);
            }
            ensure_dnd_state(last_dnd_enabled.get(), false, ui_tx);
            return;
        };

        self.quiet_manual_override.set(false);
        self.active_preset.set(Some(preset));
        ensure_dnd_state(last_dnd_enabled.get(), true, ui_tx);

        let weak_self = Rc::downgrade(self);
        let dnd_flag = Rc::clone(last_dnd_enabled);
        let tx = ui_tx.clone();
        let src = glib::timeout_add_local_once(Duration::from_secs(secs), move || {
            let Some(ctrl) = weak_self.upgrade() else {
                return;
            };
            *ctrl.snooze_timer.borrow_mut() = None;
            ctrl.active_preset.set(None);
            if dnd_flag.get() {
                let _ = tx.send(UiEvent::ToggleDnd);
            }
        });
        *self.snooze_timer.borrow_mut() = Some(src);
    }

    /// Notify controller when external DND state changes so manual disabling cancels snooze
    /// and latches quiet-hours override until the quiet window exits.
    pub(crate) fn observe_dnd_state(&self, dnd_enabled: bool) {
        self.observe_dnd_state_at(dnd_enabled, current_minute_of_day());
    }

    /// Deterministic clock-injected variant of [`Self::observe_dnd_state`].
    pub(crate) fn observe_dnd_state_at(&self, dnd_enabled: bool, minute_of_day: u16) {
        let prev = self.last_observed_dnd.replace(Some(dnd_enabled));
        if !dnd_enabled {
            self.cancel_snooze();
            let was_active = self.quiet_auto_engaged.replace(false) || prev == Some(true);
            if was_active && self.config.borrow().is_quiet_at_minute(minute_of_day) {
                self.quiet_manual_override.set(true);
            }
        } else {
            self.quiet_manual_override.set(false);
        }
    }

    /// Toggle quiet-hours scheduling and persist asynchronously via `gio::spawn_blocking`.
    pub(crate) fn toggle_quiet_hours(
        self: &Rc<Self>,
        last_dnd_enabled: &Rc<Cell<bool>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        let next_cfg = {
            let mut cfg = self.config.borrow_mut();
            cfg.quiet_hours_enabled = !cfg.quiet_hours_enabled;
            cfg.clone()
        };
        self.quiet_manual_override.set(false);
        self.persist_config_async(next_cfg.clone());
        self.sync_quiet_timer(last_dnd_enabled, ui_tx);
        self.evaluate_quiet_hours_now(&next_cfg, last_dnd_enabled.get(), ui_tx);
    }

    /// Step the quiet-hours window between common overnight presets.
    pub(crate) fn cycle_quiet_window(
        self: &Rc<Self>,
        last_dnd_enabled: &Rc<Cell<bool>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        let next_cfg = {
            let mut cfg = self.config.borrow_mut();
            let (ns, ne) = next_quiet_preset(cfg.start_minute, cfg.end_minute);
            cfg.start_minute = ns;
            cfg.end_minute = ne;
            cfg.quiet_hours_enabled = true;
            cfg.clone()
        };
        self.quiet_manual_override.set(false);
        self.persist_config_async(next_cfg.clone());
        self.sync_quiet_timer(last_dnd_enabled, ui_tx);
        self.evaluate_quiet_hours_now(&next_cfg, last_dnd_enabled.get(), ui_tx);
    }

    /// Arm or remove the 60-second quiet-hours ticker strictly based on `quiet_hours_enabled`.
    pub(crate) fn sync_quiet_timer(
        self: &Rc<Self>,
        last_dnd_enabled: &Rc<Cell<bool>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        let enabled = self.config.borrow().quiet_hours_enabled;
        if !enabled {
            let src = self.quiet_timer.borrow_mut().take();
            if let Some(src) = src {
                src.remove();
            }
            return;
        }
        if self.quiet_timer.borrow().is_some() {
            return;
        }
        let weak_self = Rc::downgrade(self);
        let dnd_flag = Rc::clone(last_dnd_enabled);
        let tx = ui_tx.clone();
        let src = glib::timeout_add_local(Duration::from_secs(60), move || {
            let Some(ctrl) = weak_self.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let cfg = ctrl.config.borrow().clone();
            if !cfg.quiet_hours_enabled {
                *ctrl.quiet_timer.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            ctrl.evaluate_quiet_hours_now(&cfg, dnd_flag.get(), &tx);
            glib::ControlFlow::Continue
        });
        *self.quiet_timer.borrow_mut() = Some(src);
    }

    fn evaluate_quiet_hours_now(
        &self,
        cfg: &DndScheduleConfig,
        current_dnd: bool,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        self.evaluate_quiet_hours_at(cfg, current_minute_of_day(), current_dnd, ui_tx);
    }

    /// Deterministic clock-injected quiet-hours evaluator respecting manual-override latching.
    pub(crate) fn evaluate_quiet_hours_at(
        &self,
        cfg: &DndScheduleConfig,
        minute_of_day: u16,
        current_dnd: bool,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        let in_quiet = cfg.is_quiet_at_minute(minute_of_day);
        if !in_quiet {
            // Leaving the quiet window always clears any manual override latch so the next
            // evening's quiet window re-arms automatically.
            self.quiet_manual_override.set(false);
            if self.quiet_auto_engaged.replace(false) && self.active_preset.get().is_none() {
                ensure_dnd_state(current_dnd, false, ui_tx);
            }
            return;
        }
        if !current_dnd && !self.quiet_manual_override.get() {
            self.quiet_auto_engaged.set(true);
            ensure_dnd_state(current_dnd, true, ui_tx);
        }
    }

    fn persist_config_async(&self, cfg: DndScheduleConfig) {
        if self.ephemeral {
            return;
        }
        let path = default_dnd_schedule_path();
        gio::spawn_blocking(move || {
            let _ = save_dnd_schedule_to(&path, &cfg);
        });
    }
}

impl Drop for DndScheduleController {
    fn drop(&mut self) {
        self.cancel_timers();
    }
}

/// Toggle DND only when `current` differs from `desired` so we never invert state accidentally.
pub(crate) fn ensure_dnd_state(
    current: bool,
    desired: bool,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    if current != desired {
        let _ = ui_tx.send(UiEvent::ToggleDnd);
    }
}

/// Return current local minute of day in `[0, 1439]`.
pub(crate) fn current_minute_of_day() -> u16 {
    let (_, _, _, _, hour, min) = local_clock_parts();
    ((hour.clamp(0, 23) as u16) * 60) + (min.clamp(0, 59) as u16)
}

/// Format a quiet-hours window using pure numeric `HH:MM–HH:MM` notation (locale-neutral).
pub(crate) fn format_quiet_window(cfg: &DndScheduleConfig) -> String {
    let s = cfg.start_minute.min(1439);
    let e = cfg.end_minute.min(1439);
    format!("{:02}:{:02}–{:02}:{:02}", s / 60, s % 60, e / 60, e % 60)
}

/// Cycle quiet-hours window across practical overnight presets.
pub(crate) fn next_quiet_preset(start_min: u16, end_min: u16) -> (u16, u16) {
    const PRESETS: [(u16, u16); 4] = [
        (22 * 60, 7 * 60),
        (23 * 60, 8 * 60),
        (0, 8 * 60),
        (60, 9 * 60),
    ];
    let idx = PRESETS
        .iter()
        .position(|&p| p == (start_min, end_min))
        .map_or(1, |i| (i + 1) % PRESETS.len());
    PRESETS[idx]
}
