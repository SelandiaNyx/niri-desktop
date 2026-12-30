//! Off-thread output-folder launch and screenshot signal handlers for Domain 4 card
//! `"capture-center"`.
//!
//! - **Owns**: [`wire_open_folder_and_screenshots`] handling `open_cap_dir_btn`,
//!   `btn_shot_region`, `btn_pick_window`, `btn_shot_win`, and `btn_shot_screen`.
//! - **Does NOT own**: Hardware video recording (`recorder.rs`) or error sanitization rules
//!   (`sanitize.rs`).
//! - **Lifecycle safety**: Runs filesystem existence checks off the GTK main thread via
//!   `spawn_blocking`, guards async URI launch error toasts by coordinator generation and mapped
//!   `toast_overlay`, and downgrades all captured GTK widget handles via `glib::WeakRef`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CaptureError, NiriClient, ScreenshotTarget,
    capture::{PickWindowError, capture_picked_window},
    capture_region_screenshot, trigger_niri_screenshot,
};

use super::super::resolve_existing_folder_target;
use super::super::ui_layout::CaptureRecordWidgets;
use super::sanitize::{
    format_compositor_screenshot_error, format_open_folder_error_toast,
    format_region_capture_error, sanitize_path_display,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Wire output-folder launch and region/window/screen screenshot actions.
pub(super) fn wire_open_folder_and_screenshots(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    last_capture_dir: &Rc<RefCell<PathBuf>>,
    loc: UiLocale,
) {
    wire_open_folder(w, runtime, coord, last_capture_dir, loc);
    for (button, action) in [
        (&w.btn_shot_region, Shot::Region),
        (&w.btn_pick_window, Shot::PickWindow),
        (
            &w.btn_shot_win,
            Shot::Direct(ScreenshotTarget::FocusedWindow),
        ),
        (
            &w.btn_shot_screen,
            Shot::Direct(ScreenshotTarget::FocusedScreen),
        ),
    ] {
        let rt = runtime.clone();
        let buttons = w.shot_list.downgrade();
        let status = w.cap_status_lbl.downgrade();
        let annotate = w.annotate_switch.downgrade();
        let dir = Rc::clone(last_capture_dir);
        let coord = coord.clone();
        button.connect_clicked(move |button| {
            if rt.read_only_mode || rt.gallery || !button.is_mapped() || !button.is_sensitive() {
                return;
            }
            let Some(group) = buttons.upgrade() else {
                return;
            };
            // Only one screenshot or picker may own this card. A second
            // invocation could replace a running selection grab in Niri.
            group.set_sensitive(false);
            if matches!(action, Shot::PickWindow)
                && let Some(label) = status.upgrade()
            {
                set_message(
                    &label,
                    tr(
                        loc,
                        "单击其他窗口，按退出键取消。",
                        "Click another window. Press Escape to cancel.",
                    ),
                );
            }
            let edit = annotate.upgrade().is_some_and(|sw| sw.is_active());
            let group = buttons.clone();
            let status = status.clone();
            let dir = Rc::clone(&dir);
            let done = coord.clone();
            coord.spawn_scoped(
                &rt,
                run_shot(action, rt.niri.clone(), edit, loc),
                move |result| {
                    let Some(group) = group.upgrade() else {
                        return;
                    };
                    group.set_sensitive(true);
                    let Some(label) = status.upgrade() else {
                        return;
                    };
                    let message = match result {
                        ShotResult::Saved(path, note) => {
                            if let Some(parent) = path.parent() {
                                *dir.borrow_mut() = parent.to_path_buf();
                            }
                            let safe_path = sanitize_path_display(&path.display().to_string());
                            label.add_css_class("nd-user-content");
                            label.set_text(&safe_path);
                            label.set_tooltip_text(Some(&safe_path));
                            note.map(str::to_owned)
                        }
                        ShotResult::Status(msg) => {
                            set_message(&label, msg);
                            None
                        }
                        ShotResult::Error(msg) => {
                            set_message(&label, &msg);
                            Some(msg)
                        }
                    };
                    if let Some(msg) = message
                        && group.is_mapped()
                    {
                        done.toast(&msg);
                    }
                },
            );
        });
    }
}

fn wire_open_folder(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    last_capture_dir: &Rc<RefCell<PathBuf>>,
    loc: UiLocale,
) {
    let rt_open = runtime.clone();
    let dir_ref = Rc::clone(last_capture_dir);
    let coord_open = coord.clone();
    w.open_cap_dir_btn.connect_clicked(move |_| {
        let candidate = dir_ref.borrow().clone();
        let coord_done = coord_open.clone();
        coord_open.spawn_scoped(
            &rt_open,
            async move {
                tokio::task::spawn_blocking(move || {
                    let candidate = if candidate.as_os_str().is_empty() {
                        niridesk_sys::default_recordings_dir()
                    } else {
                        candidate
                    };
                    let home = niridesk_sys::fs_safe::resolve_home_dir_trusted().ok();
                    resolve_existing_folder_target(&candidate, home.as_deref())
                })
                .await
                .unwrap_or_else(|_| PathBuf::from("/"))
            },
            move |target| {
                let uri = gtk4::gio::File::for_path(&target).uri();
                let coord_launch = coord_done.clone();
                let toast_w = coord_done.toast_overlay.clone();
                let expected_gen = coord_done.generation();
                gtk4::gio::AppInfo::launch_default_for_uri_async(
                    &uri,
                    gtk4::gio::AppLaunchContext::NONE,
                    gtk4::gio::Cancellable::NONE,
                    move |res| {
                        if let Err(err) = res {
                            tracing::warn!(%err, "launch_default_for_uri_async failed for capture dir");
                            if coord_launch.generation() == expected_gen
                                && toast_w.upgrade().is_some_and(|t| t.is_mapped())
                            {
                                coord_launch.toast(format_open_folder_error_toast(loc));
                            }
                        }
                    },
                );
            },
        );
    });
}

#[derive(Clone, Copy)]
enum Shot {
    Region,
    PickWindow,
    Direct(ScreenshotTarget),
}

enum ShotResult {
    Saved(PathBuf, Option<&'static str>),
    Status(&'static str),
    Error(String),
}

fn set_message(label: &gtk4::Label, message: &str) {
    label.remove_css_class("nd-user-content");
    label.set_text(message);
    label.set_tooltip_text(Some(message));
}

async fn run_shot(
    action: Shot,
    client: Option<NiriClient>,
    edit: bool,
    loc: UiLocale,
) -> ShotResult {
    match action {
        Shot::Region => match capture_region_screenshot(None, edit).await {
            Ok(out) => ShotResult::Saved(out.saved_path, None),
            Err(CaptureError::Cancelled) => {
                ShotResult::Status(tr(loc, "区域截图已取消。", "Region capture cancelled."))
            }
            Err(err) => ShotResult::Error(format_region_capture_error(&err, loc)),
        },
        Shot::PickWindow => match capture_picked_window().await {
            Ok(out) => {
                let note = if out.copied_image {
                    tr(
                        loc,
                        "窗口截图已复制并保存。",
                        "Window screenshot copied and saved.",
                    )
                } else {
                    tr(
                        loc,
                        "窗口截图已保存，但未能复制。",
                        "Window screenshot saved. Copy failed.",
                    )
                };
                ShotResult::Saved(out.saved_path, Some(note))
            }
            Err(PickWindowError::Cancelled) => {
                ShotResult::Status(tr(loc, "已取消窗口截图。", "Window capture cancelled."))
            }
            Err(err) => ShotResult::Error(picker_error(err, loc).to_owned()),
        },
        Shot::Direct(target) => {
            let Some(client) = client else {
                return ShotResult::Error(
                    tr(loc, "无法连接桌面。", "Cannot connect to the desktop.").to_owned(),
                );
            };
            // The native action acknowledges dispatch, not a saved image.
            match trigger_niri_screenshot(&client, target, false, None).await {
                Ok(()) => ShotResult::Status(tr(loc, "已发送截图请求。", "Screenshot requested.")),
                Err(err) => ShotResult::Error(format_compositor_screenshot_error(&err, loc)),
            }
        }
    }
}

fn picker_error(error: PickWindowError, loc: UiLocale) -> &'static str {
    match error {
        PickWindowError::Missing | PickWindowError::Unsupported => tr(
            loc,
            "缺少支持选择窗口的截图组件。",
            "A compatible window capture helper is required.",
        ),
        PickWindowError::TimedOut => tr(
            loc,
            "选择已超时。如仍在选择窗口，请按退出键。",
            "Selection timed out. Press Escape if the picker is still open.",
        ),
        PickWindowError::Unverified => tr(
            loc,
            "无法核对保存的窗口截图，请检查截图目录。",
            "Could not verify the saved image. Check the screenshots folder.",
        ),
        PickWindowError::Failed | PickWindowError::Cancelled => tr(
            loc,
            "窗口截图失败，请检查窗口是否仍可见及截图目录是否可写。",
            "Window capture failed. Check the window and the screenshots folder.",
        ),
    }
}

#[cfg(test)]
#[test]
fn picker_search_only_navigates_to_the_screenshot_card() {
    use crate::search_jump::{JumpAction, build_jump_catalog, search_jump_catalog};
    let catalog = build_jump_catalog(&[]);
    for query in [
        "选择窗口截图",
        "窗口截图",
        "截取当前窗口",
        "window screenshot",
        "choose window",
        "pick window",
    ] {
        let hits = search_jump_catalog(&catalog, query, 1);
        assert_eq!(
            hits.first().map(|hit| &hit.item.action),
            Some(&JumpAction::NavigateCard {
                tab: niridesk_ipc::StudioTab::AudioCapture,
                card_id: "capture-center",
            }),
            "{query}",
        );
    }
}
