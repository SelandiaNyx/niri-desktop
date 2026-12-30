//! One wallpaper request at a time across the gallery, importer and playlist.
//! Only an acknowledged choice updates the badge. Never replay after a timeout
//! or persist the Studio window's old snapshot over the Shell's new selection.

use super::WallpaperDomainShared;
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, protocol::WallpaperIntent, UiLocale, WallpaperResult};
use std::{cell::Cell,rc::Rc};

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
        WallpaperResult::Independent => tr(
            loc, "分屏壁纸已暂停轮换。恢复统一壁纸后可继续。",
            "Rotation is paused. Use one wallpaper across displays to resume.",
        ),
        WallpaperResult::Unsaved => tr(
            loc, "壁纸已切换，但未能保存。请重新载入设置。",
            "Wallpaper changed but could not be saved. Reload settings.",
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
    let intent = match call {
        DaemonRequest::WallpaperSet { path } => WallpaperIntent::Choose { path },
        DaemonRequest::WallpaperCycle => WallpaperIntent::Next,
        _ => return,
    };
    let button = button.downgrade();
    let status = status.map(|label| label.downgrade());
    let selected = shared.selected_key.borrow().clone();
    let latest = Rc::downgrade(&shared.selected_key);
    let toast = coord.clone();
    let generation = coord.generation();
    shared.choose(intent, Box::new(move |result| {
        drop(pending);
        if toast.generation() != generation || button.upgrade().is_none() {
            return;
        }
        let msg = label(result,loc);
        if latest.upgrade().is_some_and(|key| *key.borrow() == selected)
            && let Some(label) = status.and_then(|weak|weak.upgrade()) {
            label.set_text(msg);
        }
        toast.toast(msg);
    }));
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
            Independent,
            Unsaved,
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
