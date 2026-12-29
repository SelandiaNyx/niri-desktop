//! Confirm an exact device and reviewed settings before sending any HID
//! requests. A page change invalidates pending dialogs and queued operations.
//! Workers never fall back to another device or run on the GTK thread.

use super::super::rgb_helpers::{format_idle_sleep_label, format_razer_battery_badge};
use super::copy_and_math::{
    clamp_dpi_i32, format_razer_apply_success_copy, format_razer_read_success_copy,
};
use super::{
    RazerSharedState,
    controls::{RazerBuiltControls, downgrade_dpi_preset_btns, update_dpi_preset_pills_weak},
};
use crate::domains::{DomainCoordinator, confirm_action, set_badge_state};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, BatteryStatus, DpiPair, KnownDriver, RazerMouseController, RgbError,
    probe::ControlTarget,
    razer::{MouseSettings, ReviewError},
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

mod prompts;
use prompts::{confirmation, failure_copy};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Read,
    Change {
        before: MouseSettings,
        after: MouseSettings,
        undo: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct Reading {
    settings: Option<MouseSettings>,
    battery: Option<BatteryStatus>,
}

enum Failure {
    Device(RgbError),
    Review(ReviewError),
    Expired,
}

fn perform(
    target: &ControlTarget,
    request: Request,
    valid: impl Fn() -> bool,
) -> Result<Reading, Failure> {
    if !valid() {
        return Err(Failure::Expired);
    }
    let handle = target
        .open_verified(KnownDriver::RazerDeathAdderV3HyperSpeed)
        .map_err(Failure::Device)?;
    if !valid() {
        return Err(Failure::Expired);
    }
    let mut ctrl = RazerMouseController::new(handle);
    match request {
        Request::Read => {
            // Battery support and settings support are independent. Optional
            // DPI-stage/threshold queries do not block either result.
            let battery = ctrl.get_battery();
            if !valid() {
                return Err(Failure::Expired);
            }
            let settings = ctrl.read_settings();
            if let (Err(err), Err(_)) = (&battery, &settings) {
                return Err(Failure::Review(match err {
                    RgbError::RazerBusy { .. } | RgbError::Timeout { .. } => {
                        ReviewError::Unavailable
                    }
                    _ => ReviewError::Invalid,
                }));
            }
            Ok(Reading {
                settings: settings.ok(),
                battery: battery.ok(),
            })
        }
        Request::Change { before, after, .. } => {
            // Once a change begins, finish the readback/rollback even if the
            // user leaves the page. The descriptor still binds this device.
            ctrl.apply_reviewed(before, after)
                .map_err(Failure::Review)?;
            Ok(Reading {
                settings: Some(after),
                battery: None,
            })
        }
    }
}

#[derive(Default)]
struct History {
    current: Cell<Option<MouseSettings>>,
    previous: Cell<Option<MouseSettings>>,
}

impl History {
    fn receive(&self, request: Request, result: Option<MouseSettings>) {
        let old = self.current.replace(result);
        match request {
            Request::Read if old == result => {}
            Request::Change {
                before,
                after,
                undo: false,
            } if result == Some(after) => self.previous.set(Some(before)),
            _ => self.previous.set(None),
        }
    }

    fn change(&self, dpi: u16, state: &RazerSharedState) -> Option<Request> {
        let before = self.current.get()?;
        let after = MouseSettings {
            // The preset UI edits one DPI value. Never overwrite the second
            // axis with the first when only changing polling or idle time.
            dpi: if dpi == before.dpi.x {
                before.dpi
            } else {
                DpiPair::uniform(dpi).ok()?
            },
            polling: state.polling.get(),
            idle_seconds: state.sleep_secs.get(),
        };
        (after != before).then_some(Request::Change {
            before,
            after,
            undo: false,
        })
    }

    fn undo(&self) -> Option<Request> {
        Some(Request::Change {
            before: self.current.get()?,
            after: self.previous.get()?,
            undo: true,
        })
    }
}

struct Session {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    target: ControlTarget,
    history: History,
    pending: Arc<AtomicU64>,
    busy: Cell<bool>,
    read: glib::WeakRef<gtk4::Button>,
    apply: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    editor: glib::WeakRef<gtk4::Box>,
    feedback: glib::WeakRef<gtk4::Label>,
    battery: glib::WeakRef<gtk4::Label>,
    project: Box<dyn Fn(MouseSettings)>,
}

impl Session {
    fn ask(self: &Rc<Self>, button: &gtk4::Button, request: Request) {
        if self.runtime.read_only_mode
            || self.busy.get()
            || !button.is_mapped()
            || !button.is_sensitive()
        {
            return;
        }
        let id = self.pending.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let (heading, details, accept) = confirmation(request, &self.target.label(), self.loc);
        let session = Rc::downgrade(self);
        confirm_action(Some(button), heading, &details, accept, move || {
            let Some(session) = session.upgrade() else {
                return;
            };
            if session.pending.load(Ordering::Acquire) == id
                && session.read.upgrade().is_some_and(|btn| btn.is_mapped())
                && !session.busy.get()
            {
                session.run(request, id);
            }
        });
    }

    fn refresh_controls(&self) {
        let editable = self.history.current.get().is_some();
        let active = !self.busy.get();
        if let Some(button) = self.read.upgrade() {
            button.set_sensitive(active);
        }
        if let Some(button) = self.apply.upgrade() {
            button.set_sensitive(active && editable);
            button.set_visible(editable);
        }
        if let Some(button) = self.undo.upgrade() {
            button.set_sensitive(active && self.history.undo().is_some());
            button.set_visible(self.history.undo().is_some());
        }
        if let Some(editor) = self.editor.upgrade() {
            editor.set_sensitive(active && editable);
            editor.set_visible(editable);
        }
    }

    fn message(&self, text: &str) {
        if let Some(label) = self.feedback.upgrade() {
            label.set_text(text);
        }
    }

    fn run(self: &Rc<Self>, request: Request, id: u64) {
        self.busy.set(true);
        self.refresh_controls();
        self.message(tr(self.loc, "正在与鼠标通信…", "Contacting mouse…"));
        let target = self.target.clone();
        let pending = self.pending.clone();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    perform(&target, request, || pending.load(Ordering::Acquire) == id)
                })
                .await
                .unwrap_or(Err(Failure::Review(ReviewError::Unconfirmed)))
            },
            move |result| {
                let Some(session) = weak.upgrade() else {
                    return;
                };
                // An unmap cancels pending reads and queued operations. Once
                // an approved write starts, keep its verified result and undo
                // in this same session. A rescan drops the whole session and
                // the weak reference above, so it cannot update a new device.
                let result =
                    if request == Request::Read && session.pending.load(Ordering::Acquire) != id {
                        Err(Failure::Expired)
                    } else {
                        result
                    };
                session.finish(request, result);
            },
        );
    }

    fn finish(&self, request: Request, result: Result<Reading, Failure>) {
        self.busy.set(false);
        let loc = self.loc;
        let settings = result.as_ref().ok().and_then(|reading| reading.settings);
        self.history.receive(request, settings);
        if let Some(settings) = settings {
            (self.project)(settings);
        }
        let battery = result.as_ref().ok().and_then(|reading| reading.battery);
        if (request == Request::Read || result.is_err())
            && let Some(badge) = self.battery.upgrade()
        {
            let access = if battery.is_some() {
                Some(AccessStatus::ReadWrite)
            } else {
                None
            };
            let (kind, label) = format_razer_battery_badge(battery, access, loc);
            set_badge_state(&badge, kind, &label);
            badge.set_tooltip_text(Some(tr(
                loc,
                "仅显示上次主动读取的电量。",
                "Battery level at the last requested reading.",
            )));
        }
        let text = match result {
            Err(error) => failure_copy(error, loc),
            Ok(Reading { settings: None, .. }) => tr(
                loc,
                "仅能读取电量，设置不可用。",
                "Battery only. Settings are unavailable.",
            )
            .into(),
            Ok(Reading {
                settings: Some(data),
                ..
            }) => match request {
                Request::Change { undo: true, .. } => tr(
                    loc,
                    "已恢复并核对原设置。",
                    "Original settings restored and verified.",
                )
                .into(),
                Request::Change { .. } => format_razer_apply_success_copy(
                    data.dpi.x,
                    data.polling.as_hz(),
                    data.idle_seconds,
                    loc,
                ),
                Request::Read => match battery {
                    Some(b) => format_razer_read_success_copy(
                        data.dpi.x,
                        data.polling.as_hz(),
                        b.percent,
                        loc,
                    ),
                    None => tr(
                        loc,
                        "已读取设置，电量不可用。",
                        "Settings read. Battery unavailable.",
                    )
                    .into(),
                },
            },
        };
        self.message(&text);
        self.refresh_controls();
    }
}

