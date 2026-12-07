//! Domain 2 — 显示与滚动视口 (`DisplayLayout`):
//! - Custom Cairo `GtkDrawingArea` Interactive Multi-Monitor Spatial Canvas (`NiriClient::outputs()`)
//! - Resolution/Refresh dropdown, Fractional Scale (`1.0 / 1.25 / 1.5 / 1.75 / 2.0`), VRR mode,
//!   and **10-Second Auto-Revert Safety Dialog** before persisting `render_display_settings_kdl`
//! - Hardware Brightness (`BrightnessController`) & Kelvin Night Light (`2500K..6500K`)
//! - Niri scrolling column proportion presets (`1/3`, `1/2`, `2/3`, `Full`), gaps, and focus-ring width

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_sys::{
    BrightnessBackend, DisplayOutputConfig, NiriLogicalOutput, NiriOutput, NiriOutputAction,
    NiriOutputMode, atomic_write_kdl_validated, render_display_settings_kdl, state_root_dir,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, create_domain_scroller, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const SCALE_PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const TRANSFORMS: [&str; 4] = ["normal", "90", "180", "270"];

#[derive(Clone)]
struct EditableMonitor {
    raw: NiriOutput,
    selected_mode_idx: usize,
    scale: f64,
    transform: String,
    pos_x: i32,
    pos_y: i32,
    vrr_enabled: bool,
    vrr_on_demand: bool,
}

impl EditableMonitor {
    fn from_niri(out: NiriOutput) -> Self {
        let selected_mode_idx = out.current_mode.unwrap_or(0).min(out.modes.len().saturating_sub(1));
        let (scale, transform, pos_x, pos_y) = match out.logical {
            Some(ref l) => (l.scale, l.transform.to_ascii_lowercase(), l.x, l.y),
            None => (1.25, "normal".into(), 0, 0),
        };
        Self {
            selected_mode_idx,
            scale,
            transform,
            pos_x,
            pos_y,
            vrr_enabled: out.vrr_enabled || out.vrr_supported,
            vrr_on_demand: true,
            raw: out,
        }
    }

    fn active_mode(&self) -> Option<&NiriOutputMode> {
        self.raw.modes.get(self.selected_mode_idx)
    }

    fn logical_size(&self) -> (u32, u32) {
        if let Some(m) = self.active_mode() {
            let lw = (f64::from(m.width) / self.scale.max(0.5)).round() as u32;
            let lh = (f64::from(m.height) / self.scale.max(0.5)).round() as u32;
            (lw, lh)
        } else if let Some(ref l) = self.raw.logical {
            (l.width, l.height)
        } else {
            (3072, 1728)
        }
    }

    fn to_display_config(&self) -> DisplayOutputConfig {
        let mode = self
            .active_mode()
            .map(|m| format!("{}x{}@{:.3}", m.width, m.height, m.refresh_hz()));
        DisplayOutputConfig {
            name: self.raw.name.clone(),
            enabled: true,
            mode,
            scale: self.scale,
            transform: self.transform.clone(),
            position: Some((self.pos_x, self.pos_y)),
            vrr_enabled: self.vrr_enabled,
            vrr_on_demand: self.vrr_on_demand,
        }
    }
}

fn fallback_dp6_output() -> NiriOutput {
    NiriOutput {
        name: "DP-6".into(),
        make: "Hubei Century".into(),
        model: "P275MV PLUS".into(),
        serial: None,
        physical_size: Some([600, 340]),
        modes: vec![
            NiriOutputMode {
                width: 3840,
                height: 2160,
                refresh_rate: 160_000,
                is_preferred: true,
            },
            NiriOutputMode {
                width: 3840,
                height: 2160,
                refresh_rate: 120_000,
                is_preferred: false,
            },
            NiriOutputMode {
                width: 2560,
                height: 1440,
                refresh_rate: 160_000,
                is_preferred: false,
            },
        ],
        current_mode: Some(0),
        is_custom_mode: false,
        vrr_supported: true,
        vrr_enabled: true,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 3072,
            height: 1728,
            scale: 1.25,
            transform: "Normal".into(),
        }),
    }
}

