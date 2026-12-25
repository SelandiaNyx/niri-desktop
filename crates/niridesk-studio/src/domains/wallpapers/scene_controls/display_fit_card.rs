//! Card `"wallpapers-display-fit"` — Global `WallpaperFitMode`, focal alignment, zoom, reset
//! center, and blurred ambient letterbox fill switch.
//!
//! - **What this file owns**: Building and debounced-persisting global wallpaper fit settings.
//! - **Explicitly does NOT touch**: Dynamic scene `project.json` properties or per-output policies.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::WallpaperFitMode;

use super::helpers::format_signed_percent;
use crate::domains::wallpapers::{
    WallpaperDomainShared, build_fit_slider_card, fit_mode_label, fit_mode_tooltip,
    resolve_primary_output_info,
};
use crate::domains::{
    build_group_label, build_list, build_list_row, build_section_card, build_segmented,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) const ALIGN_PCT_MIN: f64 = -100.0;
pub(super) const ALIGN_PCT_MAX: f64 = 100.0;
pub(super) const ZOOM_PCT_MIN: f64 = 50.0;
pub(super) const ZOOM_PCT_MAX: f64 = 250.0;

/// Rounds and clamps a horizontal/vertical alignment slider percent into `-100..=100`,
/// falling back to `0` for non-finite (`NaN`/`±Inf`) inputs.
pub(super) fn clamp_align_percent(raw: f64) -> i32 {
    if raw.is_finite() {
        raw.round().clamp(ALIGN_PCT_MIN, ALIGN_PCT_MAX) as i32
    } else {
        0
    }
}

/// Rounds and clamps a zoom slider percent into `50..=250`, falling back to `100` for
/// non-finite (`NaN`/`±Inf`) inputs.
pub(super) fn clamp_zoom_percent(raw: f64) -> i32 {
    if raw.is_finite() {
        raw.round().clamp(ZOOM_PCT_MIN, ZOOM_PCT_MAX) as i32
    } else {
        100
    }
}

/// Takes any pending value from `slot` without holding the `RefCell` borrow across drop/removal.
pub(super) fn take_slot<T>(slot: &RefCell<Option<T>>) -> Option<T> {
    slot.try_borrow_mut()
        .ok()
        .and_then(|mut pending| pending.take())
}

/// Idempotently removes a tracked `glib::SourceId` from `slot` after releasing the borrow.
pub(super) fn clear_timer_slot(slot: &RefCell<Option<glib::SourceId>>) {
    if let Some(id) = take_slot(slot) {
        id.remove();
    }
}

