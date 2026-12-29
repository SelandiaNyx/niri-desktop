//! Fault-isolated local Day/Night polarity scheduler (`day-night-schedule.json`) with
//! manual-override latch that never fights user polarity toggles until the next boundary.
//!
//! - **What this file owns**: `DayNightSchedulerState`, `current_local_minute_and_doy`,
//!   `install_day_night_scheduler`, `reload_schedule`, and
//!   `notify_manual_polarity_change`.
//! - **Does NOT own**: Theme CSS compilation or display swaps (`housekeeping`, `apply_live`).
//! - **Idle invariant**: Arms zero timers when `ephemeral` is `true` or when the schedule is `Off`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, DayNightSchedule, evaluate_schedule, utc_minute_and_doy_from_unix,
};

use niridesk_sys::{DayNightDocument, DayNightMode};

use super::super::{ShellCoordinator, remove_source_if_live};

mod review;
pub(super) use review::reload_schedule;
pub(in crate::daemon) use review::review_schedule;

#[cfg(test)]
#[path = "solar_tests.rs"]
mod tests;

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
    revision: Option<[u8; 32]>,
}

impl DayNightSchedulerState {
    fn read(root: &Path) -> std::io::Result<Self> {
        let source = DayNightDocument::open_in(root)?;
        let values = source.values();
        let schedule = match values.mode {
            DayNightMode::Off => DayNightSchedule::Off,
            DayNightMode::FixedClock => DayNightSchedule::FixedClock {
                day_start_min: values.day_start_min,
                night_start_min: values.night_start_min,
            },
            DayNightMode::SolarLatitude => DayNightSchedule::SolarLatitude {
                latitude_deg: values.latitude_deg,
            },
        };
        source.check_current()?;
        Ok(Self {
            schedule,
            revision: Some(source.revision()),
            ..Default::default()
        })
    }

    fn install_file_facts(&mut self, disk: Self) {
        self.revision = disk.revision;
        self.set_schedule(disk.schedule);
    }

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

    #[cfg(test)]
    pub(super) fn sync_from_disk(&mut self, root: &Path) -> bool {
        let next = Self::read(root).unwrap_or_default();
        let changed = next.schedule != self.schedule;
        self.install_file_facts(next);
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
        let Some(target) =
            evaluate_schedule(&self.schedule, minute_of_day, day_of_year).target_mode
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

/// Use the OS zone loaded with the schedule, independent of any custom
/// status-bar clock. Resolving a new local zone may read zoneinfo files.
pub(crate) fn current_local_minute_and_doy() -> (u16, u16) {
    let zone = SOLAR_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|slot| slot.system_zone.clone())
    });
    time_in_zone(zone.as_ref())
}

fn time_in_zone(zone: Option<&glib::TimeZone>) -> (u16, u16) {
    if let Some(zone) = zone
        && let Ok(dt) = glib::DateTime::now(zone)
    {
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
    generation: u64,
    loading: bool,
    initialized: bool,
    manual_while_loading: Option<bool>,
    system_zone: Option<glib::TimeZone>,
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

// A queued transition must carry its authorization input even after this
// stack guard has gone out of scope. An absent plan never grants a write.
pub(super) fn applying_revision() -> Option<[u8; 32]> {
    APPLYING_SOLAR_TICK.with(Cell::get).then(|| {
        SOLAR_SCHEDULER
            .with(|cell| cell.borrow().as_ref().and_then(|slot| slot.state.revision))
            .unwrap_or_default()
    })
}

fn apply_solar_target_dark(
    weak_coord: &Weak<RefCell<ShellCoordinator>>,
    target_dark: bool,
) -> bool {
    let Some(strong) = weak_coord.upgrade() else {
        return false;
    };
    let Ok(mut guard) = strong.try_borrow_mut() else {
        tracing::warn!("ShellCoordinator busy during solar polarity transition, skipping tick");
        return false;
    };
    let _applying = ApplyingSolarTickGuard::enter();
    let applied = guard.apply_theme_live(None, Some(target_dark)).is_ok();
    drop(guard);
    if applied {
        // Pure polarity changes need the same deferred GTK provider swap as
        // manual toggles. Release the coordinator borrow before scheduling.
        super::schedule_deferred_theme_housekeeping(&strong);
    }
    applied
}

fn run_day_night_scheduler_tick() -> glib::ControlFlow {
    let coord = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let slot = opt.as_mut()?;
        if !slot.state.is_active() || slot.coord.strong_count() == 0 {
            slot.timer = None;
            return None;
        }
        slot.coord.upgrade()
    });
    let Some(coord) = coord else {
        return glib::ControlFlow::Break;
    };
    reload_schedule(&coord);
    glib::ControlFlow::Continue
}

/// No timer is armed until the worker confirms an active schedule. The
/// ephemeral renderer creates neither a scheduler nor a preference job.
pub(crate) fn install_day_night_scheduler(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    if rc_coord.borrow().model.ephemeral {
        return;
    }
    cancel_day_night_scheduler();
    SOLAR_SCHEDULER.with(|cell| {
        *cell.borrow_mut() = Some(SolarSchedulerSlot {
            state: DayNightSchedulerState::default(),
            timer: None,
            coord: Rc::downgrade(rc_coord),
            ephemeral: false,
            generation: 0,
            loading: false,
            initialized: false,
            manual_while_loading: None,
            system_zone: None,
        });
    });
    reload_schedule(rc_coord);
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
    let (now_min, now_doy) = current_local_minute_and_doy();
    SOLAR_SCHEDULER.with(|cell| {
        if let Some(slot) = cell.borrow_mut().as_mut()
            && !slot.ephemeral
        {
            if slot.loading {
                slot.manual_while_loading = Some(new_dark);
            } else {
                // A manual choice also supersedes a pending write readback.
                slot.generation = slot.generation.saturating_add(1);
            }
            if !slot.state.is_active() {
                return;
            }
            slot.state
                .record_manual_polarity_change(now_min, now_doy, new_dark);
        }
    });
}
