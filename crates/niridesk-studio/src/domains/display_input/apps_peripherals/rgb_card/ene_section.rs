//! Motherboard ARGB (`0cf2:7750` ENE MS-ARGB) subsection for `"hardware-rgb-peripherals"`.
//!
//! What this file owns:
//! - Building color source/swatch, mode selector, brightness slider, Sync Theme Accent, and Apply
//!   Lighting controls for ENE MS-ARGB controllers.
//! - Breaking the `sync_theme_btn <-> apply_ene_btn` mutual strong reference cycle and keeping
//!   slider/async completion callbacks weak via `glib::WeakRef`.
//!
//! What this file does NOT own: Razer mouse controls (`rgb_razer_section.rs`) or udev/rescan
//! wiring (`probe_and_udev.rs`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, HidrawDeviceInfo, RgbColor, RgbError, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, apply_ene_argb_blocking, apply_ene_theme_sync_blocking,
    format_ene_status_badge, format_rgb_error_copy, format_rgb_mode_label,
    razer_udev_permission_hint,
};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_segmented,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct EneSectionHandles {
    pub(super) ene_box: gtk4::Box,
    pub(super) ene_status_badge: gtk4::Label,
    pub(super) sync_theme_btn: gtk4::Button,
    pub(super) apply_ene_btn: gtk4::Button,
}

