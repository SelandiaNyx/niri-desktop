//! Card `"appearance-accessibility"` — Global Accessibility Hub synchronizing high contrast,
//! cursor size, text scale, and reduced motion across Studio, GTK3/4, Niri KDL, and `gsettings`.
//!
//! - **What this file owns**:
//!   - 4-preset quick profile switcher (`Standard`, `VisionComfort`, `HighContrastLarge`, `MotionSafe`).
//!   - High-contrast and global reduced-motion switches synchronized with `AppearanceSyncHooks`.
//!   - Cursor size (`24/32/48px`) and text scale (`100/115/125/135%`) selectors.
//!   - One-click baseline restoration (`restore_accessibility_baseline`).
//! - **Does NOT own**: Color preset catalog (`themes_presets/`) or font/icon pickers (`fonts_sync/`).
//! - **Safety invariants**: All file/KDL/`gsettings` operations run off the GTK main thread via
//!   `coord.spawn_scoped(async move { tokio::task::spawn_blocking(...).await })`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    AccessibilityPreset, AccessibilityState, apply_accessibility_state, probe_accessibility_state,
    restore_accessibility_baseline,
};

use super::AppearanceSyncHooks;
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

fn set_weak_label(w: &glib::WeakRef<gtk4::Label>, text: &str) {
    if let Some(lbl) = w.upgrade() {
        lbl.set_text(text);
    }
}

fn set_weak_switch(w: &glib::WeakRef<gtk4::Switch>, active: bool) {
    if let Some(sw) = w.upgrade() {
        sw.set_active(active);
    }
}

fn set_weak_btn_sensitive(w: &glib::WeakRef<gtk4::Button>, sensitive: bool) {
    if let Some(btn) = w.upgrade() {
        btn.set_sensitive(sensitive);
    }
}

/// Strip control characters and Unicode Bidi/invisible format markers from error text.
fn sanitize_error_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = true;
    for ch in raw.chars() {
        if count >= max_chars { break; }
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                count += 1;
                last_space = true;
            }
        } else if !ch.is_control()
            && !matches!(
                ch,
                '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
                    | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
            )
        {
            out.push(ch);
            count += 1;
            last_space = false;
        }
    }
    if out.ends_with(' ') { out.pop(); }
    out
}