pub(super) fn wire_razer_actions(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    battery: &gtk4::Label,
    target: ControlTarget,
    loc: UiLocale,
) {
    let ui = Rc::new(Session {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        target,
        history: History::default(),
        pending: Arc::new(AtomicU64::new(0)),
        busy: Cell::new(false),
        read: built.read_btn.downgrade(),
        apply: built.apply_btn.downgrade(),
        undo: built.undo_btn.downgrade(),
        editor: built.editor.downgrade(),
        feedback: built.feedback.downgrade(),
        battery: battery.downgrade(),
        project: project_settings(state, built, loc),
    });
    let pending = ui.pending.clone();
    built.read_btn.connect_unmap(move |_| {
        pending.fetch_add(1, Ordering::Release);
    });
    let read = ui.clone();
    built
        .read_btn
        .connect_clicked(move |btn| read.ask(btn, Request::Read));

    let spin = built.dpi_spin.downgrade();
    let state = state.clone();
    let apply = ui.clone();
    built.apply_btn.connect_clicked(move |btn| {
        let Some(spin) = spin.upgrade() else { return };
        spin.update();
        if let Some(request) = apply
            .history
            .change(clamp_dpi_i32(spin.value_as_int()), &state)
        {
            apply.ask(btn, request);
        } else {
            apply.message(tr(loc, "设置未变化。", "Settings unchanged."));
        }
    });
    built.undo_btn.connect_clicked(move |btn| {
        if let Some(request) = ui.history.undo() {
            ui.ask(btn, request);
        }
    });
}

fn project_settings(
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    loc: UiLocale,
) -> Box<dyn Fn(MouseSettings)> {
    let state = state.clone();
    let spin = built.dpi_spin.downgrade();
    let presets = downgrade_dpi_preset_btns(&built.dpi_preset_btns);
    let polling = built.poll_seg.downgrade();
    let adjustment = built.sleep_adj.downgrade();
    let readout = built.sleep_ro.downgrade();
    Box::new(move |values| {
        let prev = state.suppress_ui.replace(true);
        state.dpi.set(values.dpi.x);
        if let Some(spin) = spin.upgrade() {
            spin.set_value(f64::from(values.dpi.x));
        }
        update_dpi_preset_pills_weak(&presets, values.dpi.x);
        state.polling.set(values.polling);
        polling.set_active(values.polling);
        state.sleep_secs.set(values.idle_seconds);
        if let Some(adj) = adjustment.upgrade() {
            adj.set_value(f64::from(values.idle_seconds));
        }
        if let Some(label) = readout.upgrade() {
            label.set_text(&format_idle_sleep_label(values.idle_seconds, loc));
        }
        state.suppress_ui.set(prev);
    })
}

#[cfg(test)]
mod tests;
