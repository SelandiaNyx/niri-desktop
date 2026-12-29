//! Re-read a schedule on the existing state FIFO. A save arms the timer but
//! leaves the current palette alone. Resume is a distinct, correlated action.
//! A later manual choice or replacement plan always supersedes its receipt.

use super::super::preferences::Reply;
use super::*;
use niridesk_ipc::DaemonResponse;
use niridesk_sys::AppearanceDocument;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Tick,
    Load([u8; 32]),
    Resume([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Decision {
    Reject,
    Armed,
    Project(bool),
}

impl SolarSchedulerSlot {
    // The current manual choice may arrive after the worker started. Always
    // evaluate against the live state. A plain save cannot clear that choice
    // by changing the schedule underneath an already-running session.
    fn resolve(
        &mut self,
        disk: DayNightSchedulerState,
        intent: Intent,
        minute: u16,
        doy: u16,
        dark: bool,
    ) -> Decision {
        let manual = self.manual_while_loading.take();
        self.loading = false;
        let reviewed = match intent {
            Intent::Tick => true,
            Intent::Load(id) | Intent::Resume(id) => Some(id) == disk.revision,
        };
        // A stale request may stop a deleted/invalid plan, but cannot
        // start another active plan or reset the user's current override.
        if !reviewed && disk.is_active() {
            return Decision::Reject;
        }
        let changed = self.initialized && self.state.schedule != disk.schedule;
        self.initialized = true;
        self.state.install_file_facts(disk);
        if let Some(value) = manual {
            self.state.record_manual_polarity_change(minute, doy, value);
        } else if matches!(intent, Intent::Resume(_)) && reviewed && self.state.is_active() {
            self.state.override_latched_window = None;
            let target = self.state.evaluate(minute, doy, dark).unwrap_or(dark);
            return Decision::Project(target);
        } else if changed || intent != Intent::Tick {
            // Loading a modified file via the minute tick may race an
            // explicit reload. Both paths wait for the next real boundary.
            self.state.record_manual_polarity_change(minute, doy, dark);
        }
        match intent {
            Intent::Load(_) if reviewed => Decision::Armed,
            Intent::Tick if !changed && manual.is_none() => self
                .state
                .evaluate(minute, doy, dark)
                .map_or(Decision::Armed, Decision::Project),
            Intent::Tick => Decision::Armed,
            _ => Decision::Reject,
        }
    }
}

pub(in crate::daemon) fn review_schedule(
    coord: &Rc<RefCell<ShellCoordinator>>,
    revision: [u8; 32],
    resume: bool,
    reply: Reply,
) {
    if coord.borrow().model.ephemeral || reply.0.is_none() {
        reply.rejected();
        return;
    }
    let intent = if resume {
        Intent::Resume(revision)
    } else {
        Intent::Load(revision)
    };
    queue(coord, intent, reply);
}

pub(in crate::daemon::theme_engine) fn reload_schedule(coord: &Rc<RefCell<ShellCoordinator>>) {
    queue(coord, Intent::Tick, Reply::default());
}

fn queue(coord: &Rc<RefCell<ShellCoordinator>>, intent: Intent, reply: Reply) {
    let Some(token) = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let slot = opt.as_mut()?;
        if slot.ephemeral
            || !slot.coord.ptr_eq(&Rc::downgrade(coord))
            || (slot.loading && intent == Intent::Tick)
        {
            return None;
        }
        slot.generation = slot.generation.saturating_add(1);
        Some(slot.generation)
    }) else {
        reply.rejected();
        return;
    };
    let queued = coord.borrow().model.store.port.submit(
        8192,
        move |_| {
            // An unreadable plan cancels automation, never the desktop.
            // A rejected explicit request cannot acknowledge this fallback.
            let disk =
                DayNightSchedulerState::read(&niridesk_sys::state_root_dir()).unwrap_or_default();
            let zone = disk.is_active().then(glib::TimeZone::local);
            (disk, zone)
        },
        move |coord, (disk, zone)| {
            let dark = coord.borrow().model.snapshot.dark_mode;
            let Some((mut canceled, decision)) = SOLAR_SCHEDULER.with(|cell| {
                let mut opt = cell.borrow_mut();
                let slot = opt.as_mut()?;
                if slot.generation != token || !slot.coord.ptr_eq(&Rc::downgrade(coord)) {
                    return None;
                }
                slot.system_zone = zone;
                let (minute, doy) = time_in_zone(slot.system_zone.as_ref());
                let decision = slot.resolve(disk, intent, minute, doy, dark);
                Some((arm_or_cancel_solar_timer_locked(slot), decision))
            }) else {
                reply.rejected();
                return;
            };
            let _ = remove_source_if_live(&mut canceled);
            match decision {
                Decision::Reject => reply.rejected(),
                Decision::Armed if intent == Intent::Tick => (),
                Decision::Armed => reply.finish(DaemonResponse::Ack {
                    message: "schedule_loaded".into(),
                }),
                Decision::Project(target) => {
                    if target != dark && !apply_solar_target_dark(&Rc::downgrade(coord), target) {
                        reply.rejected();
                    } else if let Intent::Resume(revision) = intent {
                        readback(coord, token, revision, target, reply);
                    }
                }
            }
        },
    );
    SOLAR_SCHEDULER.with(|cell| {
        if let Some(slot) = cell.borrow_mut().as_mut()
            && slot.generation == token
        {
            slot.loading = queued;
            if !queued {
                slot.manual_while_loading = None;
            }
        }
    });
    if !queued {
        coord.borrow().storage_busy();
    }
}

fn confirmed(root: &Path, revision: [u8; 32], dark: bool) -> bool {
    let Ok(schedule) = DayNightDocument::open_in(root) else {
        return false;
    };
    let expected = if dark { "dark" } else { "light" };
    schedule.values().mode != DayNightMode::Off
        && schedule.revision() == revision
        && AppearanceDocument::open_in(root)
            .is_ok_and(|a| a.values().color_mode == expected && a.check_current().is_ok())
        && schedule.check_current().is_ok()
}

// Queue this after the appearance writer on the very same FIFO. The usual
// GTK projection succeeds before I/O completes, which is insufficient here.
fn readback(
    coord: &Rc<RefCell<ShellCoordinator>>,
    token: u64,
    revision: [u8; 32],
    target: bool,
    reply: Reply,
) {
    let queued = coord.borrow().model.store.port.submit(
        512 * 1024,
        move |_| confirmed(&niridesk_sys::state_root_dir(), revision, target),
        move |coord, saved| {
            let current = SOLAR_SCHEDULER.with(|cell| {
                cell.borrow().as_ref().is_some_and(|slot| {
                    slot.generation == token
                        && slot.coord.ptr_eq(&Rc::downgrade(coord))
                        && slot.state.revision == Some(revision)
                })
            });
            if current && saved && coord.borrow().model.snapshot.dark_mode == target {
                reply.finish(DaemonResponse::Ack {
                    message: "schedule_applied".into(),
                });
            } else {
                reply.rejected();
            }
        },
    );
    if !queued {
        coord.borrow().storage_busy();
    }
}

#[cfg(test)]
mod tests;
