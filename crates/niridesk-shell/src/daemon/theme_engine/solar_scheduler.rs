//! Fault-isolated local Day/Night polarity scheduler (`day-night-schedule.json`) with
//! manual-override latch that never fights user polarity toggles until the next boundary.
//!
//! - **What this file owns**: `DayNightSchedulerState`, `current_local_minute_and_doy`,
//!   `install_day_night_scheduler`, `sync_day_night_scheduler_from_disk_deferred`, and
//!   `notify_manual_polarity_change`.
//! - **Does NOT own**: Theme CSS compilation or display swaps (`housekeeping`, `apply_live`).
//! - **Idle invariant**: Arms zero timers when `ephemeral` is `true` or when the schedule is `Off`.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, DayNightSchedule, default_schedule_path, evaluate_schedule,
    load_day_night_schedule, utc_minute_and_doy_from_unix,
};

use super::super::{ShellCoordinator, remove_source_if_live};

/// Fault-isolated state machine evaluating [`DayNightSchedule`] on local clock ticks with a
/// manual-override latch that suppresses fighting the user until the next sunrise/sunset or
/// clock boundary flips the scheduled polarity.
#[derive(Debug, Clone, Default)]
pub(crate) struct DayNightSchedulerState {
    schedule: DayNightSchedule,
    last_auto_target: Option<ColorMode>,
    /// When `Some(window_mode)`, the user manually overrode polarity while inside a scheduled
    /// window whose target was `window_mode`. Auto-clears as soon as `evaluate_schedule` reports
    /// a different target mode (crossing the next sunrise/sunset or fixed-clock boundary).
    override_latched_window: Option<ColorMode>,
    last_file_mtime: Option<SystemTime>,
    pub(super) file_seen: bool,
}

impl DayNightSchedulerState {
    /// Whether an active (non-`Off`) schedule requires a periodic local-clock timer.
    pub(crate) const fn is_active(&self) -> bool {
        !matches!(self.schedule, DayNightSchedule::Off)
    }

    #[cfg(test)]
    pub(crate) const fn schedule(&self) -> DayNightSchedule {
        self.schedule
    }

    #[cfg(test)]
    pub(crate) const fn override_latched_window(&self) -> Option<ColorMode> {
        self.override_latched_window
    }

    /// Replace the active schedule. Any change clears the previous manual-override latch so the
    /// newly saved schedule takes effect deterministically.
    pub(crate) fn set_schedule(&mut self, next: DayNightSchedule) {
        if next != self.schedule {
            self.schedule = next;
            self.last_auto_target = None;
            self.override_latched_window = None;
        }
    }

    /// Check `path` metadata and reload only when the file's mtime changes (or when the file
    /// appears/disappears). Missing, symlinked, oversized, or corrupt files safely degrade to `Off`.
    pub(crate) fn sync_from_disk(&mut self, path: &Path) -> bool {
        let meta = fs::symlink_metadata(path).ok();
        let Some(m) = meta else {
            let changed = self.file_seen || self.is_active();
            self.file_seen = false;
            self.last_file_mtime = None;
            self.set_schedule(DayNightSchedule::Off);
            return changed;
        };
        if !m.file_type().is_file() {
            let changed = self.is_active();
            self.file_seen = false;
            self.last_file_mtime = None;
            self.set_schedule(DayNightSchedule::Off);
            return changed;
        }
        let mtime = m.modified().ok();
        if self.file_seen && mtime.is_some() && mtime == self.last_file_mtime {
            return false;
        }
        self.file_seen = true;
        self.last_file_mtime = mtime;
        let next = load_day_night_schedule(path);
        let changed = next != self.schedule;
        self.set_schedule(next);
        changed
    }

