//! Domain 3 Submodule — Keyboard/Mouse/Touchpad KDL Configurator & Connected Input Hardware
//! Inspector (Sub-Tab 4 `"input"`).
//!
//! - **What this file owns**:
//!   1. Card `"input-devices"`: Structured `InputSettingsKdl` editor (`conf/input.kdl`: XKB
//!      layout, repeat delay/rate, NumLock, mouse speed/accel/cursor auto-hide/warp-to-focus,
//!      touchpad speed/tap/DWT/natural scroll/multi-finger tap map) validated via `niri validate -c`.
//!   2. Card `"input-hardware-inspector"`: Live `/proc/bus/input/devices` hardware inspector via
//!      `niridesk_sys::probe_input_devices()`, displaying physical and virtual keyboards, mice,
//!      touchpads, gamepads, and drawing tablets with bus type, `VID:PID`, and evdev node.
//! - **Explicitly does NOT touch**: Never owns `"input-fcitx5"` (promoted to `fcitx5_studio.rs`),
//!   never writes `conf/display-settings.kdl`, `conf/desktop-settings.kdl`, or `/etc` files; never
//!   runs KDL writes in `read_only_mode` or unit tests.
//! - **Fault-isolation & safety boundaries**: Background `/proc` probes run off the GTK main thread
//!   through `coord.spawn_scoped`; dynamic device names, `/dev/input/*` nodes, and `VID:PID`
//!   carry `.nd-user-content` so strict single-language UI copy auditing remains clean.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    InputBusType, InputDeviceCategory, InputDeviceInfo, InputSettingsKdl, NiriAction,
    open_fcitx5_config, probe_input_devices,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_form_grid, build_group_label, build_list, build_list_row,
    build_section_card, build_segmented, clear_box_children, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const XKB_CODES: [&str; 5] = ["us", "us(intl)", "gb", "de", "jp"];

/// Build XKB layout dropdown options while preserving any active layout/variant outside the
/// built-in 5-item list (preventing silent overwrites to `"us"` for `fr`, `ru`, `dvorak`, `us,cn`).
pub(super) fn build_xkb_options(
    layout: &str,
    variant: &str,
    loc: UiLocale,
) -> (Vec<String>, Vec<String>, usize) {
    let base_labels = [
        tr(loc, "美式标准键盘", "US Standard"),
        tr(loc, "美式国际键盘", "US International"),
        tr(loc, "英式标准键盘", "UK Standard"),
        tr(loc, "德语标准键盘", "German"),
        tr(loc, "日语标准键盘", "Japanese"),
    ];
    let mut codes: Vec<String> = XKB_CODES.iter().map(|s| (*s).to_string()).collect();
    let mut labels: Vec<String> = base_labels.iter().map(|s| (*s).to_string()).collect();

    let clean_layout = layout.trim();
    let clean_variant = variant.trim();
    let active_code = if clean_layout.is_empty() {
        "us".to_string()
    } else if clean_variant.is_empty() {
        clean_layout.to_string()
    } else {
        format!("{clean_layout}({clean_variant})")
    };

    if let Some(idx) = codes.iter().position(|c| c == &active_code) {
        (codes, labels, idx)
    } else {
        codes.insert(0, active_code.clone());
        labels.insert(0, active_code);
        (codes, labels, 0)
    }
}

/// Split an encoded XKB option (`"us(intl)"`, `"fr"`, `"us,cn"`) back into `(layout, variant)`.
pub(super) fn parse_xkb_option(code: &str) -> (String, String) {
    if let Some((lay, rest)) = code.split_once('(')
        && let Some(var) = rest.strip_suffix(')')
    {
        return (lay.trim().to_string(), var.trim().to_string());
    }
    (code.trim().to_string(), String::new())
}

/// Pure single-language label and symbolic icon name for an inferred [`InputDeviceCategory`].
pub(super) fn input_category_copy(
    cat: InputDeviceCategory,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    match cat {
        InputDeviceCategory::Keyboard => (tr(loc, "键盘", "Keyboard"), "input-keyboard-symbolic"),
        InputDeviceCategory::Mouse => (tr(loc, "鼠标", "Mouse"), "input-mouse-symbolic"),
        InputDeviceCategory::Touchpad => (tr(loc, "触控板", "Touchpad"), "input-touchpad-symbolic"),
        InputDeviceCategory::Gamepad => (tr(loc, "游戏手柄", "Gamepad"), "input-gaming-symbolic"),
        InputDeviceCategory::Tablet => (tr(loc, "数位板", "Tablet"), "input-tablet-symbolic"),
    }
}

