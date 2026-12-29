//! Omni-Ray launches through Studio's verified desktop-entry and preferences pipeline.
//! Scanning XDG entries, preparing an affinity mask, and spawning an application can all
//! block. They run separately from both GTK and the SQLite writer. Only a successful
//! invocation changes the ranking; a late report cannot overwrite a newer launch OSD.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::{gio, glib};
use niridesk_sys::apps_and_store::{LaunchError, launch_current_desktop_app};
use niridesk_sys::{DesktopAppEntry, GpuLaunchMode};

use crate::daemon::ShellCoordinator;
use crate::state::now_epoch_ms;

pub(super) fn launch(
    coord: &Rc<RefCell<ShellCoordinator>>,
    app: DesktopAppEntry,
    gpu: GpuLaunchMode,
) {
    let token = {
        let guard = coord.borrow();
        if guard.model.ephemeral {
            return;
        }
        guard.model.store.launch_revision.advance()
    };
    let weak = Rc::downgrade(coord);
    let id = app.desktop_id.clone();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || launch_current_desktop_app(&app, gpu)).await;
        let Some(coord) = weak.upgrade() else { return };
        let guard = coord.borrow();
        let store = &guard.model.store;
        if store.launch_revision.current(token) {
            match &result {
                Ok(Ok(report)) if report.adjustments.is_empty() => {}
                Ok(Ok(_)) => guard.storage_warning(
                    "应用已启动，部分启动设置不可用。",
                    "App launched with some settings unavailable.",
                ),
                Ok(Err(LaunchError::EntryChanged)) => guard.storage_warning(
                    "应用入口已变更，请重新选择。",
                    "The app entry changed. Select it again.",
                ),
                _ => guard.storage_warning("无法启动应用。", "Could not launch the app."),
            }
        }
        if !matches!(result, Ok(Ok(_))) {
            return;
        }
        let now = now_epoch_ms();
        store.port.submit(
            id.len(),
            move |worker| {
                worker.db.record_app_launch(&id, now)?;
                worker.db.app_frecencies()
            },
            |coord, result| {
                let Ok(updated) = result else {
                    tracing::warn!("could not update app ranking");
                    return;
                };
                let mut guard = coord.borrow_mut();
                guard.model.store.frecencies = updated;
                guard.model.omni_data_gen = guard.model.omni_data_gen.saturating_add(1);
            },
        );
    });
}