/// Build Domain 1 card `"appearance-accessibility"` inside Sub-tab `"layout"`.
pub(super) fn build_accessibility_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "无障碍与视觉舒适度", "Accessibility & Visual Comfort"),
        Some(tr(
            loc,
            "一键联动高对比度、大号指针、全局字号缩放与减弱动效，同步至 GTK、Niri 与门户设置。",
            "Coordinate high contrast, large cursors, text scaling, and reduced motion across GTK, Niri, and portal settings.",
        )),
    );

    let restore_btn = make_pill_button(tr(loc, "恢复基线", "Restore"), false);
    restore_btn.set_sensitive(false);
    actions.append(&restore_btn);

    let list = build_list();
    body.append(&list);

    let state = Rc::new(RefCell::new(AccessibilityState::default()));
    let updating = Rc::new(Cell::new(false));

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取无障碍设置…",
        "Reading accessibility settings…",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);

    // 1. High-Contrast & Global Reduced-Motion switches
    let hc_row = build_list_row(
        Some("accessibility-high-contrast-symbolic"),
        tr(loc, "高对比度实色模式", "High Contrast Mode"),
        Some(tr(
            loc,
            "将窗口不透明度锁定为 100% 并同步系统高对比度标志",
            "Locks surface opacity to 100% and sets the system high-contrast flag",
        )),
        false,
    );
    let hc_sw = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(!runtime.read_only_mode)
        .build();
    set_pointer(&hc_sw);
    hc_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[hc_row.title.upcast_ref()])]);
    hc_row.trailing.append(&hc_sw);
    list.append(&hc_row.root);

    let rm_row = build_list_row(
        Some("preferences-desktop-accessibility-symbolic"),
        tr(loc, "全局减弱动效", "Global Reduced Motion"),
        Some(tr(
            loc,
            "同步关闭 Studio、GTK3、GTK4 与 Niri 合成器动画",
            "Disables Studio, GTK3/4, and Niri compositor animations together",
        )),
        false,
    );
    let rm_sw = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(!runtime.read_only_mode)
        .build();
    set_pointer(&rm_sw);
    rm_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[rm_row.title.upcast_ref()])]);
    rm_row.trailing.append(&rm_sw);
    list.append(&rm_row.root);

    // Shared apply closure (runs background file/gsettings patch + syncs Studio live theme)
    let apply_state: Rc<dyn Fn(AccessibilityState)> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let hk = hooks.clone();
        let st_ref = Rc::clone(&state);
        let upd_ref = Rc::clone(&updating);
        let res_btn = restore_btn.downgrade();
        let st_lbl = status_lbl.downgrade();
        let hc_w = hc_sw.downgrade();
        let rm_w = rm_sw.downgrade();
        let ro = runtime.read_only_mode;
        Rc::new(move |desired: AccessibilityState| {
            if ro || upd_ref.get() {
                return;
            }
            {
                let mut ts = rt.theme_state.borrow_mut();
                ts.reduced_motion = desired.reduced_motion;
                ts.font_scale = (f32::from(desired.text_scale_percent) / 100.0).clamp(0.85, 1.35);
                ts.opacity_override = if desired.high_contrast {
                    Some(1.0)
                } else {
                    None
                };
            }
            hk.sync_theme_change(&rt, &cd, false);

            let niri_dir = rt
                .niri_root_config
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let d_bg = desired.clone();
            let st_end = Rc::clone(&st_ref);
            let upd_end = Rc::clone(&upd_ref);
            let res_end = res_btn.clone();
            let lbl_end = st_lbl.clone();
            let hc_end = hc_w.clone();
            let rm_end = rm_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || apply_accessibility_state(&niri_dir, &d_bg))
                        .await
                },
                move |res| match res {
                    Ok(Ok(saved)) => {
                        upd_end.set(true);
                        set_weak_switch(&hc_end, saved.high_contrast);
                        set_weak_switch(&rm_end, saved.reduced_motion);
                        set_weak_btn_sensitive(&res_end, !ro && saved.has_baseline);
                        upd_end.set(false);
                        *st_end.borrow_mut() = saved.clone();
                        set_weak_label(&lbl_end, tr(
                            loc,
                            "已同步无障碍设置至 GTK、Niri 与门户配置",
                            "Accessibility settings synced to GTK, Niri, and portal config",
                        ));
                    }
                    Ok(Err(err)) => {
                        let safe_err = sanitize_error_text(&err.to_string(), 160);
                        set_weak_label(&lbl_end, &match loc {
                            UiLocale::ZhCn => format!("同步失败：{safe_err}"),
                            UiLocale::EnUs => format!("Sync failed: {safe_err}"),
                        });
                    }
                    Err(_) => set_weak_label(&lbl_end, tr(loc, "后台任务异常中止", "Background task aborted")),
                },
            );
        })
    };

    // 2–4. Build cursor & scale segmented controls before preset selector so Quick Profiles
    // immediately mirror their target values in the UI without introducing an Rc cycle.
    let preset_row = build_list_row(
        None,
        tr(loc, "快捷方案", "Quick Profile"),
        None,
        false,
    );
    let cursor_row = build_list_row(
        None,
        tr(loc, "鼠标指针大小", "Cursor Size"),
        None,
        false,
    );
    let cursor_opts = [
        (24_u32, "24px", None),
        (32_u32, "32px", None),
        (48_u32, "48px", None),
    ];
    let cursor_seg = {
        let st_c = Rc::clone(&state);
        let apply_c = Rc::clone(&apply_state);
        build_segmented(&cursor_opts, 24_u32, move |sz| {
            let mut next = st_c.borrow().clone();
            next.cursor_size = sz;
            apply_c(next);
        })
    };
    cursor_seg.container.set_sensitive(!runtime.read_only_mode);
    cursor_row.trailing.append(&cursor_seg.container);

    let scale_row = build_list_row(
        None,
        tr(loc, "界面缩放比例", "Text Scale"),
        None,
        false,
    );
    let scale_opts = [
        (100_u16, "100%", None),
        (115_u16, "115%", None),
        (125_u16, "125%", None),
        (135_u16, "135%", None),
    ];
    let scale_seg = {
        let st_c = Rc::clone(&state);
        let apply_c = Rc::clone(&apply_state);
        build_segmented(&scale_opts, 100_u16, move |pct| {
            let mut next = st_c.borrow().clone();
            next.text_scale_percent = pct;
            apply_c(next);
        })
    };
    scale_seg.container.set_sensitive(!runtime.read_only_mode);
    scale_row.trailing.append(&scale_seg.container);

    let preset_opts = [
        (AccessibilityPreset::Standard, tr(loc, "标准", "Standard"), None),
        (
            AccessibilityPreset::VisionComfort,
            tr(loc, "舒适", "Comfort"),
            None,
        ),
        (
            AccessibilityPreset::HighContrastLarge,
            tr(loc, "高对比", "Contrast"),
            None,
        ),
        (
            AccessibilityPreset::MotionSafe,
            tr(loc, "减动效", "Motion"),
            None,
        ),
    ];
    let preset_seg = {
        let apply_c = Rc::clone(&apply_state);
        let c_seg = cursor_seg.downgrade();
        let s_seg = scale_seg.downgrade();
        let hc_w = hc_sw.downgrade();
        let rm_w = rm_sw.downgrade();
        let upd_c = Rc::clone(&updating);
        build_segmented(&preset_opts, AccessibilityPreset::Standard, move |p| {
            let st = p.to_state();
            upd_c.set(true);
            c_seg.set_active(st.cursor_size);
            s_seg.set_active(st.text_scale_percent);
            set_weak_switch(&hc_w, st.high_contrast);
            set_weak_switch(&rm_w, st.reduced_motion);
            upd_c.set(false);
            apply_c(st);
        })
    };
    preset_seg.container.set_sensitive(!runtime.read_only_mode);
    preset_row.trailing.append(&preset_seg.container);

    // Preserve exact visual row order: Quick Profile -> Cursor Size -> Text Scale.
    list.append(&preset_row.root);
    list.append(&cursor_row.root);
    list.append(&scale_row.root);

    body.append(&status_lbl);

    // Wire switch callbacks
    {
        let st_c = Rc::clone(&state);
        let upd_c = Rc::clone(&updating);
        let apply_c = Rc::clone(&apply_state);
        hc_sw.connect_state_set(move |_w, active| {
            if upd_c.get() {
                return glib::Propagation::Proceed;
            }
            let mut next = st_c.borrow().clone();
            next.high_contrast = active;
            apply_c(next);
            glib::Propagation::Proceed
        });
    }
    {
        let st_c = Rc::clone(&state);
        let upd_c = Rc::clone(&updating);
        let apply_c = Rc::clone(&apply_state);
        rm_sw.connect_state_set(move |_w, active| {
            if upd_c.get() {
                return glib::Propagation::Proceed;
            }
            let mut next = st_c.borrow().clone();
            next.reduced_motion = active;
            next.gtk_animations_disabled = active;
            next.niri_animations_disabled = active;
            apply_c(next);
            glib::Propagation::Proceed
        });
    }

    // Wire Restore Baseline button
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let hk = hooks.clone();
        let st_c = Rc::clone(&state);
        let upd_c = Rc::clone(&updating);
        let hc_w = hc_sw.downgrade();
        let rm_w = rm_sw.downgrade();
        let res_w = restore_btn.downgrade();
        let lbl_w = status_lbl.downgrade();
        let p_seg = preset_seg.downgrade();
        let c_seg = cursor_seg.downgrade();
        let s_seg = scale_seg.downgrade();
        let ro = runtime.read_only_mode;
        restore_btn.connect_clicked(move |_| {
            if ro {
                return;
            }
            let niri_dir = rt
                .niri_root_config
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let rt_d = rt.clone();
            let cd_d = cd.clone();
            let hk_d = hk.clone();
            let st_d = Rc::clone(&st_c);
            let upd_d = Rc::clone(&upd_c);
            let hc_d = hc_w.clone();
            let rm_d = rm_w.clone();
            let res_d = res_w.clone();
            let lbl_d = lbl_w.clone();
            let p_d = p_seg.clone();
            let c_d = c_seg.clone();
            let s_d = s_seg.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || restore_accessibility_baseline(&niri_dir))
                        .await
                },
                move |res| match res {
                    Ok(Ok(Some(restored))) => {
                        upd_d.set(true);
                        set_weak_switch(&hc_d, restored.high_contrast);
                        set_weak_switch(&rm_d, restored.reduced_motion);
                        c_d.set_active(restored.cursor_size);
                        s_d.set_active(restored.text_scale_percent);
                        if let Some(p) = restored.matching_preset() {
                            p_d.set_active(p);
                        }
                        set_weak_btn_sensitive(&res_d, false);
                        upd_d.set(false);
                        *st_d.borrow_mut() = restored.clone();
                        {
                            let mut ts = rt_d.theme_state.borrow_mut();
                            ts.reduced_motion = restored.reduced_motion;
                            ts.font_scale =
                                (f32::from(restored.text_scale_percent) / 100.0).clamp(0.85, 1.35);
                            ts.opacity_override = None;
                        }
                        hk_d.sync_theme_change(&rt_d, &cd_d, false);
                        set_weak_label(&lbl_d, tr(loc, "已恢复调整前的默认基线", "Restored prior baseline"));
                    }
                    Ok(Ok(None)) => {
                        set_weak_btn_sensitive(&res_d, false);
                        set_weak_label(&lbl_d, tr(loc, "未找到可恢复基线", "No saved baseline found"));
                    }
                    Ok(Err(err)) => {
                        let safe_err = sanitize_error_text(&err.to_string(), 160);
                        set_weak_label(&lbl_d, &match loc {
                            UiLocale::ZhCn => format!("恢复失败：{safe_err}"),
                            UiLocale::EnUs => format!("Restore failed: {safe_err}"),
                        });
                    }
                    Err(_) => set_weak_label(&lbl_d, tr(loc, "后台任务异常中止", "Background task aborted")),
                },
            );
        });
    }

    // Initial asynchronous probe
    {
        let niri_dir = runtime
            .niri_root_config
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let st_i = Rc::clone(&state);
        let upd_i = Rc::clone(&updating);
        let hc_i = hc_sw.downgrade();
        let rm_i = rm_sw.downgrade();
        let res_i = restore_btn.downgrade();
        let lbl_i = status_lbl.downgrade();
        let p_i = preset_seg.downgrade();
        let c_i = cursor_seg.downgrade();
        let s_i = scale_seg.downgrade();
        let ro = runtime.read_only_mode;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || probe_accessibility_state(&niri_dir)).await
            },
            move |res| {
                if let Ok(cur) = res {
                    upd_i.set(true);
                    set_weak_switch(&hc_i, cur.high_contrast);
                    set_weak_switch(&rm_i, cur.reduced_motion);
                    c_i.set_active(cur.cursor_size);
                    s_i.set_active(cur.text_scale_percent);
                    if let Some(p) = cur.matching_preset() {
                        p_i.set_active(p);
                    }
                    set_weak_btn_sensitive(&res_i, !ro && cur.has_baseline);
                    upd_i.set(false);
                    *st_i.borrow_mut() = cur;
                    set_weak_label(&lbl_i, tr(loc, "已就绪", "Ready"));
                }
            },
        );
    }

    card
}