pub(super) fn build_ene_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    parent: &gtk4::Box,
    init_ene: Option<&HidrawDeviceInfo>,
    ene_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> EneSectionHandles {
    let ene_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ene_box.set_visible(init_ene.is_some());

    let ene_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_title = build_group_label(tr(
        loc,
        "主板 ARGB 灯效",
        "Motherboard ARGB (0cf2:7750 ENE MS-ARGB)",
    ));
    ene_title.set_hexpand(true);

    let (ene_kind, ene_txt, ene_tip) = format_ene_status_badge(init_ene, loc);
    let ene_status_badge = gtk4::Label::new(None);
    set_badge_state(&ene_status_badge, ene_kind, &ene_txt);
    ene_status_badge.set_tooltip_text(Some(&ene_tip));

    ene_hdr.append(&ene_title);
    ene_hdr.append(&ene_status_badge);
    ene_box.append(&ene_hdr);

    let ene_list = build_list();

    let init_accent = RgbColor::from(runtime.theme_state.borrow().resolved.roles.accent);
    let argb_color: Rc<Cell<RgbColor>> = Rc::new(Cell::new(init_accent));
    let argb_color_src: Rc<Cell<ArgbColorSource>> =
        Rc::new(Cell::new(ArgbColorSource::ThemeAccent));
    let argb_mode: Rc<Cell<RgbMode>> = Rc::new(Cell::new(RgbMode::Static));
    let argb_brightness: Rc<Cell<u8>> = Rc::new(Cell::new(80));

    let ene_color_row = build_list_row(
        Some("preferences-color-symbolic"),
        tr(loc, "灯光颜色来源", "Lighting Color Source"),
        None,
        false,
    );

    let argb_swatch = gtk4::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .valign(gtk4::Align::Center)
        .build();
    {
        let c_ref = Rc::clone(&argb_color);
        argb_swatch.set_draw_func(move |_, cr, w, h| {
            let c = c_ref.get();
            cr.set_source_rgb(
                f64::from(c.r) / 255.0,
                f64::from(c.g) / 255.0,
                f64::from(c.b) / 255.0,
            );
            cr.rectangle(
                1.0,
                1.0,
                (f64::from(w) - 2.0).max(2.0),
                (f64::from(h) - 2.0).max(2.0),
            );
            let _ = cr.fill();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
            cr.set_line_width(1.0);
            cr.rectangle(
                0.5,
                0.5,
                (f64::from(w) - 1.0).max(2.0),
                (f64::from(h) - 1.0).max(2.0),
            );
            let _ = cr.stroke();
        });
    }

    let argb_hex_lbl = gtk4::Label::new(Some(&init_accent.to_hex()));
    argb_hex_lbl.add_css_class("nd-badge");
    argb_hex_lbl.add_css_class("nd-tabular");

    let src_opts: [(ArgbColorSource, &str, Option<&str>); 3] = [
        (
            ArgbColorSource::ThemeAccent,
            tr(loc, "主题强调色", "Theme Accent"),
            None,
        ),
        (
            ArgbColorSource::ThemeSecondary,
            tr(loc, "主题辅助色", "Secondary"),
            None,
        ),
        (
            ArgbColorSource::WarmWhite,
            tr(loc, "纯净暖白", "Warm White"),
            None,
        ),
    ];
    let src_seg = {
        let src_state = Rc::clone(&argb_color_src);
        let c_state = Rc::clone(&argb_color);
        let swatch_w = argb_swatch.downgrade();
        let hex_lbl_w = argb_hex_lbl.downgrade();
        let rt_c = runtime.clone();
        build_segmented(&src_opts, ArgbColorSource::ThemeAccent, move |target_src| {
            src_state.set(target_src);
            let next_color = match target_src {
                ArgbColorSource::ThemeAccent => {
                    RgbColor::from(rt_c.theme_state.borrow().resolved.roles.accent)
                }
                ArgbColorSource::ThemeSecondary => {
                    RgbColor::from(rt_c.theme_state.borrow().resolved.roles.secondary)
                }
                ArgbColorSource::WarmWhite => RgbColor::new(0xF4, 0xF4, 0xF0),
            };
            c_state.set(next_color);
            if let Some(lbl) = hex_lbl_w.upgrade() {
                lbl.set_text(&next_color.to_hex());
            }
            if let Some(sw) = swatch_w.upgrade() {
                sw.queue_draw();
            }
        })
    };

    ene_color_row.trailing.append(&argb_swatch);
    ene_color_row.trailing.append(&argb_hex_lbl);
    ene_color_row.trailing.append(&src_seg.container);
    ene_list.append(&ene_color_row.root);

    let ene_bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    ene_bright_row.add_css_class("nd-row");
    let ene_bright_lbl = gtk4::Label::new(Some(tr(loc, "灯光亮度", "Brightness")));
    ene_bright_lbl.add_css_class("nd-row-title");
    ene_bright_lbl.set_width_chars(11);
    ene_bright_lbl.set_xalign(0.0);

    let ene_bright_adj = gtk4::Adjustment::new(80.0, 0.0, 100.0, 1.0, 10.0, 0.0);
    let ene_bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&ene_bright_adj));
    ene_bright_scale.add_css_class("nd-tactile-slider");
    ene_bright_scale.set_draw_value(false);
    ene_bright_scale.set_hexpand(true);
    ene_bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主板 ARGB 灯光亮度",
        "Motherboard ARGB Brightness",
    ))]);
    ene_bright_scale.set_tooltip_text(Some(tr(
        loc,
        "调节主板 ARGB 灯光输出亮度 (0%–100%)",
        "Adjust motherboard ARGB LED brightness (0%–100%)",
    )));
    set_pointer(&ene_bright_scale);

    let ene_bright_ro = gtk4::Label::new(Some("80%"));
    ene_bright_ro.add_css_class("nd-metric-sm");
    ene_bright_ro.add_css_class("nd-tabular");
    ene_bright_ro.set_width_chars(5);
    ene_bright_ro.set_xalign(1.0);

    let ene_mode_row = build_list_row(None, tr(loc, "灯效模式", "Lighting Mode"), None, false);
    let mode_opts: [(RgbMode, &str, Option<&str>); 3] = [
        (
            RgbMode::Static,
            format_rgb_mode_label(RgbMode::Static, loc),
            None,
        ),
        (
            RgbMode::Breath,
            format_rgb_mode_label(RgbMode::Breath, loc),
            None,
        ),
        (RgbMode::Off, format_rgb_mode_label(RgbMode::Off, loc), None),
    ];
    let mode_seg = {
        let m_state = Rc::clone(&argb_mode);
        let br_scale_w = ene_bright_scale.downgrade();
        build_segmented(&mode_opts, RgbMode::Static, move |target_mode| {
            m_state.set(target_mode);
            if let Some(sc) = br_scale_w.upgrade() {
                sc.set_opacity(if target_mode == RgbMode::Off {
                    0.5
                } else {
                    1.0
                });
            }
        })
    };
    ene_mode_row.trailing.append(&mode_seg.container);
    ene_list.append(&ene_mode_row.root);

    ene_bright_row.append(&ene_bright_lbl);
    ene_bright_row.append(&ene_bright_scale);
    ene_bright_row.append(&ene_bright_ro);
    ene_list.append(&ene_bright_row);

    let ene_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ene_act_row.add_css_class("nd-row");
    let ene_feedback = gtk4::Label::new(Some(tr(
        loc,
        "仅在点击同步或应用时向硬件发送灯效指令，页面加载保持完全只读。",
        "Read-only on load; packets are sent only when you click Sync or Apply.",
    )));
    ene_feedback.add_css_class("nd-caption");
    ene_feedback.set_halign(gtk4::Align::Start);
    ene_feedback.set_hexpand(true);
    ene_feedback.set_wrap(true);
    ene_feedback.set_xalign(0.0);

    let sync_theme_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前 NiriDesk 主题强调色",
        "Sync NiriDesk Theme Accent",
    ));
    sync_theme_btn.add_css_class("nd-pill-btn");
    set_pointer(&sync_theme_btn);

    let apply_ene_btn = gtk4::Button::with_label(tr(loc, "应用灯效", "Apply Lighting"));
    apply_ene_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_ene_btn);

    let ene_writable = !runtime.read_only_mode && ene_access.get() == Some(AccessStatus::ReadWrite);
    sync_theme_btn.set_sensitive(ene_writable);
    apply_ene_btn.set_sensitive(ene_writable);
    if runtime.read_only_mode {
        sync_theme_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_ene_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if ene_access.get() != Some(AccessStatus::ReadWrite) {
        let udev_tip = razer_udev_permission_hint(loc);
        sync_theme_btn.set_tooltip_text(Some(udev_tip));
        apply_ene_btn.set_tooltip_text(Some(udev_tip));
    } else {
        sync_theme_btn.set_tooltip_text(Some(tr(
            loc,
            "读取当前 NiriDesk 主题强调色并一键写入主板 ARGB 控制器",
            "Load the active NiriDesk theme accent and apply it directly to ENE MS-ARGB",
        )));
        apply_ene_btn.set_tooltip_text(Some(tr(
            loc,
            "将所选颜色、模式与亮度写入主板 ARGB 控制器",
            "Write selected color, mode, and brightness to the motherboard ARGB controller",
        )));
    }

    ene_act_row.append(&ene_feedback);
    ene_act_row.append(&sync_theme_btn);
    ene_act_row.append(&apply_ene_btn);
    ene_list.append(&ene_act_row);
    ene_box.append(&ene_list);
    parent.append(&ene_box);

    {
        let src_state = Rc::clone(&argb_color_src);
        let c_state = Rc::clone(&argb_color);
        let swatch_weak = argb_swatch.downgrade();
        let hex_weak = argb_hex_lbl.downgrade();
        coord.on_theme_changed(move |new_cfg| {
            let next = match src_state.get() {
                ArgbColorSource::ThemeAccent => Some(RgbColor::from(new_cfg.resolved.roles.accent)),
                ArgbColorSource::ThemeSecondary => {
                    Some(RgbColor::from(new_cfg.resolved.roles.secondary))
                }
                ArgbColorSource::WarmWhite => None,
            };
            if let Some(col) = next {
                c_state.set(col);
                if let Some(lbl) = hex_weak.upgrade() {
                    lbl.set_text(&col.to_hex());
                }
                if let Some(sw) = swatch_weak.upgrade() {
                    sw.queue_draw();
                }
            }
        });
    }
    {
        let br_state = Rc::clone(&argb_brightness);
        let ro_w = ene_bright_ro.downgrade();
        ene_bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 100.0) as u8;
            br_state.set(pct);
            if let Some(ro) = ro_w.upgrade() {
                ro.set_text(&format!("{pct}%"));
            }
        });
    }

    // Wire Sync Theme Accent (weak refs break `sync_theme_btn <-> apply_ene_btn` cycle).
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let src_state = Rc::clone(&argb_color_src);
        let src_seg_c = src_seg;
        let mode_seg_c = mode_seg;
        let swatch_w = argb_swatch.downgrade();
        let hex_w = argb_hex_lbl.downgrade();
        let br_scale_w = ene_bright_scale.downgrade();
        let fb_w = ene_feedback.downgrade();
        let apply_w = apply_ene_btn.downgrade();
        let ene_acc_c = Rc::clone(ene_access);

        sync_theme_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || ene_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            let req_mode = m_state.get();
            let effective_mode = if req_mode == RgbMode::Off {
                RgbMode::Static
            } else {
                req_mode
            };
            let brightness = br_state.get();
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
            let src_seg_done = src_seg_c.clone();
            let mode_seg_done = mode_seg_c.clone();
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
                    let writable = !ro_done && ene_acc_done.get() == Some(AccessStatus::ReadWrite);
                    if let Some(b) = btn_done_w.upgrade() {
                        b.set_sensitive(writable);
                    }
                    if let Some(ab) = apply_done_w.upgrade() {
                        ab.set_sensitive(writable);
                    }
                    match res {
                        Ok((theme_colors, plan)) => {
                            c_done.set(theme_colors.accent);
                            src_done.set(ArgbColorSource::ThemeAccent);
                            m_done.set(plan.mode);
                            src_seg_done.set_active(ArgbColorSource::ThemeAccent);
                            mode_seg_done.set_active(plan.mode);
                            if let Some(sc) = br_scale_done_w.upgrade() {
                                sc.set_opacity(1.0);
                            }
                            if let Some(hl) = hex_done_w.upgrade() {
                                hl.set_text(&theme_colors.accent_hex);
                            }
                            if let Some(sw) = swatch_done_w.upgrade() {
                                sw.queue_draw();
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已同步主题强调色 {}（{}，亮度 {}%）。",
                                    theme_colors.accent_hex,
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.brightness
                                ),
                                UiLocale::EnUs => format!(
                                    "Synced NiriDesk theme accent {} ({}, {}% brightness).",
                                    theme_colors.accent_hex,
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.brightness
                                ),
                            };
                            if let Some(fb) = fb_done_w.upgrade() {
                                fb.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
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

    // Wire Apply Lighting (weak refs break `apply_ene_btn <-> sync_theme_btn` cycle).
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let fb_w = ene_feedback.downgrade();
        let sync_w = sync_theme_btn.downgrade();
        let ene_acc_c = Rc::clone(ene_access);

        apply_ene_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || ene_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            let mode = m_state.get();
            let color = c_state.get();
            let brightness = br_state.get();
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
                    let writable = !ro_done && ene_acc_done.get() == Some(AccessStatus::ReadWrite);
                    if let Some(b) = btn_done_w.upgrade() {
                        b.set_sensitive(writable);
                    }
                    if let Some(sb) = sync_done_w.upgrade() {
                        sb.set_sensitive(writable);
                    }
                    match res {
                        Ok(plan) => {
                            let msg = match (plan.mode, loc) {
                                (RgbMode::Off, UiLocale::ZhCn) => {
                                    "已关闭主板 ARGB 灯光。".to_string()
                                }
                                (RgbMode::Off, UiLocale::EnUs) => {
                                    "Motherboard ARGB lighting turned off.".to_string()
                                }
                                (_, UiLocale::ZhCn) => format!(
                                    "已应用主板 ARGB：{} · {} · 亮度 {}%。",
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.requested_color.to_hex(),
                                    plan.brightness
                                ),
                                (_, UiLocale::EnUs) => format!(
                                    "Applied ARGB: {} · {} · {}% brightness.",
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.requested_color.to_hex(),
                                    plan.brightness
                                ),
                            };
                            if let Some(fb) = fb_done_w.upgrade() {
                                fb.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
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

    EneSectionHandles {
        ene_box,
        ene_status_badge,
        sync_theme_btn,
        apply_ene_btn,
    }
}