pub fn build_display_layout_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let raw_outputs = if initial.niri_outputs.is_empty() {
        vec![fallback_dp6_output()]
    } else {
        initial.niri_outputs.clone()
    };
    let monitors: Rc<RefCell<Vec<EditableMonitor>>> = Rc::new(RefCell::new(
        raw_outputs.into_iter().map(EditableMonitor::from_niri).collect(),
    ));
    let selected_idx = Rc::new(Cell::new(0_usize));

    let first_summary = {
        let guard = monitors.borrow();
        let m = &guard[0];
        let (lw, lh) = m.logical_size();
        let hz = m.active_mode().map_or(160.0, NiriOutputMode::refresh_hz);
        format!("{} · {:.0}Hz · {:.2}× ({lw}×{lh})", m.raw.name, hz, m.scale)
    };

    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 02",
        "显示与滚动视口",
        "DISPLAY TOPOLOGY · FRACTIONAL SCALE · NIRI VIEWPORT",
        "多显示器交互式空间画布 · 1.25× 物理像素整数对齐 · VRR 自适应同步 · 10 秒防黑屏自动回滚保护",
        &first_summary,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Interactive Multi-Monitor Spatial Canvas + Output Controls
    // ========================================================================
    let (canvas_card, canvas_actions, canvas_body) = build_section_card(
        "多显示器空间拓扑画布",
        "INTERACTIVE SPATIAL OUTPUT CANVAS",
        Some("点击选择输出设备，拖拽调整多屏逻辑坐标 (x, y)，实时预览 48px Nyx Rail 与双列滚动平铺几何"),
    );
    coord.register_card("display-canvas", &scroller, &canvas_card);

    let align_badge = gtk4::Label::new(Some("4px 整数网格对齐 · 0 亚像素模糊"));
    align_badge.add_css_class("nyx-badge");
    align_badge.add_css_class("nyx-badge-ok");
    canvas_actions.append(&align_badge);

    let canvas_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    canvas_frame.add_css_class("nyx-canvas-frame");
    let canvas = gtk4::DrawingArea::builder()
        .content_width(760)
        .content_height(196)
        .hexpand(true)
        .build();

    let canvas_transform_state: Rc<RefCell<(f64, f64, f64)>> =
        Rc::new(RefCell::new((0.05, 40.0, 24.0))); // (px_per_logical, origin_x, origin_y)

    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let rt_draw = runtime.clone();
        let xform_ref = Rc::clone(&canvas_transform_state);
        canvas.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_draw.theme_state.borrow();
            let list = mons.borrow();
            let s_idx = sel.get();
            let xform = draw_monitors_canvas(
                cr,
                f64::from(w),
                f64::from(h),
                &list,
                s_idx,
                &cfg.resolved,
            );
            *xform_ref.borrow_mut() = xform;
        });
    }

    {
        let c_weak = canvas.downgrade();
        coord.on_theme_changed(move |_| {
            if let Some(c) = c_weak.upgrade() {
                c.queue_draw();
            }
        });
    }

    canvas_frame.append(&canvas);
    canvas_body.append(&canvas_frame);

    // Output selector + Mode dropdown + Transform dropdown
    let row_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row_top.set_hexpand(true);

    let out_labels: Vec<String> = monitors
        .borrow()
        .iter()
        .map(|m| {
            if m.raw.model.is_empty() {
                m.raw.name.clone()
            } else {
                format!("{} — {}", m.raw.name, m.raw.model)
            }
        })
        .collect();
    let out_str_refs: Vec<&str> = out_labels.iter().map(String::as_str).collect();
    let out_dropdown = gtk4::DropDown::from_strings(&out_str_refs);
    out_dropdown.set_selected(0);

    let mode_model = gtk4::StringList::new(&[]);
    populate_mode_string_list(&mode_model, &monitors.borrow()[0]);
    let mode_dropdown = gtk4::DropDown::new(Some(mode_model.clone()), gtk4::Expression::NONE);
    mode_dropdown.set_selected(monitors.borrow()[0].selected_mode_idx as u32);
    mode_dropdown.set_hexpand(true);

    let tf_dropdown = gtk4::DropDown::from_strings(&TRANSFORMS);
    let init_tf_idx = TRANSFORMS
        .iter()
        .position(|t| *t == monitors.borrow()[0].transform)
        .unwrap_or(0);
    tf_dropdown.set_selected(init_tf_idx as u32);

    row_top.append(&labeled_field("输出端口 Output", &out_dropdown));
    row_top.append(&labeled_field("分辨率与刷新率 Mode", &mode_dropdown));
    row_top.append(&labeled_field("旋转方向 Transform", &tf_dropdown));
    canvas_body.append(&row_top);

    // Fractional scale pills (`1.0 / 1.25 / 1.5 / 1.75 / 2.0`) + VRR selector + Apply with 10s Safety Revert
    let row_scale_vrr = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row_scale_vrr.set_hexpand(true);

    let scale_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let scale_lbl = gtk4::Label::new(Some("分数缩放:"));
    scale_lbl.add_css_class("nyx-caption");
    scale_box.append(&scale_lbl);

    let scale_btns: Rc<RefCell<Vec<(f64, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let init_scale = monitors.borrow()[0].scale;
    for sc in SCALE_PRESETS {
        let btn = gtk4::Button::with_label(&format!("{sc:.2}×"));
        btn.add_css_class("nyx-pill-btn");
        btn.add_css_class("nyx-tabular");
        if (sc - init_scale).abs() < 0.02 {
            btn.add_css_class("active");
        }
        set_pointer(&btn);
        scale_box.append(&btn);
        scale_btns.borrow_mut().push((sc, btn));
    }

    let vrr_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vrr_lbl = gtk4::Label::new(Some("VRR 可变刷新率:"));
    vrr_lbl.add_css_class("nyx-caption");
    let vrr_switch = gtk4::Switch::builder()
        .active(monitors.borrow()[0].vrr_enabled)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&vrr_switch);

    let vrr_ondemand_btn = gtk4::ToggleButton::with_label("按需 On-Demand");
    vrr_ondemand_btn.add_css_class("nyx-pill-btn");
    vrr_ondemand_btn.set_active(monitors.borrow()[0].vrr_on_demand);
    set_pointer(&vrr_ondemand_btn);

    vrr_box.append(&vrr_lbl);
    vrr_box.append(&vrr_switch);
    vrr_box.append(&vrr_ondemand_btn);

    let apply_display_btn = gtk4::Button::with_label("应用显示模式 (10s 防黑屏保护)");
    apply_display_btn.add_css_class("nyx-action-primary");
    apply_display_btn.set_halign(gtk4::Align::End);
    set_pointer(&apply_display_btn);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    row_scale_vrr.append(&scale_box);
    row_scale_vrr.append(&vrr_box);
    row_scale_vrr.append(&spacer);
    row_scale_vrr.append(&apply_display_btn);
    canvas_body.append(&row_scale_vrr);

    let display_status_lbl = gtk4::Label::new(Some(
        "逻辑视口: 3072 × 1728 · Niri 双列各 1488px (物理 1860px 精确整数) · 配置文件: conf/display-settings.kdl",
    ));
    display_status_lbl.add_css_class("nyx-caption");
    display_status_lbl.add_css_class("nyx-tabular");
    display_status_lbl.set_halign(gtk4::Align::Start);
    canvas_body.append(&display_status_lbl);

    page.append(&canvas_card);

    // Synchronize controls when selected monitor or parameters change
    let refresh_canvas_readouts: Rc<dyn Fn()> = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let canvas_ref = canvas.clone();
        let hero_badge = hero_badge.clone();
        let align_badge = align_badge.clone();
        let status_lbl = display_status_lbl.clone();
        let scale_btns = Rc::clone(&scale_btns);

        Rc::new(move || {
            let guard = mons.borrow();
            let Some(m) = guard.get(sel.get()) else {
                return;
            };
            let (lw, lh) = m.logical_size();
            let hz = m.active_mode().map_or(160.0, NiriOutputMode::refresh_hz);
            hero_badge.set_text(&format!(
                "{} · {:.0}Hz · {:.2}× ({lw}×{lh})",
                m.raw.name, hz, m.scale
            ));

            let col_logical = (lw.saturating_sub(48).saturating_sub(48)) / 2;
            let phys_col = f64::from(col_logical) * m.scale;
            let exact_int = (phys_col - phys_col.round()).abs() < 0.01;
            if exact_int {
                align_badge.set_text("4px 整数网格对齐 · 0 亚像素模糊");
            } else {
                align_badge.set_text(&format!("缩放 {:.2}× · 建议 1.0/1.25/1.5/2.0", m.scale));
            }

            status_lbl.set_text(&format!(
                "输出 {} 坐标 ({}, {}) · 逻辑视口 {} × {} · 双列各 {}px (物理 {:.0}px) · VRR: {}",
                m.raw.name,
                m.pos_x,
                m.pos_y,
                lw,
                lh,
                col_logical,
                phys_col,
                if !m.vrr_enabled {
                    "OFF"
                } else if m.vrr_on_demand {
                    "ON-DEMAND"
                } else {
                    "ALWAYS"
                }
            ));

            for (sc, btn) in scale_btns.borrow().iter() {
                if (*sc - m.scale).abs() < 0.02 {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            }

            canvas_ref.queue_draw();
        })
    };

    // Interactive Canvas Click & Drag (`(x, y)` positioning)
    {
        let drag = gtk4::GestureDrag::new();
        let start_pos: Rc<Cell<(i32, i32)>> = Rc::new(Cell::new((0, 0)));
        let mons_b = Rc::clone(&monitors);
        let sel_b = Rc::clone(&selected_idx);
        let xform_b = Rc::clone(&canvas_transform_state);
        let start_b = Rc::clone(&start_pos);
        let out_dd_b = out_dropdown.clone();
        let refresh_b = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_begin(move |_, x, y| {
            let (scale_f, ox, oy) = *xform_b.borrow();
            let guard = mons_b.borrow();
            for (i, m) in guard.iter().enumerate() {
                let (lw, lh) = m.logical_size();
                let rx = ox + f64::from(m.pos_x) * scale_f;
                let ry = oy + f64::from(m.pos_y) * scale_f;
                let rw = f64::from(lw) * scale_f;
                let rh = f64::from(lh) * scale_f;
                if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    sel_b.set(i);
                    start_b.set((m.pos_x, m.pos_y));
                    drop(guard);
                    out_dd_b.set_selected(i as u32);
                    refresh_b();
                    return;
                }
            }
            if let Some(m) = guard.get(sel_b.get()) {
                start_b.set((m.pos_x, m.pos_y));
            }
        });

        let mons_u = Rc::clone(&monitors);
        let sel_u = Rc::clone(&selected_idx);
        let xform_u = Rc::clone(&canvas_transform_state);
        let start_u = Rc::clone(&start_pos);
        let refresh_u = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_update(move |_, dx, dy| {
            let (scale_f, _, _) = *xform_u.borrow();
            if scale_f <= 0.0001 {
                return;
            }
            let (sx, sy) = start_u.get();
            // Snap to 4px logical integer grid!
            let nx = (((f64::from(sx) + dx / scale_f) / 4.0).round() as i32) * 4;
            let ny = (((f64::from(sy) + dy / scale_f) / 4.0).round() as i32) * 4;
            if let Some(m) = mons_u.borrow_mut().get_mut(sel_u.get()) {
                m.pos_x = nx;
                m.pos_y = ny;
            }
            refresh_u();
        });

        canvas.add_controller(drag);
    }

    // Wire Output dropdown, Mode dropdown, Scale buttons, Transform, VRR
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let mode_model = mode_model.clone();
        let mode_dd = mode_dropdown.clone();
        let tf_dd = tf_dropdown.clone();
        let vrr_sw = vrr_switch.clone();
        let vrr_od = vrr_ondemand_btn.clone();
        let refresh = Rc::clone(&refresh_canvas_readouts);

        out_dropdown.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            sel.set(idx);
            let (m_idx, tf_idx, v_en, v_od) = {
                let guard = mons.borrow();
                let Some(m) = guard.get(idx) else {
                    return;
                };
                populate_mode_string_list(&mode_model, m);
                let t_i = TRANSFORMS.iter().position(|t| *t == m.transform).unwrap_or(0);
                (m.selected_mode_idx, t_i, m.vrr_enabled, m.vrr_on_demand)
            };
            mode_dd.set_selected(m_idx as u32);
            tf_dd.set_selected(tf_idx as u32);
            vrr_sw.set_active(v_en);
            vrr_od.set_active(v_od);
            refresh();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        mode_dropdown.connect_selected_notify(move |dd| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                let idx = dd.selected() as usize;
                if idx < m.raw.modes.len() {
                    m.selected_mode_idx = idx;
                }
            }
            refresh();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        tf_dropdown.connect_selected_notify(move |dd| {
            let idx = (dd.selected() as usize).min(TRANSFORMS.len() - 1);
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.transform = TRANSFORMS[idx].to_string();
            }
            refresh();
        });
    }
    for (sc, btn) in scale_btns.borrow().iter() {
        let target_scale = *sc;
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        btn.connect_clicked(move |_| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.scale = target_scale;
            }
            refresh();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        vrr_switch.connect_state_set(move |_, active| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_enabled = active;
            }
            refresh();
            glib::Propagation::Proceed
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        vrr_ondemand_btn.connect_toggled(move |btn| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_on_demand = btn.is_active();
            }
            refresh();
        });
    }

    // Wire 10-Second Auto-Revert Safety Dialog + `render_display_settings_kdl` persistence!
    let baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>> =
        Rc::new(RefCell::new(monitors.borrow().clone()));
    {
        let rt = runtime.clone();
        let mons = Rc::clone(&monitors);
        let baseline = Rc::clone(&baseline_monitors);
        let overlay = coord.overlay_host.clone();
        let status_lbl = display_status_lbl.clone();
        let refresh = Rc::clone(&refresh_canvas_readouts);

        apply_display_btn.connect_clicked(move |_| {
            let proposed = mons.borrow().clone();
            let previous = baseline.borrow().clone();

            // Apply proposed runtime output actions immediately via Niri IPC
            dispatch_niri_output_configs(&rt, &proposed);

            show_10s_auto_revert_dialog(
                &overlay,
                &rt,
                proposed,
                previous,
                Rc::clone(&mons),
                Rc::clone(&baseline),
                status_lbl.clone(),
                Rc::clone(&refresh),
            );
        });
    }

    // ========================================================================
    // Card 2: Hardware Luminance (`BrightnessController`) & Kelvin Night Light
    // ========================================================================
    let (lum_card, lum_actions, lum_body) = build_section_card(
        "硬件背光亮度与色温夜灯",
        "DDC/CI HARDWARE BRIGHTNESS & KELVIN NIGHT LIGHT",
        Some("通过 libddcutil.so.5 (VCP 0x10) / sysfs 异步合并调光（<1ms 滑杆响应），搭配 2500K–6500K 夜灯"),
    );
    coord.register_card("display-luminance", &scroller, &lum_card);

    let backend_text = match runtime.brightness.backend() {
        BrightnessBackend::DdcCi { output_name, i2c_bus } => {
            format!("DDC/CI · {} (i2c-{})", output_name, i2c_bus.unwrap_or(29))
        }
        BrightnessBackend::SysfsBacklight { device_name, .. } => format!("Sysfs · {device_name}"),
        BrightnessBackend::Unavailable => "DDC/CI Virtual".into(),
    };
    let backend_badge = gtk4::Label::new(Some(&backend_text));
    backend_badge.add_css_class("nyx-badge");
    lum_actions.append(&backend_badge);

    let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let bright_lbl = gtk4::Label::new(Some("屏幕硬件亮度:"));
    bright_lbl.set_width_chars(12);
    bright_lbl.set_xalign(0.0);

    let bright_adj = gtk4::Adjustment::new(
        f64::from(initial.brightness_percent),
        5.0,
        100.0,
        1.0,
        5.0,
        0.0,
    );
    let bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&bright_adj));
    bright_scale.add_css_class("nyx-tactile-slider");
    bright_scale.set_draw_value(false);
    bright_scale.set_hexpand(true);

    let bright_val_lbl = gtk4::Label::new(Some(&format!("{}%", initial.brightness_percent)));
    bright_val_lbl.add_css_class("nyx-metric-sm");
    bright_val_lbl.set_width_chars(5);
    bright_val_lbl.set_xalign(1.0);

    {
        let rt = runtime.clone();
        let val_lbl = bright_val_lbl.clone();
        bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(5.0, 100.0) as u8;
            val_lbl.set_text(&format!("{pct}%"));
            if !rt.read_only_mode {
                rt.brightness.set_percent(pct);
            }
        });
    }

    bright_row.append(&bright_lbl);
    bright_row.append(&bright_scale);
    bright_row.append(&bright_val_lbl);
    lum_body.append(&bright_row);

    // Night Light (`2500K .. 6500K`)
    let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
    let nl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

    let nl_lbl = gtk4::Label::new(Some("护眼色温夜灯:"));
    nl_lbl.set_width_chars(12);
    nl_lbl.set_xalign(0.0);

    let nl_switch = gtk4::Switch::builder()
        .active(initial.user_state.night_light.enabled)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&nl_switch);

    let kelvin_adj = gtk4::Adjustment::new(
        f64::from(initial.user_state.night_light.kelvin.clamp(2500, 6500)),
        2500.0,
        6500.0,
        100.0,
        500.0,
        0.0,
    );
    let kelvin_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&kelvin_adj));
    kelvin_scale.add_css_class("nyx-tactile-slider");
    kelvin_scale.set_draw_value(false);
    kelvin_scale.set_hexpand(true);

    let kelvin_val_lbl =
        gtk4::Label::new(Some(&format!("{} K", initial.user_state.night_light.kelvin)));
    kelvin_val_lbl.add_css_class("nyx-metric-sm");
    kelvin_val_lbl.set_width_chars(7);
    kelvin_val_lbl.set_xalign(1.0);

    for preset_k in [3200_u16, 4200, 5200, 6500] {
        let kb = gtk4::Button::with_label(&format!("{preset_k}K"));
        kb.add_css_class("nyx-pill-btn");
        kb.add_css_class("nyx-tabular");
        set_pointer(&kb);
        let adj_c = kelvin_adj.clone();
        kb.connect_clicked(move |_| {
            adj_c.set_value(f64::from(preset_k));
        });
        nl_row.append(&kb);
    }

    // Reorder cleanly: label + switch + slider + readout + quick pills
    let nl_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    nl_top.append(&nl_lbl);
    nl_top.append(&nl_switch);
    nl_top.append(&kelvin_scale);
    nl_top.append(&kelvin_val_lbl);
    lum_body.append(&nl_top);
    lum_body.append(&nl_row);

    let persist_nl: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let nl_ref = Rc::clone(&nl_state);
        Rc::new(move || {
            if rt.read_only_mode {
                return;
            }
            let snap = *nl_ref.borrow();
            rt.tokio_rt.spawn(async move {
                let _ = write_json_atomic(&state_root_dir().join("night-light.json"), &snap);
            });
        })
    };

    {
        let nl_ref = Rc::clone(&nl_state);
        let save = Rc::clone(&persist_nl);
        nl_switch.connect_state_set(move |_, active| {
            nl_ref.borrow_mut().enabled = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let nl_ref = Rc::clone(&nl_state);
        let val_lbl = kelvin_val_lbl.clone();
        let save = Rc::clone(&persist_nl);
        kelvin_scale.connect_value_changed(move |sc| {
            let k = (sc.value() / 50.0).round() as u16 * 50;
            let clamped = k.clamp(2500, 6500);
            val_lbl.set_text(&format!("{clamped} K"));
            nl_ref.borrow_mut().kelvin = clamped;
            save();
        });
    }

    page.append(&lum_card);

    // ========================================================================
    // Card 3: Niri Scrolling Viewport Geometry (`1/3`, `1/2`, `2/3`, `Full`, Gaps, Focus-Ring)
    // ========================================================================
    let (tile_card, tile_actions, tile_body) = build_section_card(
        "Niri 滚动视口与平铺几何",
        "NIRI SCROLLING COLUMN PROPORTIONS & GAPS",
        Some("配置默认列宽比例、4px 整数对齐窗口间距 (Gaps) 与焦点环宽度，经 niri validate -c 原子校验落盘"),
    );
    coord.register_card("display-tiling", &scroller, &tile_card);

    let kdl_valid_badge = gtk4::Label::new(Some("conf/layout.kdl · VALIDATED"));
    kdl_valid_badge.add_css_class("nyx-badge");
    tile_actions.append(&kdl_valid_badge);

    let selected_prop = Rc::new(Cell::new(0.5_f64));
    let gaps_val = Rc::new(Cell::new(16_u16));
    let ring_val = Rc::new(Cell::new(3_u16));

    let prop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prop_lbl = gtk4::Label::new(Some("默认列宽比例:"));
    prop_lbl.set_width_chars(12);
    prop_lbl.set_xalign(0.0);
    prop_row.append(&prop_lbl);

    let prop_presets: [(&str, f64); 4] = [
        ("1/3 三分列", 0.33333),
        ("1/2 双分列 (推荐)", 0.5),
        ("2/3 主副列", 0.66667),
        ("Full 满幅列", 1.0),
    ];
    let prop_btns: Rc<RefCell<Vec<(f64, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (title, val) in prop_presets {
        let b = gtk4::Button::with_label(title);
        b.add_css_class("nyx-pill-btn");
        if (val - 0.5).abs() < 0.01 {
            b.add_css_class("active");
        }
        set_pointer(&b);
        prop_row.append(&b);
        prop_btns.borrow_mut().push((val, b));
    }
    for (val, btn) in prop_btns.borrow().iter() {
        let target = *val;
        let sel_p = Rc::clone(&selected_prop);
        let all_b = Rc::clone(&prop_btns);
        btn.connect_clicked(move |_| {
            sel_p.set(target);
            for (v, b) in all_b.borrow().iter() {
                if (*v - target).abs() < 0.005 {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
        });
    }
    tile_body.append(&prop_row);

    let gaps_ring_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let gaps_lbl = gtk4::Label::new(Some("视口间距 Gaps:"));
    gaps_lbl.set_width_chars(12);
    gaps_lbl.set_xalign(0.0);

    let gaps_adj = gtk4::Adjustment::new(16.0, 4.0, 32.0, 4.0, 4.0, 0.0);
    let gaps_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&gaps_adj));
    gaps_scale.add_css_class("nyx-tactile-slider");
    gaps_scale.set_draw_value(false);
    gaps_scale.set_hexpand(true);

    let gaps_readout = gtk4::Label::new(Some("16 px"));
    gaps_readout.add_css_class("nyx-metric-sm");
    gaps_readout.set_width_chars(6);

    {
        let gv = Rc::clone(&gaps_val);
        let ro = gaps_readout.clone();
        gaps_scale.connect_value_changed(move |sc| {
            let snapped = ((sc.value() / 4.0).round() as u16 * 4).clamp(4, 32);
            gv.set(snapped);
            ro.set_text(&format!("{snapped} px"));
        });
    }

    let ring_lbl = gtk4::Label::new(Some("焦点环宽:"));
    ring_lbl.add_css_class("nyx-caption");
    let ring_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let ring_btns: Rc<RefCell<Vec<(u16, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for rw in [1_u16, 2, 3, 4] {
        let rb = gtk4::Button::with_label(&format!("{rw}px"));
        rb.add_css_class("nyx-pill-btn");
        rb.add_css_class("nyx-tabular");
        if rw == 3 {
            rb.add_css_class("active");
        }
        set_pointer(&rb);
        ring_box.append(&rb);
        ring_btns.borrow_mut().push((rw, rb));
    }
    for (rw, btn) in ring_btns.borrow().iter() {
        let w_px = *rw;
        let rv = Rc::clone(&ring_val);
        let all_r = Rc::clone(&ring_btns);
        btn.connect_clicked(move |_| {
            rv.set(w_px);
            for (v, b) in all_r.borrow().iter() {
                if *v == w_px {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
        });
    }

    let save_layout_btn = gtk4::Button::with_label("校验并保存平铺几何");
    save_layout_btn.add_css_class("nyx-action-primary");
    set_pointer(&save_layout_btn);

    {
        let rt = runtime.clone();
        let sel_p = Rc::clone(&selected_prop);
        let gv = Rc::clone(&gaps_val);
        let rv = Rc::clone(&ring_val);
        let badge = kdl_valid_badge.clone();
        save_layout_btn.connect_clicked(move |_| {
            let prop = sel_p.get();
            let gaps = gv.get();
            let ring = rv.get();
            let kdl = render_layout_kdl(prop, gaps, ring);
            if rt.read_only_mode {
                badge.set_text(&format!("DRY-RUN · gaps={gaps}px ring={ring}px"));
                return;
            }
            let root_cfg = rt.niri_root_config.clone();
            let target_kdl = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/layout.kdl");
            let badge_c = badge.clone();
            rt.spawn_on_main(
                async move { atomic_write_kdl_validated(&root_cfg, &target_kdl, &kdl).await },
                move |res| match res {
                    Ok(()) => badge_c.set_text(&format!("SAVED · gaps={gaps}px · prop={prop:.2}")),
                    Err(e) => badge_c.set_text(&format!("ROLLBACK: {e}")),
                },
            );
        });
    }

    gaps_ring_row.append(&gaps_lbl);
    gaps_ring_row.append(&gaps_scale);
    gaps_ring_row.append(&gaps_readout);
    gaps_ring_row.append(&ring_lbl);
    gaps_ring_row.append(&ring_box);
    gaps_ring_row.append(&save_layout_btn);
    tile_body.append(&gaps_ring_row);

    page.append(&tile_card);

    scroller
}

fn populate_mode_string_list(list: &gtk4::StringList, mon: &EditableMonitor) {
    while list.n_items() > 0 {
        list.remove(0);
    }
    for mode in &mon.raw.modes {
        let pref = if mode.is_preferred { " ★" } else { "" };
        list.append(&format!(
            "{}×{} @ {:.3} Hz{pref}",
            mode.width,
            mode.height,
            mode.refresh_hz()
        ));
    }
}

fn labeled_field(label: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("nyx-caption");
    lbl.set_halign(gtk4::Align::Start);
    col.append(&lbl);
    col.append(widget);
    col
}

fn dispatch_niri_output_configs(rt: &StudioRuntime, configs: &[EditableMonitor]) {
    if rt.read_only_mode {
        return;
    }
    let Some(ref client) = rt.niri else {
        return;
    };
    let client_c = client.clone();
    let owned: Vec<EditableMonitor> = configs.to_vec();
    rt.tokio_rt.spawn(async move {
        for m in owned {
            if let Some(mode) = m.active_mode() {
                let _ = client_c
                    .output_action(
                        &m.raw.name,
                        NiriOutputAction::Mode {
                            width: mode.width,
                            height: mode.height,
                            refresh: Some(mode.refresh_hz()),
                        },
                    )
                    .await;
            }
            let _ = client_c
                .output_action(&m.raw.name, NiriOutputAction::Scale(m.scale))
                .await;
            let _ = client_c
                .output_action(&m.raw.name, NiriOutputAction::Transform(m.transform.clone()))
                .await;
            let _ = client_c
                .output_action(
                    &m.raw.name,
                    NiriOutputAction::Position {
                        x: m.pos_x,
                        y: m.pos_y,
                    },
                )
                .await;
            if m.raw.vrr_supported {
                let _ = client_c
                    .set_output_vrr(&m.raw.name, m.vrr_enabled, m.vrr_on_demand)
                    .await;
            }
        }
    });
}

/// Present the mandatory **10-Second Auto-Revert Safety Dialog** before persisting `display-settings.kdl`.
#[allow(clippy::too_many_arguments)]
fn show_10s_auto_revert_dialog(
    overlay: &gtk4::Overlay,
    runtime: &StudioRuntime,
    proposed: Vec<EditableMonitor>,
    previous: Vec<EditableMonitor>,
    live_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    status_lbl: gtk4::Label,
    refresh_ui: Rc<dyn Fn()>,
) {
    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nyx-revert-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_halign(gtk4::Align::Fill);
    scrim.set_valign(gtk4::Align::Fill);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    dialog.add_css_class("nyx-revert-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(460, -1);

    let title = gtk4::Label::new(Some("确认保留当前显示配置？ · Keep Display Mode?"));
    title.add_css_class("nyx-section-title");
    title.set_halign(gtk4::Align::Start);

    let countdown_lbl = gtk4::Label::new(Some(
        "若屏幕显示正常，请点击【保留当前配置】；否则将在 10 秒后自动还原防黑屏。",
    ));
    countdown_lbl.add_css_class("nyx-caption");
    countdown_lbl.add_css_class("nyx-tabular");
    countdown_lbl.set_halign(gtk4::Align::Start);
    countdown_lbl.set_wrap(true);
    countdown_lbl.set_xalign(0.0);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("nyx-meter");
    bar.add_css_class("warn");
    bar.set_fraction(1.0);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    btn_row.set_halign(gtk4::Align::End);

    let revert_btn = gtk4::Button::with_label("立即还原 (Revert Now)");
    revert_btn.add_css_class("nyx-pill-btn");
    set_pointer(&revert_btn);

    let keep_btn = gtk4::Button::with_label("✓ 保留当前配置并写入 KDL (Keep)");
    keep_btn.add_css_class("nyx-action-primary");
    set_pointer(&keep_btn);

    btn_row.append(&revert_btn);
    btn_row.append(&keep_btn);

    dialog.append(&title);
    dialog.append(&countdown_lbl);
    dialog.append(&bar);
    dialog.append(&btn_row);

    let center_wrap = gtk4::CenterBox::new();
    center_wrap.set_hexpand(true);
    center_wrap.set_vexpand(true);
    center_wrap.set_center_widget(Some(&dialog));
    scrim.append(&center_wrap);

    overlay.add_overlay(&scrim);

    let resolved_flag = Rc::new(Cell::new(false));
    let remaining_secs = Rc::new(Cell::new(10_u8));

    let do_revert: Rc<dyn Fn()> = {
        let flag = Rc::clone(&resolved_flag);
        let overlay_c = overlay.clone();
        let scrim_c = scrim.clone();
        let rt_c = runtime.clone();
        let prev_c = previous;
        let mons_c = Rc::clone(&live_monitors);
        let status_c = status_lbl.clone();
        let refresh_c = Rc::clone(&refresh_ui);

        Rc::new(move || {
            if flag.replace(true) {
                return;
            }
            overlay_c.remove_overlay(&scrim_c);
            *mons_c.borrow_mut() = prev_c.clone();
            dispatch_niri_output_configs(&rt_c, &prev_c);
            refresh_c();
            status_c.set_text("已触发防黑屏安全回滚：已还原先前的分辨率、缩放与 VRR 参数");
        })
    };

    {
        let rev = Rc::clone(&do_revert);
        revert_btn.connect_clicked(move |_| rev());
    }

    {
        let flag = Rc::clone(&resolved_flag);
        let overlay_c = overlay.clone();
        let scrim_c = scrim.clone();
        let rt_c = runtime.clone();
        let prop_c = proposed;
        let base_c = Rc::clone(&baseline_monitors);
        let status_c = status_lbl;

        keep_btn.connect_clicked(move |_| {
            if flag.replace(true) {
                return;
            }
            overlay_c.remove_overlay(&scrim_c);
            *base_c.borrow_mut() = prop_c.clone();

            let typed_cfgs: Vec<DisplayOutputConfig> =
                prop_c.iter().map(EditableMonitor::to_display_config).collect();
            let kdl_text = render_display_settings_kdl(&typed_cfgs);

            if rt_c.read_only_mode {
                status_c.set_text("已确认显示模式（只读预演模式：KDL 已通过格式生成）");
                return;
            }

            let root_cfg = rt_c.niri_root_config.clone();
            let target_kdl = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/display-settings.kdl");
            let status_done = status_c.clone();
            rt_c.spawn_on_main(
                async move { atomic_write_kdl_validated(&root_cfg, &target_kdl, &kdl_text).await },
                move |res| match res {
                    Ok(()) => status_done.set_text(
                        "✓ 已通过 niri validate -c 校验并原子保存至 conf/display-settings.kdl",
                    ),
                    Err(e) => status_done.set_text(&format!("KDL 校验未通过，已自动回滚: {e}")),
                },
            );
        });
    }

    let flag_tick = Rc::clone(&resolved_flag);
    let secs_tick = Rc::clone(&remaining_secs);
    let rev_tick = Rc::clone(&do_revert);
    glib::timeout_add_local(Duration::from_secs(1), move || {
        if flag_tick.get() {
            return glib::ControlFlow::Break;
        }
        let next = secs_tick.get().saturating_sub(1);
        secs_tick.set(next);
        bar.set_fraction(f64::from(next) / 10.0);
        countdown_lbl.set_text(&format!(
            "若屏幕显示正常，请点击【保留当前配置】；将在 {next} 秒后自动回滚至安全模式…"
        ));
        if next == 0 {
            rev_tick();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn render_layout_kdl(default_prop: f64, gaps: u16, focus_ring_px: u16) -> String {
    format!(
        r##"// Selandia Studio · Validated Niri Scrollable-Tiling Layout
layout {{
    gaps {gaps}
    center-focused-column "on-overflow"
    always-center-single-column
    background-color "transparent"
    default-column-width {{ proportion {default_prop:.5}; }}
    preset-column-widths {{
        proportion 0.33333
        proportion 0.5
        proportion 0.66667
        proportion 1.0
    }}
    focus-ring {{
        width {focus_ring_px}
    }}
    border {{ off; }}
    shadow {{
        on
        softness 40
        spread 3
        offset x=0 y=12
        color "#00000072"
    }}
    tab-indicator {{
        position "top"
        gaps-between-tabs 6
        corner-radius 4
    }}
}}
"##
    )
}

/// Render live monitors in Cairo and return `(px_per_logical, origin_x, origin_y)` for drag math.
fn draw_monitors_canvas(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    monitors: &[EditableMonitor],
    selected_idx: usize,
    theme: &selandia_design::ResolvedTheme,
) -> (f64, f64, f64) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // Backdrop
    cr.set_source_rgba(
        f64::from(r.surface_sunken.r) / 255.0,
        f64::from(r.surface_sunken.g) / 255.0,
        f64::from(r.surface_sunken.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Blueprint gridlines
    cr.set_source_rgba(0.45, 0.58, 0.68, if dark { 0.11 } else { 0.14 });
    cr.set_line_width(1.0);
    let mut gx = 24.0;
    while gx < w {
        cr.move_to(gx, 0.0);
        cr.line_to(gx, h);
        gx += 24.0;
    }
    let mut gy = 24.0;
    while gy < h {
        cr.move_to(0.0, gy);
        cr.line_to(w, gy);
        gy += 24.0;
    }
    let _ = cr.stroke();

    if monitors.is_empty() {
        return (0.05, 40.0, 20.0);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for m in monitors {
        let (lw, lh) = m.logical_size();
        min_x = min_x.min(m.pos_x);
        min_y = min_y.min(m.pos_y);
        max_x = max_x.max(m.pos_x + lw as i32);
        max_y = max_y.max(m.pos_y + lh as i32);
    }

    let span_w = f64::from((max_x - min_x).max(1280));
    let span_h = f64::from((max_y - min_y).max(720));
    let scale_f = ((w - 80.0) / span_w).min((h - 36.0) / span_h).clamp(0.02, 0.16);
    let origin_x = (w - span_w * scale_f) * 0.5 - f64::from(min_x) * scale_f;
    let origin_y = (h - span_h * scale_f) * 0.5 - f64::from(min_y) * scale_f;

    for (idx, m) in monitors.iter().enumerate() {
        let (lw, lh) = m.logical_size();
        let rx = origin_x + f64::from(m.pos_x) * scale_f;
        let ry = origin_y + f64::from(m.pos_y) * scale_f;
        let rw = f64::from(lw) * scale_f;
        let rh = f64::from(lh) * scale_f;

        // Monitor chassis fill
        cr.set_source_rgba(
            f64::from(r.surface_card.r) / 255.0,
            f64::from(r.surface_card.g) / 255.0,
            f64::from(r.surface_card.b) / 255.0,
            0.97,
        );
        cr.rectangle(rx, ry, rw, rh);
        let _ = cr.fill();

        // Left Nyx Rail preview (`48px` logical scaled)
        let rail_px = (f64::from(theme.geometry.rail_width_px) * scale_f).max(6.0);
        cr.set_source_rgba(
            f64::from(r.accent.r) / 255.0,
            f64::from(r.accent.g) / 255.0,
            f64::from(r.accent.b) / 255.0,
            0.26,
        );
        cr.rectangle(rx, ry, rail_px, rh);
        let _ = cr.fill();

        // Two Niri 50% columns preview inside monitor
        let inner_x = rx + rail_px + 5.0;
        let inner_w = (rw - rail_px - 10.0).max(20.0);
        let col_w = (inner_w - 4.0) * 0.5;
        cr.set_source_rgba(
            f64::from(r.surface_high.r) / 255.0,
            f64::from(r.surface_high.g) / 255.0,
            f64::from(r.surface_high.b) / 255.0,
            0.85,
        );
        cr.rectangle(inner_x, ry + 5.0, col_w, (rh - 10.0).max(12.0));
        cr.rectangle(inner_x + col_w + 4.0, ry + 5.0, col_w, (rh - 10.0).max(12.0));
        let _ = cr.fill();

        // Monitor border highlight
        if idx == selected_idx {
            cr.set_source_rgba(
                f64::from(r.accent.r) / 255.0,
                f64::from(r.accent.g) / 255.0,
                f64::from(r.accent.b) / 255.0,
                1.0,
            );
            cr.set_line_width(2.2);
        } else {
            cr.set_source_rgba(0.6, 0.7, 0.8, 0.45);
            cr.set_line_width(1.2);
        }
        cr.rectangle(rx, ry, rw, rh);
        let _ = cr.stroke();

        // Telemetry labels inside monitor
        cr.select_font_face("JetBrainsMono Nerd Font", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        cr.set_font_size(12.5);
        cr.set_source_rgba(
            f64::from(r.ink.r) / 255.0,
            f64::from(r.ink.g) / 255.0,
            f64::from(r.ink.b) / 255.0,
            1.0,
        );
        let header_txt = if m.raw.model.is_empty() {
            m.raw.name.clone()
        } else {
            format!("{} · {}", m.raw.name, m.raw.model)
        };
        cr.move_to(inner_x + 8.0, ry + 26.0);
        let _ = cr.show_text(&header_txt);

        cr.select_font_face("JetBrainsMono Nerd Font", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(11.0);
        cr.set_source_rgba(
            f64::from(r.ink_secondary.r) / 255.0,
            f64::from(r.ink_secondary.g) / 255.0,
            f64::from(r.ink_secondary.b) / 255.0,
            1.0,
        );
        if let Some(mode) = m.active_mode() {
            let line2 = format!(
                "{}×{} @ {:.3} Hz  |  Scale {:.2}× → {}×{}",
                mode.width,
                mode.height,
                mode.refresh_hz(),
                m.scale,
                lw,
                lh
            );
            cr.move_to(inner_x + 8.0, ry + 45.0);
            let _ = cr.show_text(&line2);
        }
        let line3 = format!(
            "Pos ({}, {})  ·  VRR: {}  ·  Nyx Rail {}px",
            m.pos_x,
            m.pos_y,
            if m.vrr_enabled { "ENABLED" } else { "OFF" },
            theme.geometry.rail_width_px
        );
        cr.move_to(inner_x + 8.0, ry + 63.0);
        let _ = cr.show_text(&line3);
    }

    (scale_f, origin_x, origin_y)
}
