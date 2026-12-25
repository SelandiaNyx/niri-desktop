//! Async click handlers for Sync Theme Accent and Apply Lighting on ENE MS-ARGB controllers.
//!
//! What this file owns:
//! - Wiring `sync_theme_btn` and `apply_ene_btn` with `glib::WeakRef` and `WeakSegmentedControl`
//!   handles so mutual button cycles (`sync_theme_btn <-> apply_ene_btn`) and strong widget
//!   captures inside async `spawn_scoped` completions cannot occur.
//! - Re-checking `read_only_mode` and `ene_access` before spawning and upon completion.
//!
//! What this file does NOT own:
//! - Widget layout (`controls.rs`), pure sanitization/copy formatting (`copy_and_math.rs`), or
//!   blocking hidraw I/O (`rgb_helpers.rs`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, RgbError};

use crate::domains::DomainCoordinator;
use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, apply_ene_argb_blocking, apply_ene_theme_sync_blocking,
};
use crate::runtime::StudioRuntime;

use super::EneSharedState;
use super::controls::EneBuiltControls;
use super::copy_and_math::{
    ENE_HEX_MAX_CHARS, brightness_scale_opacity, effective_sync_mode, format_apply_success_copy,
    format_sanitized_rgb_error, format_sync_success_copy, is_ene_writable,
    sanitize_ene_display_text,
};

/// Wire both ENE MS-ARGB action buttons using exclusively weak widget references inside callbacks.
pub(super) fn wire_ene_action_buttons(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &EneSharedState,
    built: &EneBuiltControls,
    ene_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) {
    wire_sync_theme_button(runtime, coord, state, built, ene_dev_path, ene_access, loc);
    wire_apply_lighting_button(runtime, coord, state, built, ene_dev_path, ene_access, loc);
}

fn wire_sync_theme_button(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &EneSharedState,
    built: &EneBuiltControls,
    ene_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let path_ref = Rc::clone(ene_dev_path);
    let m_state = Rc::clone(&state.mode);
    let br_state = Rc::clone(&state.brightness);
    let c_state = Rc::clone(&state.color);
    let src_state = Rc::clone(&state.color_src);
    // Downgrade segmented controls so the click/async closures never hold strong refs to widgets.
    let src_seg_w = built.src_seg.downgrade();
    let mode_seg_w = built.mode_seg.downgrade();
    let swatch_w = built.swatch.downgrade();
    let hex_w = built.hex_lbl.downgrade();
    let br_scale_w = built.bright_scale.downgrade();
    let fb_w = built.feedback.downgrade();
    let apply_w = built.apply_ene_btn.downgrade();
    let ene_acc_c = Rc::clone(ene_access);

    built.sync_theme_btn.connect_clicked(move |btn| {
        if !is_ene_writable(rt.read_only_mode, ene_acc_c.get()) {
            return;
        }
        let effective_mode = effective_sync_mode(m_state.get());
        let brightness = br_state.get().min(100);
        let cached_path = path_ref.borrow().clone();

        btn.set_sensitive(false);
        if let Some(ab) = apply_w.upgrade() {
            ab.set_sensitive(false);
        }
        if let Some(fb) = fb_w.upgrade() {
            fb.set_text(tr(
                loc,
                "正在同步当前 NiriDesk 主题强调色至主板 ARGB…",
                "Syncing active NiriDesk theme accent to motherboard ARGB…",
            ));
        }

        let btn_done_w = btn.downgrade();
        let apply_done_w = apply_w.clone();
        let fb_done_w = fb_w.clone();
        let coord_done = coord_c.clone();
        let c_done = Rc::clone(&c_state);
        let src_done = Rc::clone(&src_state);
        let m_done = Rc::clone(&m_state);
        let src_seg_done = src_seg_w.clone();
        let mode_seg_done = mode_seg_w.clone();
        let swatch_done_w = swatch_w.clone();
        let hex_done_w = hex_w.clone();
        let br_scale_done_w = br_scale_w.clone();
        let ene_acc_done = Rc::clone(&ene_acc_c);
        let ro_done = rt.read_only_mode;

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    apply_ene_theme_sync_blocking(cached_path, effective_mode, brightness)
                })
                .await
                .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| {
                let writable = is_ene_writable(ro_done, ene_acc_done.get());
                if let Some(b) = btn_done_w.upgrade() {
                    b.set_sensitive(writable);
                }
                if let Some(ab) = apply_done_w.upgrade() {
                    ab.set_sensitive(writable);
                }
                match res {
                    Ok((theme_colors, plan)) => {
                        let safe_hex =
                            sanitize_ene_display_text(&theme_colors.accent_hex, ENE_HEX_MAX_CHARS);
                        c_done.set(theme_colors.accent);
                        src_done.set(ArgbColorSource::ThemeAccent);
                        m_done.set(plan.mode);
                        src_seg_done.set_active(ArgbColorSource::ThemeAccent);
                        mode_seg_done.set_active(plan.mode);
                        if let Some(sc) = br_scale_done_w.upgrade() {
                            sc.set_opacity(brightness_scale_opacity(plan.mode));
                        }
                        if let Some(hl) = hex_done_w.upgrade() {
                            hl.set_text(&safe_hex);
                        }
                        if let Some(sw) = swatch_done_w.upgrade() {
                            sw.queue_draw();
                        }
                        let msg =
                            format_sync_success_copy(&safe_hex, plan.mode, plan.brightness, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = format_sanitized_rgb_error(&err, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}

fn wire_apply_lighting_button(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &EneSharedState,
    built: &EneBuiltControls,
    ene_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let path_ref = Rc::clone(ene_dev_path);
    let m_state = Rc::clone(&state.mode);
    let br_state = Rc::clone(&state.brightness);
    let c_state = Rc::clone(&state.color);
    let fb_w = built.feedback.downgrade();
    let sync_w = built.sync_theme_btn.downgrade();
    let ene_acc_c = Rc::clone(ene_access);

    built.apply_ene_btn.connect_clicked(move |btn| {
        if !is_ene_writable(rt.read_only_mode, ene_acc_c.get()) {
            return;
        }
        let mode = m_state.get();
        let color = c_state.get();
        let brightness = br_state.get().min(100);
        let cached_path = path_ref.borrow().clone();

        btn.set_sensitive(false);
        if let Some(sb) = sync_w.upgrade() {
            sb.set_sensitive(false);
        }
        if let Some(fb) = fb_w.upgrade() {
            fb.set_text(tr(
                loc,
                "正在应用主板 ARGB 灯效参数…",
                "Applying motherboard ARGB lighting…",
            ));
        }

        let btn_done_w = btn.downgrade();
        let sync_done_w = sync_w.clone();
        let fb_done_w = fb_w.clone();
        let coord_done = coord_c.clone();
        let ene_acc_done = Rc::clone(&ene_acc_c);
        let ro_done = rt.read_only_mode;

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    apply_ene_argb_blocking(cached_path, mode, color, brightness)
                })
                .await
                .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| {
                let writable = is_ene_writable(ro_done, ene_acc_done.get());
                if let Some(b) = btn_done_w.upgrade() {
                    b.set_sensitive(writable);
                }
                if let Some(sb) = sync_done_w.upgrade() {
                    sb.set_sensitive(writable);
                }
                match res {
                    Ok(plan) => {
                        let hex = plan.requested_color.to_hex();
                        let msg = format_apply_success_copy(plan.mode, &hex, plan.brightness, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = format_sanitized_rgb_error(&err, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}
