//! Shell brightness gestures, hardware receipts, and isolated preview.
//! IPC acceptance is not a hardware receipt. The live display changes only
//! with feedback from the worker. A gesture belongs to the rendered target.

use crate::daemon::ShellCoordinator;
use crate::state::brightness_issue;
use niridesk_ipc::OsdPayload;
use niridesk_sys::{BrightnessError, BrightnessFeedback, BrightnessKey};
use std::{cell::RefCell, rc::Rc};

type Main = Rc<RefCell<ShellCoordinator>>;

#[derive(Clone, Copy)]
pub(in crate::daemon) enum Action {
    Set(u8),
    Step(i16),
    Refresh,
}

pub(in crate::daemon) fn request(
    main: &Main,
    target: Option<BrightnessKey>,
    action: Action,
) -> Result<(), BrightnessError> {
    use Action::*;
    if main.borrow().model.ephemeral {
        let mut g = main.borrow_mut();
        let old = g.model.snapshot.brightness_percent;
        let percent = match action {
            Set(value) => value.min(100),
            Step(delta) => (i32::from(old) + i32::from(delta)).clamp(1, 100) as u8,
            Refresh => return Ok(()),
        };
        g.model.snapshot.brightness_percent = percent;
        sync(&mut g);
        if matches!(action, Step(_)) {
            g.present_osd(&OsdPayload::Brightness {
                percent,
                output_name: None,
            });
        }
        return Ok(());
    }

    let g = main.borrow();
    let worker = &g.backend.brightness;
    if matches!(action, Refresh) {
        return worker.refresh();
    }
    let state = worker.current();
    if state.target != target {
        return Err(BrightnessError::Changed);
    }
    if let Err(issue) = state.result
        && state.target.is_none()
        && issue != BrightnessError::NotRead
    {
        return Err(issue);
    }
    match action {
        Set(percent) => worker.set(target, percent),
        Step(delta) => worker.step(target, delta),
        Refresh => worker.refresh(),
    }
}

pub(super) fn gesture(main: &Main, key: Option<BrightnessKey>, action: Action) {
    if let Err(issue) = request(main, key, action) {
        let g = main.borrow();
        g.quick_deck.sync_sliders_only(&g.model);
        report(&g, issue);
    }
}

fn report(g: &ShellCoordinator, issue: BrightnessError) {
    g.present_osd(&OsdPayload::Custom {
        icon: "dialog-warning-symbolic".into(),
        label: brightness_issue(g.model.locale(), issue).into(),
        progress: None,
    });
}

fn sync(g: &mut ShellCoordinator) {
    g.rail.sync_from_model(&g.model);
    g.sync_stage_rail_if_changed();
    if g.is_quick_deck_open() {
        g.quick_deck.sync_sliders_only(&g.model);
    } else {
        g.quick_deck_dirty = true;
    }
}

pub(super) fn receive(main: &Main, state: BrightnessFeedback) {
    let mut g = main.borrow_mut();
    if g.model.ephemeral {
        return;
    }
    g.model.brightness_available = state.result.is_ok();
    g.model.snapshot.brightness_percent = state.result.as_ref().map_or(u8::MAX, |v| v.percent());
    g.model.brightness_live = state;
    sync(&mut g);
    let state = &g.model.brightness_live;
    match &state.result {
        Ok(reading) if state.announce => g.present_osd(&OsdPayload::Brightness {
            percent: reading.percent(),
            output_name: reading.device().backend().output_name().map(str::to_owned),
        }),
        Err(issue) if state.report_errors => report(&g, *issue),
        _ => {}
    }
}
