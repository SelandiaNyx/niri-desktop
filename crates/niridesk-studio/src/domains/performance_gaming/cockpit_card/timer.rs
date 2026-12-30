//! Visibility-aware 1.5s background telemetry sampling timer for `"perf-cockpit"`.
//!
//! - **What this file owns**:
//!   Lifecycle management of the `glib::timeout_add_local` sampling timer (`map` start, `unmap` /
//!   `destroy` removal, hidden-tab pause badge, and scoped `spawn_blocking` sampling).
//! - **Explicitly does NOT touch**: Widget layout, sparkline drawing, or snapshot formatting.
//! - **Fault-isolation & safety boundaries**: Stores and explicitly removes its `glib::SourceId`
//!   on `unmap` and `destroy`, guards ticks with `WeakRef` and `coord.generation()`, and never
//!   probes hardware on the GTK main thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;

use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Attach the visibility-aware 1.5s background telemetry sampler to `cockpit_card`.
pub(super) fn attach_telemetry_timer(
    cockpit_card: &gtk4::Box,
    sensors_scroller: &gtk4::ScrolledWindow,
    sampler_badge: &gtk4::Label,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)>,
    loc: UiLocale,
) {
    // Store and explicitly remove the 1.5s SourceId on unmap/destroy so hidden tabs never
    // leak timers or waste CPU wakeups, and update badge CSS via `set_badge_state`.
    let timer_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let in_flight = Rc::new(std::cell::Cell::new(false));
    let sample_gen = Rc::new(std::cell::Cell::new(0_u64));
    let start_timer: Rc<dyn Fn()> = {
        let tid_slot = Rc::clone(&timer_id);
        let sc_w = sensors_scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_timer = runtime.clone();
        let coord_timer = coord.clone();
        let badge_timer = sampler_badge.downgrade();
        let apply_timer = Rc::clone(&apply_telemetry_ui);
        let expected_gen = coord.generation();
        let in_flight_slot = Rc::clone(&in_flight);
        let sample_gen_slot = Rc::clone(&sample_gen);
        Rc::new(move || {
            if tid_slot.borrow().is_some() {
                return;
            }
            let tid_inner = Rc::clone(&tid_slot);
            let sc_w = sc_w.clone();
            let active_tab_ref = Rc::clone(&active_tab_ref);
            let rt_timer = rt_timer.clone();
            let coord_timer = coord_timer.clone();
            let badge_timer = badge_timer.clone();
            let apply_timer = Rc::clone(&apply_timer);
            let in_flight_t = Rc::clone(&in_flight_slot);
            let sample_gen_t = Rc::clone(&sample_gen_slot);
            let id = glib::timeout_add_local(Duration::from_millis(1500), move || {
                let Some(sc) = sc_w.upgrade() else {
                    if let Ok(mut slot) = tid_inner.try_borrow_mut() {
                        *slot = None;
                    }
                    return glib::ControlFlow::Break;
                };
                if coord_timer.generation() != expected_gen {
                    if let Ok(mut slot) = tid_inner.try_borrow_mut() {
                        *slot = None;
                    }
                    return glib::ControlFlow::Break;
                }
                let domain_visible = sc.is_mapped()
                    && sc.is_visible()
                    && *active_tab_ref.borrow() == StudioTab::PerformanceGaming;
                if !domain_visible {
                    if let Some(b) = badge_timer.upgrade() {
                        set_badge_state(
                            &b,
                            BadgeKind::Neutral,
                            tr(loc, "后台已休眠", "Paused"),
                        );
                    }
                    return glib::ControlFlow::Continue;
                }
                if let Some(b) = badge_timer.upgrade() {
                    set_badge_state(
                        &b,
                        BadgeKind::Ok,
                        tr(loc, "实时监控中", "Live Telemetry"),
                    );
                }
                // Avoid piling up blocking sampler threads if `HardwareMonitor::sample()` stalls.
                if in_flight_t.replace(true) {
                    return glib::ControlFlow::Continue;
                }
                let my_sample_gen = sample_gen_t.get();
                let hw = Arc::clone(&rt_timer.hw_monitor);
                let apply_done = Rc::clone(&apply_timer);
                let in_flight_done = Rc::clone(&in_flight_t);
                let sample_gen_done = Rc::clone(&sample_gen_t);
                coord_timer.spawn_scoped(
                    &rt_timer,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            hw.lock().ok().and_then(|mut g| {
                                g.get_or_insert_with(niridesk_sys::HardwareMonitor::new)
                                    .sample_for_studio()
                                    .ok()
                            })
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    move |snap_opt| {
                        in_flight_done.set(false);
                        if sample_gen_done.get() != my_sample_gen {
                            return;
                        }
                        if let Some(ref snap) = snap_opt {
                            apply_done(snap);
                        }
                    },
                );
                glib::ControlFlow::Continue
            });
            if let Ok(mut slot) = tid_slot.try_borrow_mut() {
                *slot = Some(id);
            } else {
                id.remove();
            }
        })
    };

    let start_on_map = start_timer.clone();
    cockpit_card.connect_map(move |_| start_on_map());
    let tid_unmap = Rc::clone(&timer_id);
    let badge_unmap = sampler_badge.downgrade();
    let sample_gen_unmap = Rc::clone(&sample_gen);
    cockpit_card.connect_unmap(move |_| {
        sample_gen_unmap.set(sample_gen_unmap.get().wrapping_add(1));
        if let Ok(mut slot) = tid_unmap.try_borrow_mut()
            && let Some(id) = slot.take()
        {
            id.remove();
        }
        if let Some(b) = badge_unmap.upgrade() {
            set_badge_state(&b, BadgeKind::Neutral, tr(loc, "后台已休眠", "Paused"));
        }
    });
    let tid_destroy = Rc::clone(&timer_id);
    let sample_gen_destroy = sample_gen;
    cockpit_card.connect_destroy(move |_| {
        sample_gen_destroy.set(sample_gen_destroy.get().wrapping_add(1));
        if let Ok(mut slot) = tid_destroy.try_borrow_mut()
            && let Some(id) = slot.take()
        {
            id.remove();
        }
    });
    if sensors_scroller.is_mapped() {
        start_timer();
    }
}
