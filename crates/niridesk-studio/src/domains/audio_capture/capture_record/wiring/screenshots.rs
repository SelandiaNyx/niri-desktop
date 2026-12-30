//! Off-thread output-folder launch and screenshot signal handlers for Domain 4 card
//! `"capture-center"`.
//!
//! - **Owns**: [`wire_open_folder_and_screenshots`] handling `open_cap_dir_btn`,
//!   `btn_shot_region`, `btn_shot_win`, and `btn_shot_screen`.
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
    CaptureError, ScreenshotTarget, capture_region_screenshot, trigger_niri_screenshot,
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
    wire_region_screenshot(w, runtime, coord, last_capture_dir, loc);
    wire_compositor_screenshots(w, runtime, coord, loc);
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

fn wire_region_screenshot(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    last_capture_dir: &Rc<RefCell<PathBuf>>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let annotate_sw_w = w.annotate_switch.downgrade();
    let st_lbl_w = w.cap_status_lbl.downgrade();
    let dir_ref = Rc::clone(last_capture_dir);
    let coord_c = coord.clone();
    w.btn_shot_region.connect_clicked(move |_| {
        if rt.read_only_mode {
            return;
        }
        let open_annotation = annotate_sw_w
            .upgrade()
            .is_some_and(|sw| sw.is_active());
        let st_done_w = st_lbl_w.clone();
        let dir_done = Rc::clone(&dir_ref);
        let coord_done = coord_c.clone();
        coord_c.spawn_scoped(
            &rt,
            async move { capture_region_screenshot(None, open_annotation).await },
            move |res| match res {
                Ok(out) => {
                    if let Some(parent) = out.saved_path.parent() {
                        *dir_done.borrow_mut() = parent.to_path_buf();
                    }
                    if let Some(st_done) = st_done_w.upgrade() {
                        let safe_path = sanitize_path_display(&out.saved_path.display().to_string());
                        st_done.add_css_class("nd-user-content");
                        st_done.set_text(&safe_path);
                        st_done.set_tooltip_text(Some(&safe_path));
                    }
                }
                Err(CaptureError::Cancelled) => {
                    if let Some(st_done) = st_done_w.upgrade() {
                        st_done.remove_css_class("nd-user-content");
                        st_done.set_text(tr(loc, "区域截图已取消。", "Region capture cancelled."));
                        st_done.set_tooltip_text(None);
                    }
                }
                Err(err) => {
                    let msg = format_region_capture_error(&err, loc);
                    if let Some(st_done) = st_done_w.upgrade() {
                        st_done.remove_css_class("nd-user-content");
                        st_done.set_text(&msg);
                        st_done.set_tooltip_text(Some(&msg));
                    }
                    coord_done.toast(&msg);
                }
            },
        );
    });
}

fn wire_compositor_screenshots(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    for (btn, target) in [
        (&w.btn_shot_win, ScreenshotTarget::FocusedWindow),
        (&w.btn_shot_screen, ScreenshotTarget::FocusedScreen),
    ] {
        let rt = runtime.clone();
        let st_lbl_w = w.cap_status_lbl.downgrade();
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let st_done_w = st_lbl_w.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { trigger_niri_screenshot(&client, target, false, None).await },
                move |res| match res {
                    Ok(_) => {
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(tr(
                                loc,
                                "已执行合成器原生截图。",
                                "Screenshot captured.",
                            ));
                            st_done.set_tooltip_text(None);
                        }
                    }
                    Err(err) => {
                        let msg = format_compositor_screenshot_error(&err, loc);
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(&msg);
                            st_done.set_tooltip_text(Some(&msg));
                        }
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
}
