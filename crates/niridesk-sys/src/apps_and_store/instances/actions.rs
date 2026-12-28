//! User-initiated application window controls. Recheck window and process
//! identity after UI confirmation. Ask Niri to close only the chosen window,
//! preserving application save prompts. No broadcast, signal or PID fallback.

use super::{
    AppWindow, DesktopAppEntry, Key, WindowAction, WindowError as Error, WindowResult,
    inspect_app_windows,
};
use crate::app_preferences::{AppPreference, PreferenceKind, inspect_app_preference};
use crate::niri::{NiriAction, NiriClient, NiriWindow};
use std::time::Duration;

pub async fn control_app_window(
    client: &NiriClient,
    app: &DesktopAppEntry,
    selected: &AppWindow,
    action: WindowAction,
) -> Result<WindowResult, Error> {
    let live = inspect_app_windows(client, app).await?;
    if !live.windows.iter().any(|win| win.key == selected.key) {
        return Err(Error::Changed);
    }
    dispatch(client, &selected.key, action).await
}

fn target_in<'a>(windows: &'a [NiriWindow], key: &Key) -> Result<Option<&'a NiriWindow>, Error> {
    let mut matching = windows.iter().filter(|win| win.id == key.id);
    let Some(win) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some()
        || win.pid != Some(key.process.pid())
        || win.app_id.as_deref() != Some(key.app_id.as_str())
    {
        return Err(Error::Changed);
    }
    Ok(Some(win))
}

pub(super) async fn dispatch(
    client: &NiriClient,
    key: &Key,
    action: WindowAction,
) -> Result<WindowResult, Error> {
    // The filesystem scan can outlive the window. The final check uses a new
    // compositor snapshot, never the window that happens to be focused now.
    let windows = client.windows().await.map_err(|_| Error::Unavailable)?;
    target_in(&windows, key)?.ok_or(Error::Changed)?;
    let process = key.process;
    if let WindowAction::ApplySavedCpu(expected) = action {
        let id = key.desktop_id.clone();
        return tokio::task::spawn_blocking(move || {
            let saved = inspect_app_preference(&crate::state_root_dir(), &id, PreferenceKind::Cpu)
                .map_err(|_| Error::Preference)?;
            if saved.value != AppPreference::Cpu(expected.clone()) {
                return Err(Error::Preference);
            }
            let online = crate::detect_cpu_topology().all_online_ids;
            let cpus = if expected.is_empty() {
                &online
            } else {
                &expected
            };
            // Never silently drop a requested offline CPU or report a clipped mask as success.
            if cpus.is_empty() || cpus.iter().any(|id| !online.contains(id)) {
                return Err(Error::Preference);
            }
            Ok(WindowResult::Affinity(process.set_affinity(cpus)?))
        })
        .await
        .map_err(|_| Error::Unavailable)?;
    }
    tokio::task::spawn_blocking(move || process.verify())
        .await
        .map_err(|_| Error::Unavailable)??;
    let focus = action == WindowAction::Focus;
    let request = if focus {
        NiriAction::FocusWindow { id: key.id }
    } else {
        NiriAction::CloseWindow { id: Some(key.id) }
    };
    // An acknowledgement may be lost after delivery. Never resend a close.
    let acknowledged = client.action(request).await.is_ok();
    for attempt in 0..4 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let after = client.windows().await.map_err(|_| Error::Unconfirmed)?;
        match target_in(&after, key)? {
            None if !focus => return Ok(WindowResult::Closed),
            None => return Err(Error::Changed),
            Some(window) if focus && window.is_focused => return Ok(WindowResult::Focused),
            _ => {}
        }
    }
    if acknowledged && !focus {
        Ok(WindowResult::Pending)
    } else {
        Err(Error::Unconfirmed)
    }
}