    /// Evaluate the schedule at `(minute_of_day, day_of_year)` against `current_dark`.
    /// Returns `Some(target_dark)` only when an automatic polarity transition should be applied.
    pub(crate) fn evaluate(
        &mut self,
        minute_of_day: u16,
        day_of_year: u16,
        current_dark: bool,
    ) -> Option<bool> {
        let ev = evaluate_schedule(&self.schedule, minute_of_day, day_of_year);
        let Some(target) = ev.target_mode else {
            self.last_auto_target = None;
            self.override_latched_window = None;
            return None;
        };

        if let Some(latched_window) = self.override_latched_window {
            if target == latched_window {
                // Still inside the window the user manually overrode — never fight them.
                return None;
            }
            // Boundary crossed (sunrise/sunset or fixed clock edge): auto-clear the latch.
            self.override_latched_window = None;
        }

        self.last_auto_target = Some(target);
        let target_dark = target.is_dark();
        (target_dark != current_dark).then_some(target_dark)
    }

    /// Record a user-initiated Dark/Light switch so the scheduler latches the current scheduled
    /// window when the user diverges from it, or clears the latch if they switch back in line.
    pub(crate) fn record_manual_polarity_change(
        &mut self,
        minute_of_day: u16,
        day_of_year: u16,
        new_dark: bool,
    ) {
        let Some(target) = evaluate_schedule(&self.schedule, minute_of_day, day_of_year).target_mode
        else {
            self.override_latched_window = None;
            return;
        };
        if target.is_dark() != new_dark {
            self.override_latched_window = Some(target);
        } else {
            self.override_latched_window = None;
        }
    }
}

/// Zero-subprocess local `(minute_of_day, day_of_year)` via GLib with pure-Rust UTC fallback.
pub(crate) fn current_local_minute_and_doy() -> (u16, u16) {
    if let Ok(dt) = glib::DateTime::now_local() {
        let minute = (dt.hour().clamp(0, 23) as u16) * 60 + (dt.minute().clamp(0, 59) as u16);
        let doy = (dt.day_of_year().clamp(1, 366)) as u16;
        return (minute, doy);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc_minute_and_doy_from_unix(secs)
}

struct SolarSchedulerSlot {
    state: DayNightSchedulerState,
    timer: Option<glib::SourceId>,
    coord: Weak<RefCell<ShellCoordinator>>,
    ephemeral: bool,
}

thread_local! {
    static SOLAR_SCHEDULER: RefCell<Option<SolarSchedulerSlot>> = const { RefCell::new(None) };
    static APPLYING_SOLAR_TICK: Cell<bool> = const { Cell::new(false) };
}

fn arm_or_cancel_solar_timer_locked(slot: &mut SolarSchedulerSlot) -> Option<glib::SourceId> {
    if slot.ephemeral || !slot.state.is_active() {
        return slot.timer.take();
    }
    if slot.timer.is_some() {
        return None;
    }
    let src = glib::timeout_add_local(Duration::from_secs(60), move || {
        run_day_night_scheduler_tick()
    });
    slot.timer = Some(src);
    None
}

struct ApplyingSolarTickGuard {
    prev: bool,
}

impl ApplyingSolarTickGuard {
    fn enter() -> Self {
        let prev = APPLYING_SOLAR_TICK.with(|flag| {
            let old = flag.get();
            flag.set(true);
            old
        });
        Self { prev }
    }
}

impl Drop for ApplyingSolarTickGuard {
    fn drop(&mut self) {
        APPLYING_SOLAR_TICK.with(|flag| flag.set(self.prev));
    }
}

fn apply_solar_target_dark(weak_coord: &Weak<RefCell<ShellCoordinator>>, target_dark: bool) {
    let Some(strong) = weak_coord.upgrade() else {
        return;
    };
    let Ok(mut guard) = strong.try_borrow_mut() else {
        tracing::warn!("ShellCoordinator busy during solar polarity transition; skipping tick");
        return;
    };
    let _applying = ApplyingSolarTickGuard::enter();
    let _ = guard.apply_theme_live(None, Some(target_dark));
}

fn run_day_night_scheduler_tick() -> glib::ControlFlow {
    let (weak_coord, target_dark, keep_running) = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let Some(slot) = opt.as_mut() else {
            return (None, None, false);
        };
        if slot.ephemeral || slot.coord.strong_count() == 0 {
            slot.timer = None;
            return (None, None, false);
        }
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        if !slot.state.is_active() {
            // Immediately drop the 60s timer when schedule flips to `Off` (zero idle CPU).
            slot.timer = None;
            return (None, None, false);
        }
        let Some(strong) = slot.coord.upgrade() else {
            slot.timer = None;
            return (None, None, false);
        };
        let Ok(coord_ref) = strong.try_borrow() else {
            return (None, None, true);
        };
        let current_dark = coord_ref.model.snapshot.dark_mode;
        drop(coord_ref);
        drop(strong);
        let (now_min, now_doy) = current_local_minute_and_doy();
        let next = slot.state.evaluate(now_min, now_doy, current_dark);
        (Some(slot.coord.clone()), next, true)
    });

    if let (Some(weak), Some(dark)) = (weak_coord, target_dark) {
        apply_solar_target_dark(&weak, dark);
    }
    if keep_running {
        glib::ControlFlow::Continue
    } else {
        glib::ControlFlow::Break
    }
}

