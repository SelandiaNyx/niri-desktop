//! Card `"hardware-rgb-peripherals"`: ENE MS-ARGB motherboard lighting, hardware probe
//! state wiring, Polkit udev rule installer, and rescan loop.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, HidrawDeviceInfo, RgbColor, RgbError, RgbMode, probe_hidraw_devices};

use super::rgb_helpers::{
    ArgbColorSource, apply_ene_argb_blocking, apply_ene_theme_sync_blocking,
    format_ene_status_badge, format_razer_battery_badge, format_razer_status_badge,
    format_rgb_error_copy, format_rgb_mode_label, format_rgb_summary_badge,
    razer_udev_permission_hint, select_ene_argb_device, select_razer_control_device,
};
use super::rgb_razer_section::{RazerSectionHandles, build_razer_subsection};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_section_card,
    build_segmented, confirm_action, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::display_input) fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (rgb_card, rgb_actions, rgb_body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "通过 niridesk-rgb 直连控制主板 ARGB 灯光并与当前 NiriDesk 主题强调色同步，配置 Razer 无线鼠标 DPI、回报率与无线休眠。",
            "Direct Linux hidraw control via niridesk-rgb for ENE MS-ARGB motherboard lighting (0cf2:7750) with theme sync and Razer DeathAdder V3 HyperSpeed (1532:00c5) settings.",
        )),
    );

    let (sum_kind, sum_txt) = format_rgb_summary_badge(initial.hidraw_devices.as_deref(), loc);
    let summary_badge = gtk4::Label::new(None);
    set_badge_state(&summary_badge, sum_kind, &sum_txt);
    rgb_actions.append(&summary_badge);

    let init_ene = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_ene_argb_device);
    let init_razer = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_razer_control_device);

    let needs_udev_rule = |ene: Option<AccessStatus>, rz: Option<AccessStatus>| {
        matches!(
            ene,
            Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
        ) || matches!(
            rz,
            Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
        )
    };
    let install_udev_btn =
        gtk4::Button::with_label(tr(loc, "安装权限规则", "Install udev Rule"));
    install_udev_btn.add_css_class("nd-action-primary");
    install_udev_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 一键安装 /etc/udev/rules.d/65-niridesk-rgb.rules 并重新加载 udev",
        "Install /etc/udev/rules.d/65-niridesk-rgb.rules and reload udev via Polkit",
    )));
    install_udev_btn.set_visible(needs_udev_rule(
        init_ene.map(|d| d.permissions.status),
        init_razer.map(|d| d.permissions.status),
    ));
    install_udev_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&install_udev_btn);
    rgb_actions.append(&install_udev_btn);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描", "Rescan"));
    rescan_btn.add_css_class("nd-pill-btn");
    rescan_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新探测 /sys/class/hidraw 外设与权限状态（不向硬件写入任何数据）",
        "Read-only rescan of /sys/class/hidraw devices and udev permissions (zero hardware writes)",
    )));
    set_pointer(&rescan_btn);
    rgb_actions.append(&rescan_btn);

    let ene_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_ene.map(|d| d.dev_path.clone())));
    let ene_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_ene.map(|d| d.permissions.status)));
    let razer_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_razer.map(|d| d.dev_path.clone())));
    let razer_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_razer.map(|d| d.permissions.status)));

    // Graceful empty-hardware notice shown when neither ENE ARGB nor Razer mouse is attached
    let empty_hw_box = build_list();
    let empty_hw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    empty_hw_row.add_css_class("nd-row");
    let empty_hw_icon = safe_icon(
        Some("preferences-desktop-peripherals-symbolic"),
        "emblem-system-symbolic",
    );
    empty_hw_icon.set_pixel_size(16);
    empty_hw_icon.add_css_class("nd-nav-icon");
    let empty_hw_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前主机未检测到受支持的直连主板 ARGB 控制器或 Razer 无线鼠标；连接对应设备后点击「重新扫描」即可显示专属控制面板。",
        "No supported direct-HID motherboard ARGB controller or Razer wireless mouse detected on this host; click Rescan after connecting compatible hardware.",
    )));
    empty_hw_lbl.add_css_class("nd-caption");
    empty_hw_lbl.set_halign(gtk4::Align::Start);
    empty_hw_lbl.set_wrap(true);
    empty_hw_lbl.set_xalign(0.0);
    empty_hw_row.append(&empty_hw_icon);
    empty_hw_row.append(&empty_hw_lbl);
    empty_hw_box.append(&empty_hw_row);
    empty_hw_box.set_visible(init_ene.is_none() && init_razer.is_none());
    rgb_body.append(&empty_hw_box);

    // ========================================================================
    // Subsection A: Motherboard ARGB (`0cf2:7750` ENE MS-ARGB)
    // ========================================================================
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
    let argb_color_src: Rc<Cell<ArgbColorSource>> = Rc::new(Cell::new(ArgbColorSource::ThemeAccent));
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
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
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
            hex_lbl.set_text(&next_color.to_hex());
            swatch.queue_draw();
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
        (RgbMode::Static, format_rgb_mode_label(RgbMode::Static, loc), None),
        (RgbMode::Breath, format_rgb_mode_label(RgbMode::Breath, loc), None),
        (RgbMode::Off, format_rgb_mode_label(RgbMode::Off, loc), None),
    ];
    let mode_seg = {
        let m_state = Rc::clone(&argb_mode);
        let br_scale = ene_bright_scale.clone();
        build_segmented(&mode_opts, RgbMode::Static, move |target_mode| {
            m_state.set(target_mode);
            br_scale.set_opacity(if target_mode == RgbMode::Off { 0.5 } else { 1.0 });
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
    rgb_body.append(&ene_box);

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
        let ro = ene_bright_ro;
        ene_bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 100.0) as u8;
            br_state.set(pct);
            ro.set_text(&format!("{pct}%"));
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let src_state = Rc::clone(&argb_color_src);
        let src_seg_c = src_seg;
        let mode_seg_c = mode_seg;
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
        let br_scale = ene_bright_scale.clone();
        let fb_lbl = ene_feedback.clone();
        let apply_b = apply_ene_btn.clone();
        let ene_acc_c = Rc::clone(&ene_access);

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
            apply_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在同步当前 NiriDesk 主题强调色至主板 ARGB…",
                "Syncing active NiriDesk theme accent to motherboard ARGB…",
            ));

            let btn_done = btn.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let c_done = Rc::clone(&c_state);
            let src_done = Rc::clone(&src_state);
            let m_done = Rc::clone(&m_state);
            let src_seg_done = src_seg_c.clone();
            let mode_seg_done = mode_seg_c.clone();
            let swatch_done = swatch.clone();
            let hex_done = hex_lbl.clone();
            let br_scale_done = br_scale.clone();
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
                    btn_done.set_sensitive(writable);
                    apply_done.set_sensitive(writable);
                    match res {
                        Ok((theme_colors, plan)) => {
                            c_done.set(theme_colors.accent);
                            src_done.set(ArgbColorSource::ThemeAccent);
                            m_done.set(plan.mode);
                            src_seg_done.set_active(ArgbColorSource::ThemeAccent);
                            mode_seg_done.set_active(plan.mode);
                            br_scale_done.set_opacity(1.0);
                            hex_done.set_text(&theme_colors.accent_hex);
                            swatch_done.queue_draw();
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
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let fb_lbl = ene_feedback;
        let sync_b = sync_theme_btn.clone();
        let ene_acc_c = Rc::clone(&ene_access);

        apply_ene_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || ene_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            let mode = m_state.get();
            let color = c_state.get();
            let brightness = br_state.get();
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            sync_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在应用主板 ARGB 灯效参数…",
                "Applying motherboard ARGB lighting…",
            ));

            let btn_done = btn.clone();
            let sync_done = sync_b.clone();
            let fb_done = fb_lbl.clone();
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
                    btn_done.set_sensitive(writable);
                    sync_done.set_sensitive(writable);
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
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }


    let RazerSectionHandles {
        razer_box,
        razer_batt_badge,
        razer_status_badge,
        razer_udev_hint,
        read_razer_btn,
        apply_razer_btn,
        trigger_razer_read,
    } = build_razer_subsection(
        runtime,
        coord,
        &rgb_body,
        init_razer,
        &razer_dev_path,
        &razer_access,
        loc,
    );

    type ProbeUiApplier = Rc<dyn Fn(&[HidrawDeviceInfo], bool)>;
    let apply_probe_to_ui: ProbeUiApplier = {
        let sum_b = summary_badge;
        let ene_b = ene_status_badge;
        let rz_b = razer_status_badge;
        let batt_b = razer_batt_badge;
        let udev_h = razer_udev_hint;
        let ene_section = ene_box;
        let rz_section = razer_box;
        let empty_section = empty_hw_box;
        let ene_p = Rc::clone(&ene_dev_path);
        let ene_acc_u = Rc::clone(&ene_access);
        let rz_p = Rc::clone(&razer_dev_path);
        let rz_acc = Rc::clone(&razer_access);
        let sync_ene_w = sync_theme_btn;
        let apply_ene_w = apply_ene_btn;
        let read_rz_w = read_razer_btn;
        let apply_rz_w = apply_razer_btn;
        let udev_btn_w = install_udev_btn.clone();
        let read_fn = Rc::clone(&trigger_razer_read);
        let ro_mode = runtime.read_only_mode;
        Rc::new(move |devices: &[HidrawDeviceInfo], auto_read_battery: bool| {
            let (sk, st) = format_rgb_summary_badge(Some(devices), loc);
            set_badge_state(&sum_b, sk, &st);

            let ene = select_ene_argb_device(devices);
            *ene_p.borrow_mut() = ene.map(|d| d.dev_path.clone());
            let e_acc = ene.map(|d| d.permissions.status);
            ene_acc_u.set(e_acc);
            let ene_writable = !ro_mode && e_acc == Some(AccessStatus::ReadWrite);
            sync_ene_w.set_sensitive(ene_writable);
            apply_ene_w.set_sensitive(ene_writable);
            let (ek, et, etip) = format_ene_status_badge(ene, loc);
            set_badge_state(&ene_b, ek, &et);
            ene_b.set_tooltip_text(Some(&etip));
            ene_section.set_visible(ene.is_some());

            let razer = select_razer_control_device(devices);
            *rz_p.borrow_mut() = razer.map(|d| d.dev_path.clone());
            let acc = razer.map(|d| d.permissions.status);
            rz_acc.set(acc);
            let rz_writable = !ro_mode && acc == Some(AccessStatus::ReadWrite);
            read_rz_w.set_sensitive(rz_writable);
            apply_rz_w.set_sensitive(rz_writable);
            let (rk, rt_txt, rtip) = format_razer_status_badge(razer, loc);
            set_badge_state(&rz_b, rk, &rt_txt);
            rz_b.set_tooltip_text(Some(&rtip));
            rz_section.set_visible(razer.is_some());
            empty_section.set_visible(ene.is_none() && razer.is_none());

            udev_btn_w.set_visible(needs_udev_rule(e_acc, acc));
            udev_btn_w.set_sensitive(!ro_mode);
            udev_h.set_visible(matches!(
                acc,
                Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
            ));
            let (bk, bt) = format_razer_battery_badge(None, acc, loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(razer.is_some());

            if auto_read_battery && rz_writable {
                read_fn(false);
            }
        })
    };

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        install_udev_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(loc, "安装外设 udev 权限规则", "Install Peripheral udev Rule");
            let body = tr(
                loc,
                "通过 Polkit 写入 /etc/udev/rules.d/65-niridesk-rgb.rules 并重新加载 udev，使当前登录用户可直接控制主板 ARGB 与 Razer 鼠标。",
                "Authorize via Polkit to write /etc/udev/rules.d/65-niridesk-rgb.rules and reload udev so your user can control ARGB lighting and Razer mouse settings directly.",
            );
            let accept = tr(loc, "授权并安装", "Authorize & Install");
            let btn_c = btn.clone();
            let rt_c = rt.clone();
            let coord_cf = coord_c.clone();
            let apply_cf = Rc::clone(&apply_probe);
            confirm_action(Some(btn), heading, body, accept, move || {
                btn_c.set_sensitive(false);
                let btn_done = btn_c.clone();
                let rt_done = rt_c.clone();
                let coord_done = coord_cf.clone();
                let apply_done = Rc::clone(&apply_cf);
                coord_cf.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = tokio::task::spawn_blocking(
                            niridesk_sys::hardware_control::install_rgb_udev_rule,
                        )
                        .await
                        .map_err(|e| niridesk_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        res?;
                        let devices = tokio::task::spawn_blocking(probe_hidraw_devices)
                            .await
                            .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                            .map_err(|e| niridesk_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        Ok::<_, niridesk_sys::SystemOpsError>(devices)
                    },
                    move |res| {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                        match res {
                            Ok(devices) => {
                                apply_done(&devices, true);
                                coord_done.toast(tr(
                                    loc,
                                    "已安装 65-niridesk-rgb.rules 并重载 udev，外设控制已解锁。",
                                    "Installed 65-niridesk-rgb.rules and reloaded udev; peripheral controls unlocked.",
                                ));
                            }
                            Err(niridesk_sys::SystemOpsError::PermissionDenied(_)) => {
                                coord_done.toast(tr(
                                    loc,
                                    "已取消系统授权，权限规则未更改。",
                                    "Authorization cancelled; udev rules unchanged.",
                                ));
                            }
                            Err(err) => {
                                coord_done.toast(&match loc {
                                    UiLocale::ZhCn => format!("安装 udev 权限规则失败：{err}"),
                                    UiLocale::EnUs => format!("Failed installing udev rule: {err}"),
                                });
                            }
                        }
                    },
                );
            });
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        rescan_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let apply_done = Rc::clone(&apply_probe);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_hidraw_devices)
                        .await
                        .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(devices) => {
                            apply_done(&devices, true);
                            coord_done.toast(tr(
                                loc,
                                "已重新扫描硬件灯效与外设状态。",
                                "Rescanned hardware lighting and peripheral devices.",
                            ));
                        }
                        Err(err) => {
                            coord_done.toast(&format_rgb_error_copy(&err, loc));
                        }
                    }
                },
            );
        });
    }

    if initial.hidraw_devices.is_none() {
        let apply_done = Rc::clone(&apply_probe_to_ui);
        let coord_probe = coord.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_hidraw_devices)
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| match res {
                Ok(devices) => apply_done(&devices, true),
                Err(err) => coord_probe.toast(&format_rgb_error_copy(&err, loc)),
            },
        );
    } else if !runtime.read_only_mode && razer_access.get() == Some(AccessStatus::ReadWrite) {
        trigger_razer_read(false);
    }

    rgb_card
}
