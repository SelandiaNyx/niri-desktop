//! Omni-Ray launches through Studio's verified desktop-entry and preferences pipeline.
//! Scanning XDG entries, preparing an affinity mask, and spawning an application can all
//! block. They run separately from both GTK and the SQLite writer. Only a successful
//! invocation changes the ranking; a late report cannot overwrite a newer launch OSD.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::{gio, glib};
use niridesk_ipc::{ShellSurface, SurfaceAction};
use niridesk_sys::apps_and_store::{LaunchError, launch_current_desktop_app};
use niridesk_sys::{
    DesktopAppEntry, GpuLaunchMode, WaydroidLaunch, WaydroidLaunchError,
    probe_waydroid_session_status,
};

use crate::daemon::ShellCoordinator;
use crate::state::now_epoch_ms;

pub(super) fn launch(
    coord: &Rc<RefCell<ShellCoordinator>>,
    app: DesktopAppEntry,
    gpu: GpuLaunchMode,
) {
    let android = WaydroidLaunch::requires_review(&app);
    if coord.borrow().omniray.android_review.pending() {
        return;
    }
    if !android {
        close_launcher(coord);
    }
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
        let result = if android {
            let Some((selection, runtime)) = review(&weak, &app, token).await else {
                return;
            };
            runtime.spawn(selection.launch(gpu)).await.ok().map(|r| {
                r.map_err(|err| match err {
                    WaydroidLaunchError::Changed | WaydroidLaunchError::OtherSession => {
                        LaunchError::EntryChanged
                    }
                    _ => LaunchError::Unavailable,
                })
            })
        } else {
            gio::spawn_blocking(move || launch_current_desktop_app(&app, gpu))
                .await
                .ok()
        };
        let Some(coord) = weak.upgrade() else { return };
        let guard = coord.borrow();
        let store = &guard.model.store;
        if store.launch_revision.current(token) {
            match &result {
                Some(Ok(report)) if android && !report.adjustments.is_empty() => guard
                    .storage_warning(
                        "已请求启动安卓应用，部分启动设置未使用。",
                        "Android launch requested. Some launch settings were skipped.",
                    ),
                Some(Ok(report)) if report.adjustments.is_empty() => {}
                Some(Ok(_)) => guard.storage_warning(
                    "应用已启动，部分启动设置不可用。",
                    "App launched with some settings unavailable.",
                ),
                Some(Err(_)) if android => guard.storage_warning(
                    "安卓会话或应用不可用，请重新选择。",
                    "Android session or app unavailable. Select the app again.",
                ),
                Some(Err(LaunchError::EntryChanged)) => guard.storage_warning(
                    "应用入口已变更，请重新选择。",
                    "The app entry changed. Select it again.",
                ),
                _ => guard.storage_warning("无法启动应用。", "Could not launch the app."),
            }
        }
        if !matches!(result, Some(Ok(_))) {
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

fn close_launcher(coord: &Rc<RefCell<ShellCoordinator>>) {
    let _ = ShellCoordinator::set_surface_visibility(
        coord,
        &ShellSurface::Launcher,
        SurfaceAction::Close,
        false,
    );
}

/// The pending page owns the only sender. A cancel, query change, surface
/// unmap or stale revision prevents the selection from reaching the worker.
/// No strong coordinator reference survives either await.
async fn review(
    weak: &Weak<RefCell<ShellCoordinator>>,
    app: &DesktopAppEntry,
    token: u64,
) -> Option<(WaydroidLaunch, tokio::runtime::Handle)> {
    let (runtime, reply) = {
        let coord = weak.upgrade()?;
        let guard = coord.borrow();
        if !guard.is_omniray_open() || !guard.model.store.launch_revision.current(token) {
            return None;
        }
        let runtime = guard.backend.launch_runtime.clone()?;
        let reply = guard
            .omniray
            .android_review
            .begin(token, guard.model.locale(), app)?;
        (runtime, reply)
    };
    let result = runtime.spawn(probe_waydroid_session_status()).await;
    let selection = {
        let coord = weak.upgrade()?;
        let guard = coord.borrow();
        let view = &guard.omniray.android_review;
        if !guard.is_omniray_open() || !guard.model.store.launch_revision.current(token) {
            view.dismiss_if(token, false);
            return None;
        }
        let selection = result.ok().and_then(|status| status.review(app).ok());
        let Some(selection) = selection.filter(|s| view.ready(token, s.mode())) else {
            if view.dismiss_if(token, true) {
                guard.storage_warning(
                    "无法核实安卓会话和启动器，已取消请求。",
                    "Could not verify the Android session and launcher. Request canceled.",
                );
            }
            return None;
        };
        selection
    };
    reply.await.ok()?;
    let coord = weak.upgrade()?;
    {
        let guard = coord.borrow();
        if !guard.omniray.android_review.dismiss_if(token, false)
            || !guard.model.store.launch_revision.current(token)
            || !guard.is_omniray_open()
        {
            return None;
        }
    }
    close_launcher(&coord);
    Some((selection, runtime))
}
