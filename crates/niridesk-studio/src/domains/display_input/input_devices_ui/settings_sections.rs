//! External mouse pointer and touchpad gesture form sections for `"input-devices"`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::InputSettingsKdl;

use super::helpers::{ACCEL_SPEED_MAX, ACCEL_SPEED_MIN, clamp_accel_speed, snap_accel_speed};
use crate::domains::{
    build_group_label, build_list, build_list_row, build_segmented, set_pointer,
};

pub(super) fn build_mouse_section(
    input_cfg: &Rc<RefCell<InputSettingsKdl>>,
    loc: UiLocale,
) -> gtk4::Box {
    let mouse_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    mouse_box.set_valign(gtk4::Align::Start);
    mouse_box.append(&build_group_label(tr(loc, "外接鼠标设置", "Mouse Pointer")));
    let mouse_list = build_list();

    let m_speed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    m_speed_row.add_css_class("nd-row");
    let m_speed_lbl = gtk4::Label::new(Some(tr(loc, "指针速度", "Speed")));
    m_speed_lbl.add_css_class("nd-row-title");
    m_speed_lbl.set_width_chars(8);
    m_speed_lbl.set_xalign(0.0);
    let init_ms = clamp_accel_speed(input_cfg.borrow().mouse_accel_speed);
    let m_speed_adj = gtk4::Adjustment::new(
        init_ms,
        ACCEL_SPEED_MIN,
        ACCEL_SPEED_MAX,
        0.05,
        0.2,
        0.0,
    );
    let m_speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&m_speed_adj));
    m_speed_scale.add_css_class("nd-tactile-slider");
    m_speed_scale.set_draw_value(false);
    m_speed_scale.set_hexpand(true);
    m_speed_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        m_speed_lbl.upcast_ref(),
    ])]);
    m_speed_scale.set_tooltip_text(Some(tr(
        loc,
        "调节外接鼠标指针移动灵敏度",
        "Adjust external mouse pointer sensitivity",
    )));
    set_pointer(&m_speed_scale);
    let m_speed_ro = gtk4::Label::new(Some(&format!("{init_ms:+.2}")));
    m_speed_ro.add_css_class("nd-metric-sm");
    m_speed_ro.add_css_class("nd-tabular");
    m_speed_ro.set_width_chars(5);
    m_speed_ro.set_xalign(1.0);
    m_speed_row.append(&m_speed_lbl);
    m_speed_row.append(&m_speed_scale);
    m_speed_row.append(&m_speed_ro);
    mouse_list.append(&m_speed_row);

    let m_profile_row = build_list_row(
        None,
        tr(loc, "加速曲线", "Accel Profile"),
        None,
        false,
    );
    let is_flat = input_cfg.borrow().mouse_accel_profile == "flat";
    let accel_opts: [(bool, &str, Option<&str>); 2] = [
        (
            true,
            tr(loc, "无加速", "Flat"),
            Some(tr(
                loc,
                "原始 1:1 无加速度曲线（适合 FPS 游戏）",
                "Raw 1:1 flat pointer response without acceleration",
            )),
        ),
        (
            false,
            tr(loc, "自适应", "Adaptive"),
            Some(tr(
                loc,
                "按移动速度平滑动态加速指针",
                "Dynamically accelerate pointer movement based on speed",
            )),
        ),
    ];
    let m_accel_seg = {
        let cfg = Rc::clone(input_cfg);
        build_segmented(&accel_opts, is_flat, move |flat| {
            cfg.borrow_mut().mouse_accel_profile = if flat { "flat" } else { "adaptive" }.into();
        })
    };
    m_profile_row.trailing.append(&m_accel_seg.container);
    mouse_list.append(&m_profile_row.root);

    let m_nat_row = build_list_row(
        None,
        tr(loc, "自然滚动", "Natural Scroll"),
        None,
        false,
    );
    let m_nat_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().mouse_natural_scroll)
        .valign(gtk4::Align::Center)
        .build();
    m_nat_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        m_nat_row.title.upcast_ref(),
    ])]);
    m_nat_sw.set_tooltip_text(Some(tr(
        loc,
        "反转外接鼠标滚轮方向",
        "Reverse physical mouse wheel scroll direction",
    )));
    set_pointer(&m_nat_sw);
    m_nat_row.trailing.append(&m_nat_sw);
    mouse_list.append(&m_nat_row.root);

    let cur_hide_row = build_list_row(
        None,
        tr(loc, "静止隐藏光标", "Hide Cursor"),
        None,
        false,
    );
    let cur_hide_choices = [
        tr(loc, "从不隐藏", "Never"),
        tr(loc, "3 秒后隐藏", "After 3 Seconds"),
        tr(loc, "5 秒后隐藏", "After 5 Seconds"),
        tr(loc, "10 秒后隐藏", "After 10 Seconds"),
    ];
    let cur_hide_dd = gtk4::DropDown::from_strings(&cur_hide_choices);
    let init_cur_idx = match input_cfg.borrow().cursor_hide_after_inactive_ms {
        None => 0,
        Some(ms) if ms <= 3500 => 1,
        Some(ms) if ms <= 6000 => 2,
        Some(_) => 3,
    };
    cur_hide_dd.set_selected(init_cur_idx);
    cur_hide_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "静止隐藏光标延迟",
        "Hide inactive cursor delay",
    ))]);
    set_pointer(&cur_hide_dd);
    cur_hide_row.trailing.append(&cur_hide_dd);
    mouse_list.append(&cur_hide_row.root);

    let warp_row = build_list_row(
        None,
        tr(loc, "聚焦跟随光标", "Warp to Focus"),
        None,
        false,
    );
    let warp_choices = [
        tr(loc, "关闭", "Off"),
        tr(loc, "标准", "Standard"),
        tr(loc, "居中", "Center"),
    ];
    let warp_dd = gtk4::DropDown::from_strings(&warp_choices);
    let init_warp_idx = match input_cfg.borrow().warp_mouse_to_focus.as_deref() {
        None => 0,
        Some("center-xy") => 2,
        Some(_) => 1,
    };
    warp_dd.set_selected(init_warp_idx);
    warp_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "窗口聚焦时自动移动鼠标指针策略",
        "Warp mouse cursor when window focus changes",
    ))]);
    warp_dd.set_tooltip_text(Some(tr(
        loc,
        "切换焦点窗口时自动将指针移至窗口边缘或中心",
        "Automatically warp pointer into newly focused windows",
    )));
    set_pointer(&warp_dd);
    warp_row.trailing.append(&warp_dd);
    mouse_list.append(&warp_row.root);
    mouse_box.append(&mouse_list);

    {
        let cfg = Rc::clone(input_cfg);
        let ro_weak = m_speed_ro.downgrade();
        m_speed_scale.connect_value_changed(move |sc| {
            let v = snap_accel_speed(sc.value());
            cfg.borrow_mut().mouse_accel_speed = v;
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{v:+.2}"));
            }
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        m_nat_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().mouse_natural_scroll = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        cur_hide_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().cursor_hide_after_inactive_ms = match dd.selected() {
                1 => Some(3000),
                2 => Some(5000),
                3 => Some(10000),
                _ => None,
            };
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        warp_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().warp_mouse_to_focus = match dd.selected() {
                1 => Some(String::new()),
                2 => Some("center-xy".to_string()),
                _ => None,
            };
        });
    }

    mouse_box
}