/// Pure single-language transport bus badge text for [`InputBusType`].
pub(super) fn input_bus_label(bus: InputBusType, loc: UiLocale) -> &'static str {
    match bus {
        InputBusType::Usb => "USB",
        InputBusType::Bluetooth => tr(loc, "蓝牙", "Bluetooth"),
        InputBusType::Ps2 => "PS/2",
        InputBusType::I2c => "I2C",
        InputBusType::Virtual => tr(loc, "虚拟总线", "Virtual"),
        InputBusType::Other(_) => tr(loc, "系统总线", "System Bus"),
    }
}

/// Pure single-language summary badge for connected input devices.
pub(super) fn format_input_count_badge(count: usize, loc: UiLocale) -> (BadgeKind, String) {
    if count == 0 {
        (
            BadgeKind::Neutral,
            tr(loc, "未检测到输入设备", "No Devices").to_string(),
        )
    } else {
        let txt = match loc {
            UiLocale::ZhCn => format!("已识别 {count} 台设备"),
            UiLocale::EnUs => format!(
                "{count} {}",
                if count == 1 { "Device" } else { "Devices" }
            ),
        };
        (BadgeKind::Ok, txt)
    }
}

/// Build Card `"input-devices"` (`conf/input.kdl` editor) at the top of Sub-Tab 4 (`"input"`).
pub(super) fn build_input_settings_card(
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

    let init_delay = input_cfg.borrow().repeat_delay_ms.clamp(150, 800);
    let delay_adj = gtk4::Adjustment::new(f64::from(init_delay), 150.0, 800.0, 25.0, 50.0, 0.0);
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

    let init_rate = input_cfg.borrow().repeat_rate.clamp(15, 80);
    let rate_adj = gtk4::Adjustment::new(f64::from(init_rate), 15.0, 80.0, 5.0, 10.0, 0.0);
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
    let init_ms = input_cfg.borrow().mouse_accel_speed.clamp(-1.0, 1.0);
    let m_speed_adj = gtk4::Adjustment::new(init_ms, -1.0, 1.0, 0.05, 0.2, 0.0);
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
        let cfg = Rc::clone(&input_cfg);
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
    let init_ts = input_cfg.borrow().touchpad_accel_speed.clamp(-1.0, 1.0);
    let tp_speed_adj = gtk4::Adjustment::new(init_ts, -1.0, 1.0, 0.05, 0.2, 0.0);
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

    ptr_grid.attach(&mouse_box, 0, 0, 1, 1);
    ptr_grid.attach(&tp_box, 1, 0, 1, 1);
    in_body.append(&ptr_grid);

    // Wire InputSettingsKdl widgets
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
        let ro = delay_ro;
        delay_scale.connect_value_changed(move |sc| {
            let v = (sc.value().round() as u32).clamp(150, 800);
            cfg.borrow_mut().repeat_delay_ms = v;
            ro.set_text(&format!("{v}ms"));
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let ro = rate_ro;
        rate_scale.connect_value_changed(move |sc| {
            let v = (sc.value().round() as u32).clamp(15, 80);
            cfg.borrow_mut().repeat_rate = v;
            ro.set_text(&format!("{v}Hz"));
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        numlock_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().numlock = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let ro = m_speed_ro;
        m_speed_scale.connect_value_changed(move |sc| {
            let v = ((sc.value() * 20.0).round() / 20.0).clamp(-1.0, 1.0);
            cfg.borrow_mut().mouse_accel_speed = v;
            ro.set_text(&format!("{v:+.2}"));
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        m_nat_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().mouse_natural_scroll = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let ro = tp_speed_ro;
        tp_speed_scale.connect_value_changed(move |sc| {
            let v = ((sc.value() * 20.0).round() / 20.0).clamp(-1.0, 1.0);
            cfg.borrow_mut().touchpad_accel_speed = v;
            ro.set_text(&format!("{v:+.2}"));
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        tp_tap_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_tap = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        tp_dwt_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_dwt = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        tp_nat_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().touchpad_natural_scroll = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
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
        let cfg = Rc::clone(&input_cfg);
        warp_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().warp_mouse_to_focus = match dd.selected() {
                1 => Some(String::new()),
                2 => Some("center-xy".to_string()),
                _ => None,
            };
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        tp_map_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().touchpad_tap_button_map = match dd.selected() {
                1 => Some("left-right-middle".to_string()),
                2 => Some("left-middle-right".to_string()),
                _ => None,
            };
        });
    }
    {
        let rt = runtime.clone();
        let cfg = Rc::clone(&input_cfg);
        let badge = input_status_badge;
        let coord_c = coord.clone();
        save_input_btn.connect_clicked(move |btn| {
            let snap = cfg.borrow().clone();
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            btn.set_label(tr(loc, "保存中…", "Saving…"));
            badge.set_visible(true);
            set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "校验中…", "Validating…"));
            let root = rt.niri_root_config.clone();
            let target = root
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/input.kdl");
            let niri_c = rt.niri.clone();
            let badge_done = badge.clone();
            let btn_done = btn.clone();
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
                    btn_done.set_label(tr(loc, "保存输入设置", "Save Input Settings"));
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(None) => {
                            let msg = tr(loc, "已保存并校验", "Saved & Validated");
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            badge_done.set_tooltip_text(Some("conf/input.kdl"));
                            coord_done.toast(tr(
                                loc,
                                "输入设备配置已保存并通过校验。",
                                "Input device settings saved and validated.",
                            ));
                        }
                        Ok(Some(reload_err)) => {
                            let msg = tr(loc, "已保存 · 重载失败", "Saved · Reload Failed");
                            set_badge_state(&badge_done, BadgeKind::Warn, msg);
                            badge_done.set_tooltip_text(Some(&reload_err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => {
                                    format!("已保存 input.kdl，但实时重载失败：{reload_err}")
                                }
                                UiLocale::EnUs => {
                                    format!("Saved input.kdl, but live reload failed: {reload_err}")
                                }
                            });
                        }
                        Err(err) => {
                            let msg = tr(loc, "校验未通过已回滚", "Validation Rolled Back");
                            set_badge_state(&badge_done, BadgeKind::Err, msg);
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("保存输入设置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving input settings: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }

    in_card
}

/// Build Card `"input-hardware-inspector"` displaying live `/proc/bus/input/devices` hardware.
pub(super) fn build_connected_input_devices_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "已连接输入硬件设备", "Connected Input Hardware Devices"),
        Some(tr(
            loc,
            "直接读取内核输入总线信息，实时识别物理及虚拟键盘、鼠标、触控板、手柄与数位板。",
            "Enumerate physical and virtual keyboards, mice, touchpads, gamepads, and drawing tablets from /proc/bus/input/devices.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "重新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新读取 /proc/bus/input/devices 以检测新插拔的输入外设",
        "Re-read /proc/bus/input/devices to detect newly connected or disconnected input devices",
    )));
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    let initial_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    initial_row.add_css_class("nd-row");
    let initial_caption = gtk4::Label::new(Some(tr(
        loc,
        "正在读取内核输入设备列表…",
        "Scanning /proc/bus/input/devices...",
    )));
    initial_caption.add_css_class("nd-caption");
    initial_caption.set_halign(gtk4::Align::Start);
    initial_row.append(&initial_caption);
    list_box.append(&initial_row);
    body.append(&list_box);

    let probing = Rc::new(Cell::new(false));
    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let badge_c = count_badge;
        let list_c = list_box;
        let btn_c = refresh_btn.clone();
        let probing_c = Rc::clone(&probing);

        Rc::new(move |show_toast: bool| {
            if probing_c.replace(true) {
                return;
            }
            btn_c.set_sensitive(false);

            let badge_done = badge_c.clone();
            let list_done = list_c.clone();
            let btn_done = btn_c.clone();
            let probing_done = Rc::clone(&probing_c);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_input_devices)
                        .await
                        .unwrap_or_default()
                },
                move |devices: Vec<InputDeviceInfo>| {
                    probing_done.set(false);
                    btn_done.set_sensitive(true);

                    let (b_kind, b_txt) = format_input_count_badge(devices.len(), loc);
                    set_badge_state(&badge_done, b_kind, &b_txt);

                    clear_box_children(&list_done);
                    if devices.is_empty() {
                        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        empty.add_css_class("nd-row");
                        let lbl = gtk4::Label::new(Some(tr(
                            loc,
                            "未检测到可识别的键盘、鼠标、触控板、手柄或数位板设备。",
                            "No keyboards, mice, touchpads, gamepads, or drawing tablets detected.",
                        )));
                        lbl.add_css_class("nd-caption");
                        lbl.set_halign(gtk4::Align::Start);
                        lbl.set_wrap(true);
                        empty.append(&lbl);
                        list_done.append(&empty);
                    } else {
                        for dev in &devices {
                            let (cat_label, icon_name) = input_category_copy(dev.category, loc);
                            let meta_txt = if dev.vendor_id != 0 || dev.product_id != 0 {
                                format!("{} · {}", dev.dev_node(), dev.vid_pid())
                            } else {
                                dev.dev_node()
                            };
                            let row = build_list_row(
                                Some(icon_name),
                                &dev.name,
                                Some(&meta_txt),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(ref sub) = row.subtitle {
                                sub.add_css_class("nd-tabular");
                                sub.add_css_class("nd-user-content");
                            }

                            if dev.is_virtual {
                                let virt_badge =
                                    gtk4::Label::new(Some(tr(loc, "虚拟设备", "Virtual")));
                                set_badge_state(
                                    &virt_badge,
                                    BadgeKind::Warn,
                                    tr(loc, "虚拟设备", "Virtual"),
                                );
                                virt_badge.set_valign(gtk4::Align::Center);
                                row.trailing.append(&virt_badge);
                            }

                            let cat_badge = gtk4::Label::new(Some(cat_label));
                            set_badge_state(&cat_badge, BadgeKind::Accent, cat_label);
                            cat_badge.set_valign(gtk4::Align::Center);

                            let bus_txt = input_bus_label(dev.bus, loc);
                            let bus_badge = gtk4::Label::new(Some(bus_txt));
                            set_badge_state(&bus_badge, BadgeKind::Neutral, bus_txt);
                            bus_badge.set_valign(gtk4::Align::Center);

                            row.trailing.append(&cat_badge);
                            row.trailing.append(&bus_badge);
                            list_done.append(&row.root);
                        }
                    }

                    if show_toast {
                        coord_done.toast(&b_txt);
                    }
                },
            );
        })
    };

    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe(true));
    }
    trigger_probe(false);

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn input_settings_preserve_advanced_touchpad_and_cursor_fields() {
        let src = r#"
input {
    keyboard {
        xkb { layout "us"; }
        repeat-delay 300
        repeat-rate 35
    }
    touchpad {
        tap
        tap-button-map "left-right-middle"
        dwt
        natural-scroll
    }
    cursor {
        hide-after-inactive-ms 3000
    }
    warp-mouse-to-focus mode="center-xy"
}
"#;
        let mut parsed = InputSettingsKdl::parse_kdl(src);
        assert_eq!(
            parsed.touchpad_tap_button_map.as_deref(),
            Some("left-right-middle")
        );
        assert_eq!(parsed.cursor_hide_after_inactive_ms, Some(3000));
        assert_eq!(parsed.warp_mouse_to_focus.as_deref(), Some("center-xy"));

        parsed.repeat_delay_ms = 240;
        parsed.mouse_accel_speed = 0.25;
        let rendered = parsed.render_kdl().expect("render valid input.kdl");
        let reparsed = InputSettingsKdl::parse_kdl(&rendered);
        assert_eq!(reparsed.repeat_delay_ms, 240);
        assert_eq!(
            reparsed.touchpad_tap_button_map.as_deref(),
            Some("left-right-middle")
        );
        assert_eq!(reparsed.cursor_hide_after_inactive_ms, Some(3000));
        assert_eq!(reparsed.warp_mouse_to_focus.as_deref(), Some("center-xy"));
    }

    #[test]
    fn input_inspector_and_fcitx5_copy_pass_single_language_validation() {
        for loc in UiLocale::ALL {
            for cat in [
                InputDeviceCategory::Keyboard,
                InputDeviceCategory::Mouse,
                InputDeviceCategory::Touchpad,
                InputDeviceCategory::Gamepad,
                InputDeviceCategory::Tablet,
            ] {
                let (lbl, _icon) = input_category_copy(cat, loc);
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }
            for bus in [
                InputBusType::Usb,
                InputBusType::Bluetooth,
                InputBusType::Ps2,
                InputBusType::I2c,
                InputBusType::Virtual,
                InputBusType::Other(0x001c),
            ] {
                let lbl = input_bus_label(bus, loc);
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }
            for count in [0, 1, 3] {
                let (_k, txt) = format_input_count_badge(count, loc);
                assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
            }
        }
    }

    #[test]
    fn xkb_options_preserve_arbitrary_non_listed_layouts_and_variants() {
        let (codes, labels, sel) = build_xkb_options("fr", "", UiLocale::ZhCn);
        assert_eq!(sel, 0);
        assert_eq!(codes[0], "fr");
        assert_eq!(labels[0], "fr");
        assert_eq!(parse_xkb_option(&codes[0]), ("fr".into(), String::new()));

        let (codes_v, _labels_v, sel_v) = build_xkb_options("us", "dvorak", UiLocale::EnUs);
        assert_eq!(sel_v, 0);
        assert_eq!(codes_v[0], "us(dvorak)");
        assert_eq!(
            parse_xkb_option(&codes_v[0]),
            ("us".into(), "dvorak".into())
        );

        let (codes_multi, _, sel_m) = build_xkb_options("us,cn", "", UiLocale::EnUs);
        assert_eq!(sel_m, 0);
        assert_eq!(codes_multi[0], "us,cn");

        let (codes_std, _, sel_std) = build_xkb_options("us", "intl", UiLocale::EnUs);
        assert_eq!(codes_std.len(), XKB_CODES.len());
        assert_eq!(codes_std[sel_std], "us(intl)");
    }
}