/// Install the live local Day/Night polarity scheduler for `rc_coord`.
/// Skipped completely when `ephemeral` is `true` or when `day-night-schedule.json` is `Off`
/// (zero background timers when disabled).
pub(crate) fn install_day_night_scheduler(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let ephemeral = rc_coord.borrow().model.ephemeral;
    if ephemeral {
        return;
    }
    let current_dark = rc_coord.borrow().model.snapshot.dark_mode;
    let (initial_target, canceled_new, prev_slot) = SOLAR_SCHEDULER.with(|cell| {
        let mut slot = SolarSchedulerSlot {
            state: DayNightSchedulerState::default(),
            timer: None,
            coord: Rc::downgrade(rc_coord),
            ephemeral,
        };
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        let target = if slot.state.is_active() {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state.evaluate(now_min, now_doy, current_dark)
        } else {
            None
        };
        let canceled_new = arm_or_cancel_solar_timer_locked(&mut slot);
        let prev = cell.borrow_mut().replace(slot);
        (target, canceled_new, prev)
    });
    let mut canceled_new = canceled_new;
    let _ = remove_source_if_live(&mut canceled_new);
    if let Some(mut prev) = prev_slot {
        let _ = remove_source_if_live(&mut prev.timer);
    }
    if let Some(dark) = initial_target {
        apply_solar_target_dark(&Rc::downgrade(rc_coord), dark);
    }
}

pub(super) fn sync_day_night_scheduler_from_disk_deferred(current_dark: bool) {
    let (weak_opt, pending_dark, canceled_timer) = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let Some(slot) = opt.as_mut() else {
            return (None, None, None);
        };
        if slot.ephemeral {
            return (None, None, None);
        }
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        let canceled_timer = arm_or_cancel_solar_timer_locked(slot);
        let next = if slot.state.is_active() {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state.evaluate(now_min, now_doy, current_dark)
        } else {
            None
        };
        (Some(slot.coord.clone()), next, canceled_timer)
    });
    let mut canceled_timer = canceled_timer;
    let _ = remove_source_if_live(&mut canceled_timer);

    if let (Some(weak), Some(dark)) = (weak_opt, pending_dark) {
        // Defer applying because we may currently be inside `apply_theme_and_settings_live`.
        glib::idle_add_local_once(move || {
            apply_solar_target_dark(&weak, dark);
        });
    }
}

/// Cancel and clear the thread-local Day/Night polarity scheduler timer (used on
/// `ShellCoordinator` teardown).
pub(in crate::daemon) fn cancel_day_night_scheduler() {
    let prev = SOLAR_SCHEDULER.with(|cell| cell.borrow_mut().take());
    if let Some(mut slot) = prev {
        let _ = remove_source_if_live(&mut slot.timer);
    }
}

pub(super) fn notify_manual_polarity_change(new_dark: bool) {
    if APPLYING_SOLAR_TICK.with(Cell::get) {
        return;
    }
    SOLAR_SCHEDULER.with(|cell| {
        if let Some(slot) = cell.borrow_mut().as_mut()
            && !slot.ephemeral
            && slot.state.is_active()
        {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state
                .record_manual_polarity_change(now_min, now_doy, new_dark);
        }
    });
}