pub(super) fn build_touchpad_section(
    input_cfg: &Rc<RefCell<InputSettingsKdl>>,
    loc: UiLocale,
) -> gtk4::Box {
    let tp_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tp_box.set_valign(gtk4::Align::Start);
    tp_box.append(&build_group_label(tr(loc, "触控板手势设置", "Touchpad Gestures")));
    let tp_list = build_list();

    let tp_speed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    tp_speed_row.add_css_class("nd-row");
    let tp_speed_lbl = gtk4::Label::new(Some(tr(loc, "触控速度", "Speed")));
    tp_speed_lbl.add_css_class("nd-row-title");
    tp_speed_lbl.set_width_chars(8);
    tp_speed_lbl.set_xalign(0.0);
    let init_ts = clamp_accel_speed(input_cfg.borrow().touchpad_accel_speed);
    let tp_speed_adj = gtk4::Adjustment::new(
        init_ts,
        ACCEL_SPEED_MIN,
        ACCEL_SPEED_MAX,
        0.05,
        0.2,
        0.0,
    );
    let tp_speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&tp_speed_adj));
    tp_speed_scale.add_css_class("nd-tactile-slider");
    tp_speed_scale.set_draw_value(false);
    tp_speed_scale.set_hexpand(true);
    tp_speed_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        tp_speed_lbl.upcast_ref(),
    ])]);
    tp_speed_scale.set_tooltip_text(Some(tr(
        loc,
        "调节笔记本触控板指针灵敏度",
        "Adjust touchpad pointer sensitivity",
    )));
    set_pointer(&tp_speed_scale);
    let tp_speed_ro = gtk4::Label::new(Some(&format!("{init_ts:+.2}")));
    tp_speed_ro.add_css_class("nd-metric-sm");
    tp_speed_ro.add_css_class("nd-tabular");
    tp_speed_ro.set_width_chars(5);
    tp_speed_ro.set_xalign(1.0);
    tp_speed_row.append(&tp_speed_lbl);
    tp_speed_row.append(&tp_speed_scale);
    tp_speed_row.append(&tp_speed_ro);
    tp_list.append(&tp_speed_row);

    let tp_tap_row = build_list_row(None, tr(loc, "轻点点击", "Tap to Click"), None, false);
    let tp_tap_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_tap)
        .valign(gtk4::Align::Center)
        .build();
    tp_tap_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        tp_tap_row.title.upcast_ref(),
    ])]);
    tp_tap_sw.set_tooltip_text(Some(tr(
        loc,
        "轻点触控板实现鼠标左键点击",
        "Tap touchpad to left-click",
    )));
    set_pointer(&tp_tap_sw);
    tp_tap_row.trailing.append(&tp_tap_sw);
    tp_list.append(&tp_tap_row.root);

    let tp_dwt_row = build_list_row(
        None,
        tr(loc, "打字防误触", "Disable While Typing"),
        None,
        false,
    );
    let tp_dwt_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_dwt)
        .valign(gtk4::Align::Center)
        .build();
    tp_dwt_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        tp_dwt_row.title.upcast_ref(),
    ])]);
    tp_dwt_sw.set_tooltip_text(Some(tr(
        loc,
        "键盘输入期间暂时禁用触控板",
        "Disable touchpad while typing",
    )));
    set_pointer(&tp_dwt_sw);
    tp_dwt_row.trailing.append(&tp_dwt_sw);
    tp_list.append(&tp_dwt_row.root);

    let tp_nat_row = build_list_row(None, tr(loc, "自然滚动", "Natural Scroll"), None, false);
    let tp_nat_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_natural_scroll)
        .valign(gtk4::Align::Center)
        .build();
    tp_nat_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        tp_nat_row.title.upcast_ref(),
    ])]);
    tp_nat_sw.set_tooltip_text(Some(tr(
        loc,
        "启用触控板双指自然滚动方向",
        "Invert touchpad scrolling to natural content direction",
    )));
    set_pointer(&tp_nat_sw);
    tp_nat_row.trailing.append(&tp_nat_sw);
    tp_list.append(&tp_nat_row.root);

    let tp_map_row = build_list_row(None, tr(loc, "多指轻点映射", "Tap Map"), None, false);
    let tp_map_choices = [
        tr(loc, "默认映射", "Default Mapping"),
        tr(loc, "双指右键·三指中键", "2-Finger Right · 3-Finger Middle"),
        tr(loc, "双指中键·三指右键", "2-Finger Middle · 3-Finger Right"),
    ];
    let tp_map_dd = gtk4::DropDown::from_strings(&tp_map_choices);
    let init_tp_map_idx = match input_cfg.borrow().touchpad_tap_button_map.as_deref() {
        Some("left-right-middle") => 1,
        Some("left-middle-right") => 2,
        _ => 0,
    };
    tp_map_dd.set_selected(init_tp_map_idx);
    tp_map_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "触控板多指轻点按键映射",
        "Touchpad multi-finger tap button map",
    ))]);
    set_pointer(&tp_map_dd);
    tp_map_row.trailing.append(&tp_map_dd);
    tp_list.append(&tp_map_row.root);
    tp_box.append(&tp_list);

    {
        let cfg = Rc::clone(input_cfg);
        let ro_weak = tp_speed_ro.downgrade();
        tp_speed_scale.connect_value_changed(move |sc| {
            let v = snap_accel_speed(sc.value());
            cfg.borrow_mut().touchpad_accel_speed = v;
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{v:+.2}"));
            }
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        tp_tap_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_tap = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        tp_dwt_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_dwt = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        tp_nat_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_natural_scroll = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(input_cfg);
        tp_map_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().touchpad_tap_button_map = match dd.selected() {
                1 => Some("left-right-middle".to_string()),
                2 => Some("left-middle-right".to_string()),
                _ => None,
            };
        });
    }

    tp_box
}
