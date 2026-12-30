//! Idle timer controls in the existing perf-power-timers card. Each action
//! changes a single key on the displayed revision. Never infer active timers
//! from a saved preference or from an old daemon's unconditional Ack.

mod controls;
mod custom;
#[cfg(test)]
mod tests;
mod worker;

use crate::{
    domains::{DomainCoordinator, sanitize::sanitize_error_text},
    runtime::{StudioInitialData, StudioRuntime},
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PowerTimersDocument;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use worker::{Action, Status};

const MAX_POWER_ERR_CHARS: usize = 200;

/// Format sanitized tooltip and toast text for power-timer IPC reload or disk save failures.
pub(super) fn format_power_timer_err(
    raw_err: &str,
    prefix_zh: &'static str,
    prefix_en: &'static str,
    loc: UiLocale,
) -> (String, String) {
    let safe = sanitize_error_text(raw_err, MAX_POWER_ERR_CHARS);
    let prefix = tr(loc, prefix_zh, prefix_en);
    let toast = if safe.is_empty() {
        prefix.to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("{prefix}：{safe}"),
            UiLocale::EnUs => format!("{prefix}: {safe}"),
        }
    };
    (safe, toast)
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    controls: controls::Widgets,
    busy: Cell<bool>,
    generation: Cell<u64>,
    current: RefCell<Option<PowerTimersDocument>>,
}

impl Panel {
    fn invalidate(&self) {
        self.generation.set(self.generation.get().saturating_add(1));
    }

    fn run(self: &Rc<Self>, action: Action) {
        if self.busy.get() || (self.rt.read_only_mode && action != Action::Read) {
            return;
        }
        let source = self.current.borrow().clone();
        if action != Action::Read && source.is_none() {
            return;
        }
        if action == Action::Read {
            // A refresh or remap can select another document. Do not attach
            // an earlier draft to a newly resolved state root.
            self.controls.dismiss_drafts();
        }
        self.invalidate();
        self.busy.set(true);
        self.controls.update(
            source.as_ref(),
            Status::Working,
            self.loc,
            self.rt.read_only_mode,
        );
        let ticket = self.generation.get();
        let panel = Rc::clone(self);
        self.coord.spawn_scoped(
            &self.rt,
            worker::perform(
                niridesk_sys::state_root_dir,
                self.rt.socket_path.clone(),
                source,
                action,
            ),
            move |report| {
                panel.busy.set(false);
                if panel.generation.get() != ticket {
                    // A remap during an outstanding disk operation must not
                    // expose the old values or discard the requested refresh.
                    if panel.controls.visible() {
                        panel.run(Action::Read);
                    }
                    return;
                }
                panel.controls.update(
                    report.current.as_ref(),
                    report.status,
                    panel.loc,
                    panel.rt.read_only_mode,
                );
                panel.current.replace(report.current);
            },
        );
    }
}

pub(super) fn build_power_timers_card(
    runtime: &StudioRuntime,
    _initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, controls, actions) = controls::build(loc);
    controls.update(None, Status::Working, loc, runtime.read_only_mode);
    let panel = Rc::new(Panel {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        controls,
        busy: Cell::new(false),
        generation: Cell::new(0),
        current: Default::default(),
    });
    for (button, action) in actions {
        let owner = panel.clone();
        button.connect_clicked(move |button| {
            if !button.is_sensitive() || !button.is_mapped() {
                return;
            }
            owner.run(action);
        });
    }
    let owner = Rc::downgrade(&panel);
    panel.controls.connect_custom(move |timer, minutes| {
        if let Some(owner) = owner.upgrade() {
            owner.run(Action::Set(timer, minutes));
        }
    });
    let owner = panel.clone();
    card.connect_map(move |_| owner.run(Action::Read));
    card.connect_unmap(move |_| {
        panel.invalidate();
        panel.current.replace(None);
    });
    card
}