pub(in crate::domains::wallpapers) fn build_display_fit_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let primary_out_info =
        resolve_primary_output_info(&initial.niri_outputs, initial.primary_output_name.as_deref());

    let (fit_card, fit_actions, fit_body) = build_section_card(
        tr(loc, "画面适配与分辨率调节", "Display Fit & Resolution Adaptation"),
        Some(tr(
            loc,
            "针对不同显示器分辨率与横竖屏比例自动适配壁纸，避免裁切或显示不全；所有调节实时生效。",
            "Adapt wallpapers cleanly to any display resolution or orientation without cropping; all adjustments apply live.",
        )),
    );

    let out_badge_txt = match primary_out_info {
        Some((_, w, h, scale)) => match loc {
            UiLocale::ZhCn => format!("当前屏幕 {w}x{h} · {scale:.2}×"),
            UiLocale::EnUs => format!("Display {w}x{h} · {scale:.2}×"),
        },
        None => tr(loc, "自适应当前屏幕", "Adaptive Display").to_string(),
    };
    let out_res_badge = gtk4::Label::new(Some(&out_badge_txt));
    out_res_badge.add_css_class("nd-badge");
    out_res_badge.add_css_class("nd-tabular");
    fit_actions.append(&out_res_badge);

    let reset_fit_btn = gtk4::Button::with_label(tr(loc, "重置居中", "Reset Center"));
    reset_fit_btn.add_css_class("nd-pill-btn");
    set_pointer(&reset_fit_btn);
    fit_actions.append(&reset_fit_btn);

    let init_disp = initial.wallpaper_state.display.clone();
    let init_mode = init_disp.fit_mode();

    // Debounced live display-prefs persister (defined before segmented controls)
    let display_sync_seq = Rc::new(Cell::new(0_u64));
    let display_sync_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&display_sync_timer);
        fit_card.connect_destroy(move |_| {
            clear_timer_slot(&timer_destroy);
        });
    }
    let persist_display_and_sync: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let seq_ref = Rc::clone(&display_sync_seq);
        let timer_ref = Rc::clone(&display_sync_timer);
        let card_weak = fit_card.downgrade();

        Rc::new(move |debounce_ms: u64| {
            clear_timer_slot(&timer_ref);
            if rt.read_only_mode {
                sh.notify_display_fit_changed();
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let st_c = Rc::clone(&sh.wp_state);
                let sh_c = sh.clone();
                move || {
                    sh_c.notify_display_fit_changed();
                    let (disp, wp_props) = {
                        let g = st_c.borrow();
                        (
                            g.display.clone(),
                            g.extra.get("wallpaper_properties").cloned(),
                        )
                    };
                    let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        {
                            let mut guard = ctrl.lock().await;
                            guard.state_mut().display = disp;
                            if let Some(props) = wp_props {
                                guard
                                    .state_mut()
                                    .extra
                                    .insert("wallpaper_properties".to_string(), props);
                            }
                            if let Err(err) = guard.save_state() {
                                tracing::warn!(%err, "failed saving wallpaper display fit state");
                            }
                        }
                        if let Err(err) = tokio::time::timeout(
                            Duration::from_millis(800),
                            IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                        )
                        .await
                        .map_err(|_| "timeout".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        {
                            tracing::debug!(%err, "WallpaperReloadDisplay IPC after fit change failed");
                        }
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                let timer_done = Rc::clone(&timer_ref);
                let card_check = card_weak.clone();
                let src =
                    glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                        // Clear the slot BEFORE running dispatch so destroy/reschedule cannot
                        // double-remove this already-firing one-shot SourceId.
                        let _ = take_slot(&timer_done);
                        if seq_check.get() == seq && card_check.upgrade().is_some() {
                            dispatch();
                        }
                    });
                if let Ok(mut pending) = timer_ref.try_borrow_mut() {
                    *pending = Some(src);
                }
            }
        })
    };

    // Borderless `.nd-list` for Default Fit Mode + Blurred Ambient Fill
    let fit_list = build_list();
    let mode_list_row = build_list_row(
        None,
        tr(loc, "默认适配模式", "Default Fit Mode"),
        Some(fit_mode_tooltip(init_mode, loc)),
        false,
    );
    let mode_desc_lbl = mode_list_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));
    let mode_opts: Vec<(WallpaperFitMode, &str, Option<&str>)> = WallpaperFitMode::ALL
        .iter()
        .map(|&m| (m, fit_mode_label(m, loc), Some(fit_mode_tooltip(m, loc))))
        .collect();
    let mode_seg = {
        let st_ref = Rc::clone(&shared.wp_state);
        let desc_lbl_w = mode_desc_lbl.downgrade();
        let sync_fn = Rc::clone(&persist_display_and_sync);
        build_segmented(&mode_opts, init_mode, move |target_mode| {
            st_ref.borrow_mut().display.mode = target_mode.as_str().to_string();
            let tip = fit_mode_tooltip(target_mode, loc);
            if let Some(desc_lbl) = desc_lbl_w.upgrade() {
                desc_lbl.set_text(tip);
                desc_lbl.set_tooltip_text(Some(tip));
            }
            sync_fn(0);
        })
    };
    mode_list_row.trailing.append(&mode_seg.container);
    fit_list.append(&mode_list_row.root);

    let blur_list_row = build_list_row(
        None,
        tr(
            loc,
            "留白区域模糊背景填充（静态壁纸）",
            "Blurred Ambient Fill for Letterbox Bars (Static)",
        ),
        Some(tr(
            loc,
            "当竖屏或非宽屏图片使用“完整显示 / 原始居中”时，用柔和 GPU 模糊延伸画面替代纯黑边。",
            "Fill exposed margins on portrait or non-16:9 images with a soft GPU-blurred backdrop instead of solid dark bars.",
        )),
        false,
    );
    let blur_switch = gtk4::Switch::builder()
        .active(init_disp.blur_backdrop)
        .valign(gtk4::Align::Center)
        .build();
    blur_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        blur_list_row.title.upcast_ref(),
    ])]);
    blur_switch.set_tooltip_text(Some(tr(
        loc,
        "在非全屏比例壁纸两侧填充模糊背景替代纯黑边",
        "Fill non-16:9 margins with soft GPU-blurred backdrop instead of black bars",
    )));
    set_pointer(&blur_switch);
    blur_list_row.trailing.append(&blur_switch);
    fit_list.append(&blur_list_row.root);
    fit_body.append(&fit_list);

    fit_body.append(&build_group_label(tr(
        loc,
        "全局位置与缩放",
        "Global Position & Zoom",
    )));

    let sliders_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_ax_pct = clamp_align_percent(init_disp.clamped_align_x() * 100.0);
    let (ax_card, ax_scale, ax_val_lbl) = build_fit_slider_card(
        tr(loc, "水平位置（左 / 中 / 右）", "Horizontal Position"),
        ALIGN_PCT_MIN,
        ALIGN_PCT_MAX,
        1.0,
        f64::from(init_ax_pct),
        format_signed_percent(init_ax_pct),
    );
    ax_scale.add_mark(0.0, gtk4::PositionType::Bottom, Some("0%"));

    let init_ay_pct = clamp_align_percent(init_disp.clamped_align_y() * 100.0);
    let (ay_card, ay_scale, ay_val_lbl) = build_fit_slider_card(
        tr(loc, "垂直位置（上 / 中 / 下）", "Vertical Position"),
        ALIGN_PCT_MIN,
        ALIGN_PCT_MAX,
        1.0,
        f64::from(init_ay_pct),
        format_signed_percent(init_ay_pct),
    );
    ay_scale.add_mark(0.0, gtk4::PositionType::Bottom, Some("0%"));

    let init_zm_pct = clamp_zoom_percent(init_disp.clamped_zoom() * 100.0);
    let (zm_card, zm_scale, zm_val_lbl) = build_fit_slider_card(
        tr(loc, "画面缩放比例", "Zoom Scale"),
        ZOOM_PCT_MIN,
        ZOOM_PCT_MAX,
        5.0,
        f64::from(init_zm_pct),
        format!("{init_zm_pct}%"),
    );
    zm_scale.add_mark(100.0, gtk4::PositionType::Bottom, Some("100%"));

    sliders_grid.attach(&ax_card, 0, 0, 1, 1);
    sliders_grid.attach(&ay_card, 1, 0, 1, 1);
    sliders_grid.attach(&zm_card, 2, 0, 1, 1);
    fit_body.append(&sliders_grid);

    let suppress_slider_sync = Rc::new(Cell::new(false));
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl_w = ax_val_lbl.downgrade();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ax_scale.connect_value_changed(move |sc| {
            let pct = clamp_align_percent(sc.value());
            if let Some(lbl) = lbl_w.upgrade() {
                lbl.set_text(&format_signed_percent(pct));
            }
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_x = f64::from(pct) / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl_w = ay_val_lbl.downgrade();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ay_scale.connect_value_changed(move |sc| {
            let pct = clamp_align_percent(sc.value());
            if let Some(lbl) = lbl_w.upgrade() {
                lbl.set_text(&format_signed_percent(pct));
            }
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_y = f64::from(pct) / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl_w = zm_val_lbl.downgrade();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        zm_scale.connect_value_changed(move |sc| {
            let pct = clamp_zoom_percent(sc.value());
            if let Some(lbl) = lbl_w.upgrade() {
                lbl.set_text(&format!("{pct}%"));
            }
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.zoom = f64::from(pct) / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        blur_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().display.blur_backdrop = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sup = Rc::clone(&suppress_slider_sync);
        let ax_s = ax_scale.downgrade();
        let ay_s = ay_scale.downgrade();
        let zm_s = zm_scale.downgrade();
        let ax_l = ax_val_lbl.downgrade();
        let ay_l = ay_val_lbl.downgrade();
        let zm_l = zm_val_lbl.downgrade();
        let sync_fn = Rc::clone(&persist_display_and_sync);
        reset_fit_btn.connect_clicked(move |_| {
            sup.set(true);
            if let Some(s) = ax_s.upgrade() {
                s.set_value(0.0);
            }
            if let Some(s) = ay_s.upgrade() {
                s.set_value(0.0);
            }
            if let Some(s) = zm_s.upgrade() {
                s.set_value(100.0);
            }
            if let Some(l) = ax_l.upgrade() {
                l.set_text("0%");
            }
            if let Some(l) = ay_l.upgrade() {
                l.set_text("0%");
            }
            if let Some(l) = zm_l.upgrade() {
                l.set_text("100%");
            }
            sup.set(false);
            {
                let mut g = st_ref.borrow_mut();
                g.display.align_x = 0.0;
                g.display.align_y = 0.0;
                g.display.zoom = 1.0;
            }
            sync_fn(0);
        });
    }

    fit_card
}
