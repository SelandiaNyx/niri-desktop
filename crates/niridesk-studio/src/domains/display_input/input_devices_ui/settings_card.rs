//! Card `"input-devices"` builder shell, keyboard/XKB section, Fcitx5 launcher action, and
//! validated `conf/input.kdl` save/reload commit wiring.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputSettingsKdl, NiriAction, open_fcitx5_config};

use super::helpers::{
    REPEAT_DELAY_MAX_MS, REPEAT_DELAY_MIN_MS, REPEAT_RATE_MAX, REPEAT_RATE_MIN, build_xkb_options,
    clamp_repeat_delay, clamp_repeat_rate, parse_xkb_option, sanitize_input_device_text,
};
use super::settings_sections::{build_mouse_section, build_touchpad_section};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_form_grid, build_group_label, build_list, build_list_row,
    build_section_card, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"input-devices"` (`conf/input.kdl` editor) at the top of Sub-Tab 4 (`"input"`).
pub(in super::super) fn build_input_settings_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (in_card, in_actions, in_body) = build_section_card(
        tr(
            loc,
            "键盘、鼠标、触控板与输入法",
            "Keyboard, Mouse, Touchpad & Input Method",
        ),
        Some(tr(
            loc,
            "配置 XKB 键盘布局、连发延迟与速率、鼠标加速曲线、触控板轻点防误触以及 Fcitx5 首选项。",
            "Configure XKB keyboard layout, key repeat timing, mouse acceleration, touchpad gestures, and Fcitx5.",
        )),
    );

    let input_cfg: Rc<RefCell<InputSettingsKdl>> =
        Rc::new(RefCell::new(initial.input_kdl.clone()));

    let input_badge = gtk4::Label::new(Some("input.kdl"));
    input_badge.add_css_class("nd-badge");
    in_actions.append(&input_badge);

    let input_status_badge = gtk4::Label::new(None);
    input_status_badge.add_css_class("nd-badge");
    input_status_badge.set_visible(false);
    in_actions.append(&input_status_badge);

    let fcitx_btn =
        gtk4::Button::with_label(tr(loc, "Fcitx5 输入法配置", "Fcitx5 Preferences"));
    fcitx_btn.add_css_class("nd-pill-btn");
    if runtime.read_only_mode {
        fcitx_btn.set_sensitive(false);
        fcitx_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&fcitx_btn);
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        fcitx_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(open_fcitx5_config)
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    if let Err(err) = res {
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("无法启动 fcitx5-configtool：{err}"),
                            UiLocale::EnUs => format!("Failed to launch fcitx5-configtool: {err}"),
                        });
                    }
                },
            );
        });
    }
    in_actions.append(&fcitx_btn);

    let save_input_btn =
        gtk4::Button::with_label(tr(loc, "保存输入设置", "Save Input Settings"));
    save_input_btn.add_css_class("nd-action-primary");
    if runtime.read_only_mode {
        save_input_btn.set_sensitive(false);
        save_input_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&save_input_btn);
    in_actions.append(&save_input_btn);

    // Keyboard section: `.nd-group-label` + borderless `.nd-list`
    in_body.append(&build_group_label(tr(loc, "键盘设置", "Keyboard")));
    let kb_list = build_list();

    let (xkb_codes_vec, xkb_labels_vec, init_xkb_idx) = {
        let cfg = input_cfg.borrow();
        build_xkb_options(&cfg.xkb_layout, &cfg.xkb_variant, loc)
    };
    let xkb_label_refs: Vec<&str> = xkb_labels_vec.iter().map(String::as_str).collect();
    let xkb_dd = gtk4::DropDown::from_strings(&xkb_label_refs);
    // Custom non-listed XKB codes (e.g. `fr`, `us(dvorak)`, `us,cn`) are displayed verbatim.
    xkb_dd.add_css_class("nd-user-content");
    xkb_dd.set_selected(init_xkb_idx as u32);
    let xkb_codes = Rc::new(xkb_codes_vec);
    xkb_dd.set_tooltip_text(Some(tr(
        loc,
        "选择全局 XKB 键盘布局映射",
        "Select global XKB keyboard layout",
    )));
    set_pointer(&xkb_dd);

    let xkb_row = build_list_row(
        Some("input-keyboard-symbolic"),
        tr(loc, "XKB 键盘布局", "XKB Layout"),
        None,
        false,
    );
    xkb_row.trailing.append(&xkb_dd);
    kb_list.append(&xkb_row.root);

    let init_delay = clamp_repeat_delay(f64::from(input_cfg.borrow().repeat_delay_ms));
    let delay_adj = gtk4::Adjustment::new(
        f64::from(init_delay),
        f64::from(REPEAT_DELAY_MIN_MS),
        f64::from(REPEAT_DELAY_MAX_MS),
        25.0,
        50.0,
        0.0,
    );
    let delay_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&delay_adj));
    delay_scale.add_css_class("nd-tactile-slider");
    delay_scale.set_draw_value(false);
    delay_scale.set_hexpand(true);
    delay_scale.set_tooltip_text(Some(tr(
        loc,
        "长按按键触发连发前的等待延迟",
        "Delay before held keys begin repeating",
    )));
    set_pointer(&delay_scale);
    let delay_ro = gtk4::Label::new(Some(&format!("{init_delay}ms")));
    delay_ro.add_css_class("nd-metric-sm");
    delay_ro.add_css_class("nd-tabular");
    delay_ro.set_width_chars(6);
    delay_ro.set_xalign(1.0);

    let delay_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    delay_row.add_css_class("nd-row");
    let delay_lbl = gtk4::Label::new(Some(tr(loc, "连发延迟", "Repeat Delay")));
    delay_lbl.add_css_class("nd-row-title");
    delay_lbl.set_width_chars(12);
    delay_lbl.set_xalign(0.0);
    delay_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        delay_lbl.upcast_ref(),
    ])]);
    delay_row.append(&delay_lbl);
    delay_row.append(&delay_scale);
    delay_row.append(&delay_ro);
    kb_list.append(&delay_row);

    let init_rate = clamp_repeat_rate(f64::from(input_cfg.borrow().repeat_rate));
    let rate_adj = gtk4::Adjustment::new(
        f64::from(init_rate),
        f64::from(REPEAT_RATE_MIN),
        f64::from(REPEAT_RATE_MAX),
        5.0,
        10.0,
        0.0,
    );
    let rate_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&rate_adj));
    rate_scale.add_css_class("nd-tactile-slider");
    rate_scale.set_draw_value(false);
    rate_scale.set_hexpand(true);
    rate_scale.set_tooltip_text(Some(tr(
        loc,
        "长按按键的每秒字符连发速率",
        "Key repeat frequency in characters per second",
    )));
    set_pointer(&rate_scale);
    let rate_ro = gtk4::Label::new(Some(&format!("{init_rate}Hz")));
    rate_ro.add_css_class("nd-metric-sm");
    rate_ro.add_css_class("nd-tabular");
    rate_ro.set_width_chars(6);
    rate_ro.set_xalign(1.0);

    let rate_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    rate_row.add_css_class("nd-row");
    let rate_lbl = gtk4::Label::new(Some(tr(loc, "连发速率", "Repeat Rate")));
    rate_lbl.add_css_class("nd-row-title");
    rate_lbl.set_width_chars(12);
    rate_lbl.set_xalign(0.0);
    rate_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        rate_lbl.upcast_ref(),
    ])]);
    rate_row.append(&rate_lbl);
    rate_row.append(&rate_scale);
    rate_row.append(&rate_ro);
    kb_list.append(&rate_row);

    let numlock_row = build_list_row(
        None,
        tr(loc, "开机启用数字小键盘", "NumLock at Startup"),
        Some(tr(
            loc,
            "桌面会话启动时自动开启 NumLock",
            "Enable NumLock automatically at session startup",
        )),
        false,
    );
    let numlock_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().numlock)
        .valign(gtk4::Align::Center)
        .build();
    numlock_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        numlock_row.title.upcast_ref(),
    ])]);
    numlock_sw.set_tooltip_text(Some(tr(
        loc,
        "桌面会话启动时自动开启 NumLock",
        "Enable NumLock automatically at session startup",
    )));
    set_pointer(&numlock_sw);
    numlock_row.trailing.append(&numlock_sw);
    kb_list.append(&numlock_row.root);
    in_body.append(&kb_list);

    // Mouse & Touchpad 2-column borderless form grid
    let ptr_grid = build_form_grid();
    let mouse_box = build_mouse_section(&input_cfg, loc);
    let tp_box = build_touchpad_section(&input_cfg, loc);
    ptr_grid.attach(&mouse_box, 0, 0, 1, 1);
    ptr_grid.attach(&tp_box, 1, 0, 1, 1);
    in_body.append(&ptr_grid);

    // Wire keyboard widgets
    {
        let cfg = Rc::clone(&input_cfg);
        let codes_ref = Rc::clone(&xkb_codes);
        xkb_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(code) = codes_ref.get(idx) {
                let (layout, variant) = parse_xkb_option(code);
                let mut g = cfg.borrow_mut();
                g.xkb_layout = layout;
                g.xkb_variant = variant;
            }
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let ro_weak = delay_ro.downgrade();
        delay_scale.connect_value_changed(move |sc| {
            let v = clamp_repeat_delay(sc.value());
            cfg.borrow_mut().repeat_delay_ms = v;
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{v}ms"));
            }
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let ro_weak = rate_ro.downgrade();
        rate_scale.connect_value_changed(move |sc| {
            let v = clamp_repeat_rate(sc.value());
            cfg.borrow_mut().repeat_rate = v;
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{v}Hz"));
            }
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        numlock_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().numlock = a;
            glib::Propagation::Proceed
        });
    }

    // Save + validate + live Niri reload
    {
        let rt = runtime.clone();
        let cfg = Rc::clone(&input_cfg);
        let badge_weak = input_status_badge.downgrade();
        let coord_c = coord.clone();
        save_input_btn.connect_clicked(move |btn| {
            let snap = cfg.borrow().clone();
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            btn.set_label(tr(loc, "保存中…", "Saving…"));
            if let Some(badge) = badge_weak.upgrade() {
                badge.set_visible(true);
                set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "校验中…", "Validating…"));
            }
            let root = rt.niri_root_config.clone();
            let target = root
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/input.kdl");
            let niri_c = rt.niri.clone();
            let badge_done = badge_weak.clone();
            let btn_done = btn.downgrade();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let res = snap.save_validated(&root, &target).await;
                    let reload_err = if res.is_ok()
                        && let Some(c) = niri_c
                    {
                        c.action(NiriAction::LoadConfigFile { path: None })
                            .await
                            .err()
                            .map(|e| e.to_string())
                    } else {
                        None
                    };
                    res.map(|()| reload_err).map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn) = btn_done.upgrade() {
                        btn.set_label(tr(loc, "保存输入设置", "Save Input Settings"));
                        btn.set_sensitive(true);
                    }
                    match res {
                        Ok(None) => {
                            if let Some(badge) = badge_done.upgrade() {
                                let msg = tr(loc, "已保存并校验", "Saved & Validated");
                                set_badge_state(&badge, BadgeKind::Ok, msg);
                                badge.set_tooltip_text(Some("conf/input.kdl"));
                            }
                            coord_done.toast(tr(
                                loc,
                                "输入设备配置已保存并通过校验。",
                                "Input device settings saved and validated.",
                            ));
                        }
                        Ok(Some(reload_err)) => {
                            let safe = sanitize_input_device_text(&reload_err, 240);
                            if let Some(badge) = badge_done.upgrade() {
                                let msg = tr(loc, "已保存 · 重载失败", "Saved · Reload Failed");
                                set_badge_state(&badge, BadgeKind::Warn, msg);
                                badge.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                            }
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => {
                                    format!("已保存 input.kdl，但实时重载失败：{safe}")
                                }
                                UiLocale::EnUs => {
                                    format!("Saved input.kdl, but live reload failed: {safe}")
                                }
                            });
                        }
                        Err(err) => {
                            let safe = sanitize_input_device_text(&err, 240);
                            if let Some(badge) = badge_done.upgrade() {
                                let msg = tr(loc, "校验未通过已回滚", "Validation Rolled Back");
                                set_badge_state(&badge, BadgeKind::Err, msg);
                                badge.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                            }
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("保存输入设置失败：{safe}"),
                                UiLocale::EnUs => format!("Failed saving input settings: {safe}"),
                            });
                        }
                    }
                },
            );
        });
    }

    in_card
}
