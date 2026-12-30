//! One wallpaper request at a time across the gallery, importer and playlist.
//! Only an acknowledged choice updates the badge. Never replay after a timeout
//! or persist the Studio window's old snapshot over the Shell's new selection.

use super::WallpaperDomainShared;
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale, WallpaperResult};
use niridesk_sys::{WallpaperBackendController, WallpaperSelectionEntry, WallpaperStateFile};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

/// Remains on GTK. A window rebuild drops the pending callback, releasing
/// the latch even if no valid widget remains to receive the result.
pub(super) struct Pending(Rc<Cell<bool>>);
impl Drop for Pending {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

pub(super) fn begin(
    shared: &WallpaperDomainShared,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Option<Pending> {
    if shared.selecting.replace(true) {
        coord.toast(tr(
            loc,
            "正在切换壁纸，请稍候。",
            "A wallpaper change is in progress.",
        ));
        None
    } else {
        Some(Pending(Rc::clone(&shared.selecting)))
    }
}

pub(super) async fn request(sock: &Path, call: DaemonRequest) -> WallpaperResult {
    // Use the client's five-second total limit. Shell's deferred reply can
    // take up to four seconds even on a fully functioning desktop.
    match IpcClient::send_oneshot(sock, call.clone()).await {
        Ok(reply) => WallpaperResult::classify(&call, &reply),
        Err(_) => WallpaperResult::Unconfirmed,
    }
}

pub(super) struct Receipt {
    pub result: WallpaperResult,
    choice: Option<WallpaperSelectionEntry>,
    requested: Option<String>,
}

pub(super) async fn submit(
    sock: PathBuf,
    ctrl: Arc<tokio::sync::Mutex<WallpaperBackendController>>,
    call: DaemonRequest,
) -> Receipt {
    let requested = match &call {
        DaemonRequest::WallpaperSet { path } => Some(path.clone()),
        _ => None,
    };
    let result = request(&sock, call).await;
    let choice = if result == WallpaperResult::Accepted {
        // Read back the actual saved mode and fallback. A Workshop scene may
        // have resolved to a still preview. Never guess its playback mode.
        let current = tokio::task::spawn_blocking(|| {
            WallpaperStateFile::load_from(&WallpaperStateFile::default_path())
                .ok()
                .and_then(|s| s.selection)
        })
        .await
        .ok()
        .flatten();
        if let Some(entry) = current.as_ref() {
            ctrl.lock().await.state_mut().selection = Some(entry.clone());
        }
        current
    } else {
        None
    };
    Receipt {
        result,
        choice,
        requested,
    }
}

impl Receipt {
    pub(super) fn publish(self, shared: &WallpaperDomainShared) {
        if self.result != WallpaperResult::Accepted {
            return;
        }
        let key = self
            .choice
            .as_ref()
            .map(|entry| entry.path.clone())
            .or(self.requested);
        let canonical = key.map(|path| {
            let items = shared.library_items.borrow();
            items
                .iter()
                .find(|item| item.canonical_key == path || item.media_path == Path::new(&path))
                .map(|item| item.canonical_key.clone())
                .unwrap_or(path)
        });
        *shared.active_applied_key.borrow_mut() = canonical;
        if self.choice.is_some() {
            shared.wp_state.borrow_mut().selection = self.choice;
        }
        shared.trigger_gallery_refresh();
        shared.trigger_outputs_refresh();
    }
}

pub(super) fn label(result: WallpaperResult, loc: UiLocale) -> &'static str {
    match result {
        WallpaperResult::Accepted => {
            tr(loc, "桌面已接收壁纸选择。", "Wallpaper selection accepted.")
        }
        WallpaperResult::DisplayAccepted => {
            tr(loc, "桌面已接收显示设置。", "Wallpaper settings accepted.")
        }
        WallpaperResult::Blocked => tr(
            loc,
            "其他服务可能仍在使用背景。请先停止播放，再重试。",
            "Another service may be managing the background. Stop playback and try again.",
        ),
        WallpaperResult::Empty => tr(
            loc,
            "暂无可轮换的壁纸。",
            "No wallpapers available for rotation.",
        ),
        WallpaperResult::Failed => tr(
            loc,
            "无法载入所选壁纸。",
            "Could not load the selected wallpaper.",
        ),
        WallpaperResult::Preferences => tr(
            loc,
            "无法安全读取壁纸偏好。",
            "Could not read wallpaper preferences safely.",
        ),
        WallpaperResult::Unconfirmed => tr(
            loc,
            "无法确认桌面是否已更新。请检查当前背景。",
            "Could not confirm the change. Check the current background.",
        ),
    }
}

pub(super) fn choose(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    button: &gtk4::Button,
    status: Option<&gtk4::Label>,
    call: DaemonRequest,
    loc: UiLocale,
) {
    if rt.read_only_mode {
        return;
    }
    let Some(pending) = begin(shared, coord, loc) else {
        return;
    };
    button.set_sensitive(false);
    let button = button.downgrade();
    let status = status.map(|label| label.downgrade());
    let selected = shared.selected_key.borrow().clone();
    let done = shared.clone();
    let toast = coord.clone();
    coord.spawn_scoped(
        rt,
        submit(rt.socket_path.clone(), Arc::clone(&rt.wallpaper_ctrl), call),
        move |receipt| {
            drop(pending);
            if let Some(button) = button.upgrade() {
                button.set_sensitive(true);
            }
            let msg = label(receipt.result, loc);
            receipt.publish(&done);
            // A user can inspect another tile while the original selection is in flight.
            if *done.selected_key.borrow() == selected
                && let Some(label) = status.and_then(|s| s.upgrade())
            {
                label.set_text(msg);
            }
            toast.toast(msg);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn results_are_localized_and_unconfirmed_is_not_success() {
        use WallpaperResult::*;
        for result in [
            Accepted,
            DisplayAccepted,
            Blocked,
            Empty,
            Failed,
            Preferences,
            Unconfirmed,
        ] {
            let zh = label(result, UiLocale::ZhCn);
            let en = label(result, UiLocale::EnUs);
            assert!(niridesk_design::contains_cjk(zh));
            assert!(!niridesk_design::contains_cjk(en));
            if !matches!(result, Accepted | DisplayAccepted) {
                assert!(!zh.contains("已接收") && !en.contains("accepted"));
            }
        }
    }
    #[test]
    fn abandoned_callbacks_release_the_window_latch() {
        let state = Rc::new(Cell::new(true));
        let guard = Pending(state.clone());
        let callback = move || drop(guard);
        assert!(state.get());
        drop(callback);
        assert!(!state.get());
    }
}
