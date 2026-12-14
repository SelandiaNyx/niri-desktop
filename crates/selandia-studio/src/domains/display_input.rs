//! Domain 3 — Display & Input Devices (`StudioTab::DisplayInput`):
//! - Interactive Cairo Multi-Monitor Spatial Canvas (resolution, refresh rate, scale, VRR, 10s safety revert)
//! - Hardware Brightness (`BrightnessController` `DDC/CI` / `sysfs`) & Kelvin Night Light (`2500K..6500K`)
//! - Niri Scrolling Layout & Animations (`DesktopSettingsKdl` validated via `niri validate -c`)
//! - Keyboard Repeat, XKB Layout, Mouse, Touchpad (`InputSettingsKdl`) & `Fcitx5` preferences launcher
//! - Hardware Lighting & Peripherals (`selandia_rgb` ENE MS-ARGB `0cf2:7750` & Razer DeathAdder V3 HyperSpeed `1532:00c5`)
//! - Default Applications (`xdg-mime` across all 6 `DefaultAppRole`s)

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_rgb::{
    AccessStatus, BatteryStatus, DpiPair, EneArgbController, EneArgbPlan, HidrawDevice,
    HidrawDeviceInfo, KnownDriver, MouseStatus, PollingRate, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS, RazerMouseController, RgbColor, RgbError, RgbMode,
    ThemeRgbColors, find_ene_ms_argb_device, find_razer_control_device, load_active_theme_colors,
    probe_hidraw_devices,
};
use selandia_sys::{
    BrightnessBackend, DefaultAppRole, DesktopAppEntry, DesktopSettingsKdl, DisplayOutputConfig,
    InputSettingsKdl, NiriAction, NiriClient, NiriLogicalOutput, NiriOutput, NiriOutputAction,
    NiriOutputMode, atomic_write_kdl_validated, render_display_settings_kdl, set_default_app,
    state_root_dir,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, create_domain_scroller,
    labeled_field, make_pill_button, safe_icon, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{default_app_role_copy, format_desktop_app_label};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const SCALE_PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const TRANSFORM_SLUGS: [&str; 4] = ["normal", "90", "180", "270"];
const XKB_CODES: [&str; 5] = ["us", "us(intl)", "gb", "de", "jp"];
const RAZER_DPI_PRESETS: [u16; 5] = [400, 800, 1600, 3200, 6400];
const DEFAULT_ENE_ARGB_LEDS: u8 = 16;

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
        let selected_mode_idx = out
            .current_mode
            .unwrap_or(0)
            .min(out.modes.len().saturating_sub(1));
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
            vrr_enabled: out.vrr_enabled,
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
            if is_quarter_turn_transform(&self.transform) {
                (lh, lw)
            } else {
                (lw, lh)
            }
        } else if let Some(ref l) = self.raw.logical {
            (l.width, l.height)
        } else if is_quarter_turn_transform(&self.transform) {
            (1080, 1920)
        } else {
            (1920, 1080)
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

fn is_quarter_turn_transform(transform: &str) -> bool {
    matches!(
        transform.trim().to_ascii_lowercase().as_str(),
        "90" | "270" | "flipped-90" | "flipped-270"
    )
}

fn fallback_preview_output() -> NiriOutput {
    NiriOutput {
        name: "Display-1".into(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: Some([530, 300]),
        modes: vec![
            NiriOutputMode {
                width: 1920,
                height: 1080,
                refresh_rate: 60_000,
                is_preferred: true,
            },
        ],
        current_mode: Some(0),
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
            transform: "normal".into(),
        }),
    }
}

pub fn build_display_input_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let raw_outputs = if initial.niri_outputs.is_empty() {
        vec![fallback_preview_output()]
    } else {
        initial.niri_outputs.clone()
    };
    let monitors: Rc<RefCell<Vec<EditableMonitor>>> = Rc::new(RefCell::new(
        raw_outputs
            .into_iter()
            .map(EditableMonitor::from_niri)
            .collect(),
    ));
    let selected_idx = Rc::new(Cell::new(0_usize));

    let first_summary = {
        let guard = monitors.borrow();
        let m = &guard[0];
        let (lw, lh) = m.logical_size();
        let hz = m.active_mode().map_or(60.0, NiriOutputMode::refresh_hz);
        format!("{} · {:.0}Hz · {:.2}x ({lw}x{lh})", m.raw.name, hz, m.scale)
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "显示、外设与默认应用", "DISPLAYS, INPUT & DEFAULTS"),
        tr(loc, "显示与输入设备", "Displays & Input"),
        tr(
            loc,
            "管理多显示器拓扑、高刷缩放与 VRR、硬件亮度夜灯、滚动平铺参数、键鼠触控板及默认应用。",
            "Configure multi-monitor layout, refresh rate, fractional scaling, VRR, night light, scrolling tiling, input devices, and default apps.",
        ),
        &first_summary,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Interactive Multi-Monitor Spatial Canvas + 10s Auto-Revert
    // ========================================================================
    let (canvas_card, canvas_actions, canvas_body) = build_section_card(
        tr(loc, "多显示器排列与显示模式", "Multi-Monitor Layout & Display Mode"),
        Some(tr(
            loc,
            "拖拽屏幕调整多屏坐标，配置分辨率、刷新率、分数缩放与 VRR，应用时具备 10 秒防黑屏自动回退保护。",
            "Drag displays to position logical coordinates, set resolution, scale, and VRR with a 10-second safety auto-revert.",
        )),
    );
    coord.register_card("display-canvas", &scroller, &canvas_card);

    let align_badge = gtk4::Label::new(Some(tr(
        loc,
        "4px 整数网格对齐",
        "4px Integer Grid Aligned",
    )));
    align_badge.add_css_class("nyx-badge");
    align_badge.add_css_class("nyx-badge-ok");
    canvas_actions.append(&align_badge);

    let canvas_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    canvas_frame.add_css_class("nyx-canvas-frame");
    let canvas = gtk4::DrawingArea::builder()
        .content_width(740)
        .content_height(180)
        .hexpand(true)
        .build();

    let canvas_transform_state: Rc<RefCell<(f64, f64, f64)>> =
        Rc::new(RefCell::new((0.05, 40.0, 24.0)));

    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let rt_draw = runtime.clone();
        let xform_ref = Rc::clone(&canvas_transform_state);
        canvas.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_draw.theme_state.borrow();
            let list = mons.borrow();
            let xform = draw_monitors_canvas(
                cr,
                f64::from(w),
                f64::from(h),
                &list,
                sel.get(),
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

    let row_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row_top.set_hexpand(true);

    let out_labels: Vec<String> = monitors
        .borrow()
        .iter()
        .map(|m| m.raw.name.clone())
        .collect();
    let out_refs: Vec<&str> = out_labels.iter().map(String::as_str).collect();
    let out_dropdown = gtk4::DropDown::from_strings(&out_refs);
    out_dropdown.set_selected(0);
    out_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择要配置的物理显示器接口",
        "Select physical monitor output to configure",
    )));
    set_pointer(&out_dropdown);

    let mode_model = gtk4::StringList::new(&[]);
    populate_mode_string_list(&mode_model, &monitors.borrow()[0]);
    let mode_dropdown = gtk4::DropDown::new(Some(mode_model.clone()), gtk4::Expression::NONE);
    mode_dropdown.set_selected(monitors.borrow()[0].selected_mode_idx as u32);
    mode_dropdown.set_hexpand(true);
    mode_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择分辨率与最高支持刷新率模式",
        "Select resolution and refresh rate mode",
    )));
    set_pointer(&mode_dropdown);

    let tf_labels = [
        tr(loc, "标准横向", "Normal"),
        tr(loc, "顺时针 90°", "Rotate 90°"),
        tr(loc, "翻转 180°", "Rotate 180°"),
        tr(loc, "顺时针 270°", "Rotate 270°"),
    ];
    let tf_dropdown = gtk4::DropDown::from_strings(&tf_labels);
    let init_tf_idx = TRANSFORM_SLUGS
        .iter()
        .position(|t| *t == monitors.borrow()[0].transform)
        .unwrap_or(0);
    tf_dropdown.set_selected(init_tf_idx as u32);
    tf_dropdown.set_tooltip_text(Some(tr(
        loc,
        "设置屏幕旋转方向",
        "Set display rotation orientation",
    )));
    set_pointer(&tf_dropdown);

    row_top.append(&labeled_field(tr(loc, "显示器接口", "Output"), &out_dropdown));
    row_top.append(&labeled_field(
        tr(loc, "分辨率与刷新率", "Resolution & Refresh"),
        &mode_dropdown,
    ));
    row_top.append(&labeled_field(tr(loc, "屏幕旋转", "Rotation"), &tf_dropdown));
    canvas_body.append(&row_top);

    let row_scale_vrr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row_scale_vrr.set_hexpand(true);

    let scale_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let scale_lbl = gtk4::Label::new(Some(tr(loc, "缩放：", "Scale:")));
    scale_lbl.add_css_class("nyx-caption");
    scale_box.append(&scale_lbl);

    let scale_btns: Rc<RefCell<Vec<(f64, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let init_scale = monitors.borrow()[0].scale;
    for sc in SCALE_PRESETS {
        let btn = make_pill_button(&format!("{sc:.2}x"), (sc - init_scale).abs() < 0.02);
        btn.add_css_class("nyx-tabular");
        scale_box.append(&btn);
        scale_btns.borrow_mut().push((sc, btn));
    }

    let vrr_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vrr_lbl = gtk4::Label::new(Some(tr(loc, "VRR 可变刷新率：", "VRR:")));
    vrr_lbl.add_css_class("nyx-caption");
    let vrr_switch = gtk4::Switch::builder()
        .active(monitors.borrow()[0].vrr_enabled)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&vrr_switch);

    let vrr_ondemand_btn = gtk4::ToggleButton::with_label(tr(loc, "按需开启", "On-Demand"));
    vrr_ondemand_btn.add_css_class("nyx-pill-btn");
    vrr_ondemand_btn.set_active(monitors.borrow()[0].vrr_on_demand);
    set_pointer(&vrr_ondemand_btn);

    vrr_box.append(&vrr_lbl);
    vrr_box.append(&vrr_switch);
    vrr_box.append(&vrr_ondemand_btn);

    let apply_display_btn =
        gtk4::Button::with_label(tr(loc, "应用显示设置", "Apply Display Mode"));
    apply_display_btn.add_css_class("nyx-action-primary");
    apply_display_btn.set_sensitive(false);
    if runtime.read_only_mode {
        apply_display_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        apply_display_btn.set_tooltip_text(Some(tr(
            loc,
            "修改显示器参数后点击应用，将在 10 秒内要求确认以防黑屏",
            "Modify display parameters, then apply with 10s safety auto-revert",
        )));
    }
    set_pointer(&apply_display_btn);

    vrr_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[vrr_lbl.upcast_ref()])]);
    vrr_switch.set_tooltip_text(Some(tr(
        loc,
        "启用或关闭显示器可变刷新率 (VRR)",
        "Enable or disable Variable Refresh Rate (VRR)",
    )));

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    row_scale_vrr.append(&scale_box);
    row_scale_vrr.append(&vrr_box);
    row_scale_vrr.append(&spacer);
    row_scale_vrr.append(&apply_display_btn);
    canvas_body.append(&row_scale_vrr);

    let display_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "显示参数将在确认保留后校验保存至 display-settings.kdl。",
        "Display settings will be validated and saved to display-settings.kdl upon confirmation.",
    )));
    display_status_lbl.add_css_class("nyx-caption");
    display_status_lbl.set_halign(gtk4::Align::Start);
    canvas_body.append(&display_status_lbl);

    page.append(&canvas_card);

    let baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>> =
        Rc::new(RefCell::new(monitors.borrow().clone()));

    let refresh_canvas_readouts: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let mons = Rc::clone(&monitors);
        let base_r = Rc::clone(&baseline_monitors);
        let sel = Rc::clone(&selected_idx);
        let canvas_ref = canvas.clone();
        let hero_badge = hero_badge.clone();
        let status_lbl = display_status_lbl.clone();
        let scale_btns = Rc::clone(&scale_btns);
        let apply_btn_r = apply_display_btn.clone();
        let active_rev_r = Rc::clone(&coord.active_revert_dialog);

        Rc::new(move || {
            let guard = mons.borrow();
            let Some(m) = guard.get(sel.get()) else {
                return;
            };
            let (lw, lh) = m.logical_size();
            let hz = m.active_mode().map_or(160.0, NiriOutputMode::refresh_hz);
            hero_badge.set_text(&format!(
                "{} · {:.0}Hz · {:.2}x ({lw}x{lh})",
                m.raw.name, hz, m.scale
            ));

            let vrr_txt = if !m.vrr_enabled {
                tr(loc, "已关闭", "Off")
            } else if m.vrr_on_demand {
                tr(loc, "按需激活", "On-Demand")
            } else {
                tr(loc, "始终开启", "Always On")
            };
            status_lbl.set_text(&match loc {
                UiLocale::ZhCn => format!(
                    "输出 {} · 坐标 ({}, {}) · 逻辑分辨率 {}x{} · VRR：{}",
                    m.raw.name, m.pos_x, m.pos_y, lw, lh, vrr_txt
                ),
                UiLocale::EnUs => format!(
                    "Output {} · Position ({}, {}) · Logical {}x{} · VRR: {}",
                    m.raw.name, m.pos_x, m.pos_y, lw, lh, vrr_txt
                ),
            });

            for (sc, btn) in scale_btns.borrow().iter() {
                set_pill_active(btn, (*sc - m.scale).abs() < 0.02);
            }
            let dirty = monitors_differ(&guard, &base_r.borrow());
            apply_btn_r.set_sensitive(!rt_r.read_only_mode && !active_rev_r.get() && dirty);
            canvas_ref.queue_draw();
        })
    };

    // Drag gesture on canvas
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
            let nx = snap_drag_coordinate(sx, dx, scale_f);
            let ny = snap_drag_coordinate(sy, dy, scale_f);
            if let Some(m) = mons_u.borrow_mut().get_mut(sel_u.get()) {
                m.pos_x = nx;
                m.pos_y = ny;
            }
            refresh_u();
        });
        canvas.add_controller(drag);
    }

    // Wire monitor controls with re-entrancy & signal suppression guard
    let suppress_monitor_ui = Rc::new(Cell::new(false));
    let sync_controls_from_selected: Rc<dyn Fn()> = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let mode_model_c = mode_model.clone();
        let mode_dd_c = mode_dropdown.clone();
        let tf_dd_c = tf_dropdown.clone();
        let vrr_sw_c = vrr_switch.clone();
        let vrr_od_c = vrr_ondemand_btn.clone();
        let refresh_c = Rc::clone(&refresh_canvas_readouts);

        Rc::new(move || {
            let mon_opt = mons.borrow().get(sel.get()).cloned();
            let Some(m) = mon_opt else {
                return;
            };
            let tf_idx = TRANSFORM_SLUGS
                .iter()
                .position(|t| *t == m.transform)
                .unwrap_or(0);
            sup.set(true);
            populate_mode_string_list(&mode_model_c, &m);
            mode_dd_c.set_selected(m.selected_mode_idx as u32);
            tf_dd_c.set_selected(tf_idx as u32);
            vrr_sw_c.set_active(m.vrr_enabled);
            vrr_od_c.set_active(m.vrr_on_demand);
            sup.set(false);
            refresh_c();
        })
    };

    {
        let sel = Rc::clone(&selected_idx);
        let sync_ctrls = Rc::clone(&sync_controls_from_selected);
        let sup = Rc::clone(&suppress_monitor_ui);

        out_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            sel.set(dd.selected() as usize);
            sync_ctrls();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        mode_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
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
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        tf_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            let idx = (dd.selected() as usize).min(TRANSFORM_SLUGS.len() - 1);
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.transform = TRANSFORM_SLUGS[idx].to_string();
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
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        vrr_switch.connect_state_set(move |_, active| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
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
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        vrr_ondemand_btn.connect_toggled(move |btn| {
            if sup.get() {
                return;
            }
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_on_demand = btn.is_active();
            }
            refresh();
        });
    }

    {
        let rt = runtime.clone();
        let mons = Rc::clone(&monitors);
        let baseline = Rc::clone(&baseline_monitors);
        let overlay = coord.overlay_host.clone();
        let coord_c = coord.clone();
        let status_lbl = display_status_lbl;
        let sync_ctrls = Rc::clone(&sync_controls_from_selected);
        let active_revert = Rc::clone(&coord.active_revert_dialog);
        let apply_btn_c = apply_display_btn.clone();

        apply_display_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                let msg = tr(loc, "只读预览模式：无法应用显示设置。", "Read-only preview mode.");
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            if active_revert.replace(true) {
                return;
            }
            apply_btn_c.set_sensitive(false);
            let proposed = mons.borrow().clone();
            let previous = baseline.borrow().clone();
            let rt_done = rt.clone();
            let overlay_done = overlay.clone();
            let mons_done = Rc::clone(&mons);
            let base_done = Rc::clone(&baseline);
            let status_done = status_lbl.clone();
            let sync_done = Rc::clone(&sync_ctrls);
            let active_done = Rc::clone(&active_revert);
            let apply_done = apply_btn_c.clone();
            let coord_done = coord_c.clone();
            let prop_arg = proposed.clone();

            let ro_bg = rt.read_only_mode;
            let niri_bg = rt.niri.clone();
            rt.spawn_on_main(
                async move { dispatch_niri_output_configs(ro_bg, niri_bg, prop_arg).await },
                move |res| match res {
                    Ok(()) => {
                        show_10s_auto_revert_dialog(
                            &overlay_done,
                            &rt_done,
                            loc,
                            proposed,
                            previous,
                            mons_done,
                            base_done,
                            status_done,
                            sync_done,
                            active_done,
                            apply_done,
                        );
                    }
                    Err(err) => {
                        active_done.set(false);
                        apply_done.set_sensitive(monitors_differ(
                            &mons_done.borrow(),
                            &base_done.borrow(),
                        ));
                        let msg = match loc {
                            UiLocale::ZhCn => format!("应用显示设置失败：{err}"),
                            UiLocale::EnUs => format!("Failed to apply display settings: {err}"),
                        };
                        status_done.set_text(&msg);
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }

    // ========================================================================
    // Card 2: Hardware Luminance (`BrightnessController`) & Kelvin Night Light
    // ========================================================================
    let (lum_card, lum_actions, lum_body) = build_section_card(
        tr(loc, "屏幕亮度与护眼夜灯", "Screen Brightness & Night Light"),
        Some(tr(
            loc,
            "控制显示器硬件背光亮度，并调节 2500K 至 6500K 暖色温夜间护眼滤镜。",
            "Adjust hardware display backlight luminance and configure 2500K-6500K warm night light.",
        )),
    );
    coord.register_card("display-luminance", &scroller, &lum_card);

    let brightness_available = !matches!(runtime.brightness.backend(), BrightnessBackend::Unavailable);
    let backend_text = match (runtime.brightness.backend(), loc) {
        (BrightnessBackend::DdcCi { output_name, .. }, _) => {
            format!("DDC/CI · {output_name}")
        }
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::ZhCn) => {
            format!("内置背光 · {device_name}")
        }
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::EnUs) => {
            format!("Backlight · {device_name}")
        }
        (BrightnessBackend::Unavailable, UiLocale::ZhCn) => "亮度控制不可用".into(),
        (BrightnessBackend::Unavailable, UiLocale::EnUs) => "Brightness Unavailable".into(),
    };
    let backend_badge = gtk4::Label::new(None);
    set_badge_state(
        &backend_badge,
        if brightness_available {
            BadgeKind::Ok
        } else {
            BadgeKind::Warn
        },
        &backend_text,
    );
    lum_actions.append(&backend_badge);

    let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let bright_lbl = gtk4::Label::new(Some(tr(loc, "屏幕亮度：", "Brightness:")));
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
    set_pointer(&bright_scale);
    bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "屏幕亮度",
        "Screen Brightness",
    ))]);
    if !brightness_available {
        bright_scale.set_sensitive(false);
        bright_scale.set_tooltip_text(Some(tr(
            loc,
            "未检测到 DDC/CI 或内置背光设备（请检查显示器亮度接口与内核模块）",
            "No DDC/CI or sysfs backlight detected (check ddcutil and i2c-dev)",
        )));
    } else if runtime.read_only_mode {
        bright_scale.set_sensitive(false);
        bright_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        bright_scale.set_tooltip_text(Some(tr(
            loc,
            "拖动调整显示器硬件背光亮度",
            "Adjust hardware display backlight brightness",
        )));
    }

    let bright_val_lbl = gtk4::Label::new(Some(&format!("{}%", initial.brightness_percent)));
    bright_val_lbl.add_css_class("nyx-metric-sm");
    bright_val_lbl.set_width_chars(5);
    bright_val_lbl.set_xalign(1.0);

    {
        let rt = runtime.clone();
        let val_lbl = bright_val_lbl.clone();
        let bright_seq = Rc::new(Cell::new(0_u64));
        bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(5.0, 100.0) as u8;
            val_lbl.set_text(&format!("{pct}%"));
            if rt.read_only_mode {
                return;
            }
            let seq = bright_seq.get().wrapping_add(1);
            bright_seq.set(seq);
            let seq_check = Rc::clone(&bright_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    rt_c.brightness.set_percent(pct);
                }
            });
        });
    }

    bright_row.append(&bright_lbl);
    bright_row.append(&bright_scale);
    bright_row.append(&bright_val_lbl);
    lum_body.append(&bright_row);

    let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
    let nl_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let nl_lbl = gtk4::Label::new(Some(tr(loc, "护眼夜灯：", "Night Light:")));
    nl_lbl.set_width_chars(12);
    nl_lbl.set_xalign(0.0);

    let nl_switch = gtk4::Switch::builder()
        .active(initial.user_state.night_light.enabled)
        .valign(gtk4::Align::Center)
        .build();
    nl_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[nl_lbl.upcast_ref()])]);
    nl_switch.set_tooltip_text(Some(tr(
        loc,
        "开启或关闭护眼色温滤镜",
        "Toggle Kelvin warm night light filter",
    )));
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
    set_pointer(&kelvin_scale);
    kelvin_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "夜灯色温",
        "Night Light Kelvin",
    ))]);
    if runtime.read_only_mode {
        nl_switch.set_sensitive(false);
        kelvin_scale.set_sensitive(false);
        nl_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        kelvin_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let kelvin_val_lbl =
        gtk4::Label::new(Some(&format!("{}K", initial.user_state.night_light.kelvin)));
    kelvin_val_lbl.add_css_class("nyx-metric-sm");
    kelvin_val_lbl.set_width_chars(6);
    kelvin_val_lbl.set_xalign(1.0);

    let nl_pills = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    for preset_k in [3200_u16, 4200, 5200, 6500] {
        let kb = make_pill_button(&format!("{preset_k}K"), false);
        kb.add_css_class("nyx-tabular");
        let adj_c = kelvin_adj.clone();
        kb.connect_clicked(move |_| adj_c.set_value(f64::from(preset_k)));
        nl_pills.append(&kb);
    }

    nl_top.append(&nl_lbl);
    nl_top.append(&nl_switch);
    nl_top.append(&kelvin_scale);
    nl_top.append(&kelvin_val_lbl);
    nl_top.append(&nl_pills);
    lum_body.append(&nl_top);

    let nl_seq = Rc::new(Cell::new(0_u64));
    let persist_nl: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let nl_ref = Rc::clone(&nl_state);
        let seq_ref = Rc::clone(&nl_seq);
        Rc::new(move |debounce_ms: u64| {
            if rt.read_only_mode {
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let nl_c = Rc::clone(&nl_ref);
                move || {
                    let snap = *nl_c.borrow();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = write_json_atomic(&state_root_dir().join("night-light.json"), &snap);
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    if seq_check.get() == seq {
                        dispatch();
                    }
                });
            }
        })
    };
    {
        let nl_ref = Rc::clone(&nl_state);
        let save = Rc::clone(&persist_nl);
        nl_switch.connect_state_set(move |_, active| {
            nl_ref.borrow_mut().enabled = active;
            save(0);
            glib::Propagation::Proceed
        });
    }
    {
        let nl_ref = Rc::clone(&nl_state);
        let val_lbl = kelvin_val_lbl;
        let save = Rc::clone(&persist_nl);
        kelvin_scale.connect_value_changed(move |sc| {
            let clamped = ((sc.value() / 50.0).round() as u16 * 50).clamp(2500, 6500);
            val_lbl.set_text(&format!("{clamped}K"));
            nl_ref.borrow_mut().kelvin = clamped;
            save(150);
        });
    }
    page.append(&lum_card);

    // ========================================================================
    // Card 3: Niri Scrolling Layout & Animations (`DesktopSettingsKdl`)
    // ========================================================================
    let (tile_card, tile_actions, tile_body) = build_section_card(
        tr(
            loc,
            "Niri 滚动平铺布局与过渡动效",
            "Niri Scrolling Tiling & Animations",
        ),
        Some(tr(
            loc,
            "配置默认列宽比例、窗口间距、焦点环宽度、鼠标跟随焦点与动画倍率，保存前自动执行语法校验。",
            "Configure default column proportions, window gaps, focus ring, focus-follows-mouse, and animation speed.",
        )),
    );
    coord.register_card("display-tiling", &scroller, &tile_card);

    let desktop_cfg: Rc<RefCell<DesktopSettingsKdl>> =
        Rc::new(RefCell::new(initial.desktop_kdl.clone()));

    let desktop_badge = gtk4::Label::new(Some("desktop-settings.kdl"));
    desktop_badge.add_css_class("nyx-badge");
    tile_actions.append(&desktop_badge);

    let desktop_status_badge = gtk4::Label::new(None);
    desktop_status_badge.add_css_class("nyx-badge");
    desktop_status_badge.set_visible(false);
    tile_actions.append(&desktop_status_badge);

    let save_desktop_btn =
        gtk4::Button::with_label(tr(loc, "保存布局设置", "Save Layout Settings"));
    save_desktop_btn.add_css_class("nyx-action-primary");
    if runtime.read_only_mode {
        save_desktop_btn.set_sensitive(false);
        save_desktop_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&save_desktop_btn);
    tile_actions.append(&save_desktop_btn);

    let prop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prop_lbl = gtk4::Label::new(Some(tr(loc, "默认列宽：", "Default Column:")));
    prop_lbl.set_width_chars(12);
    prop_lbl.set_xalign(0.0);
    prop_row.append(&prop_lbl);

    let prop_presets: [(&str, &str, f64); 4] = [
        ("1/3 三分列", "1/3 Column", 0.33333),
        ("1/2 双分列", "1/2 Column", 0.5),
        ("2/3 主副列", "2/3 Column", 0.66667),
        ("100% 满幅列", "100% Full Width", 1.0),
    ];
    let init_prop = desktop_cfg.borrow().default_column_width;
    let prop_btns: Rc<RefCell<Vec<(f64, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (zh_t, en_t, val) in prop_presets {
        let b = make_pill_button(tr(loc, zh_t, en_t), (val - init_prop).abs() < 0.03);
        prop_row.append(&b);
        prop_btns.borrow_mut().push((val, b));
    }
    for (val, btn) in prop_btns.borrow().iter() {
        let target = *val;
        let cfg_ref = Rc::clone(&desktop_cfg);
        let all_b = Rc::clone(&prop_btns);
        btn.connect_clicked(move |_| {
            cfg_ref.borrow_mut().default_column_width = target;
            for (v, b) in all_b.borrow().iter() {
                set_pill_active(b, (*v - target).abs() < 0.01);
            }
        });
    }
    tile_body.append(&prop_row);

    let gaps_ring_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let init_gaps = desktop_cfg.borrow().gaps.clamp(4, 32);
    let gaps_lbl = gtk4::Label::new(Some(tr(loc, "窗口间距：", "Window Gaps:")));
    gaps_lbl.set_width_chars(12);
    gaps_lbl.set_xalign(0.0);
    let gaps_adj = gtk4::Adjustment::new(f64::from(init_gaps), 4.0, 32.0, 4.0, 4.0, 0.0);
    let gaps_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&gaps_adj));
    gaps_scale.add_css_class("nyx-tactile-slider");
    gaps_scale.set_draw_value(false);
    gaps_scale.set_hexpand(true);
    gaps_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        gaps_lbl.upcast_ref(),
    ])]);
    gaps_scale.set_tooltip_text(Some(tr(
        loc,
        "调整平铺窗口之间的像素间距 (4px–32px)",
        "Adjust tiling window gaps in pixels (4px-32px)",
    )));
    set_pointer(&gaps_scale);
    let gaps_ro = gtk4::Label::new(Some(&format!("{init_gaps}px")));
    gaps_ro.add_css_class("nyx-metric-sm");
    gaps_ro.set_width_chars(5);
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        let ro = gaps_ro.clone();
        gaps_scale.connect_value_changed(move |sc| {
            let snapped = ((sc.value() / 4.0).round() as u32 * 4).clamp(4, 32);
            cfg_ref.borrow_mut().gaps = snapped;
            ro.set_text(&format!("{snapped}px"));
        });
    }

    let ring_lbl = gtk4::Label::new(Some(tr(loc, "焦点环：", "Focus Ring:")));
    ring_lbl.add_css_class("nyx-caption");
    let ring_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let init_ring = desktop_cfg.borrow().focus_ring_width.clamp(1, 4);
    let ring_btns: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for rw in [1_u32, 2, 3, 4] {
        let rb = make_pill_button(&format!("{rw}px"), rw == init_ring);
        rb.add_css_class("nyx-tabular");
        ring_box.append(&rb);
        ring_btns.borrow_mut().push((rw, rb));
    }
    for (rw, btn) in ring_btns.borrow().iter() {
        let w_px = *rw;
        let cfg_ref = Rc::clone(&desktop_cfg);
        let all_r = Rc::clone(&ring_btns);
        btn.connect_clicked(move |_| {
            cfg_ref.borrow_mut().focus_ring_width = w_px;
            for (v, b) in all_r.borrow().iter() {
                set_pill_active(b, *v == w_px);
            }
        });
    }

    gaps_ring_row.append(&gaps_lbl);
    gaps_ring_row.append(&gaps_scale);
    gaps_ring_row.append(&gaps_ro);
    gaps_ring_row.append(&ring_lbl);
    gaps_ring_row.append(&ring_box);
    tile_body.append(&gaps_ring_row);

    let anim_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let ffm_lbl = gtk4::Label::new(Some(tr(loc, "焦点跟随鼠标", "Focus Follows Mouse")));
    ffm_lbl.add_css_class("nyx-caption");
    let ffm_sw = gtk4::Switch::builder()
        .active(desktop_cfg.borrow().focus_follows_mouse)
        .valign(gtk4::Align::Center)
        .build();
    ffm_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ffm_lbl.upcast_ref(),
    ])]);
    ffm_sw.set_tooltip_text(Some(tr(
        loc,
        "鼠标指针悬停在窗口上方时自动切换焦点",
        "Focus windows automatically when the pointer enters them",
    )));
    set_pointer(&ffm_sw);

    let anim_lbl = gtk4::Label::new(Some(tr(loc, "启用过渡动画", "Enable Animations")));
    anim_lbl.add_css_class("nyx-caption");
    let anim_sw = gtk4::Switch::builder()
        .active(desktop_cfg.borrow().animations_enabled)
        .valign(gtk4::Align::Center)
        .build();
    anim_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        anim_lbl.upcast_ref(),
    ])]);
    anim_sw.set_tooltip_text(Some(tr(
        loc,
        "开启或关闭 Niri 窗口与工作区切换动画",
        "Enable or disable Niri window and workspace transitions",
    )));
    set_pointer(&anim_sw);

    let speed_lbl = gtk4::Label::new(Some(tr(loc, "动画时长倍率：", "Slowdown:")));
    speed_lbl.add_css_class("nyx-caption");
    let init_slow = desktop_cfg.borrow().animation_slowdown.clamp(0.5, 2.0);
    let speed_adj = gtk4::Adjustment::new(init_slow, 0.5, 2.0, 0.1, 0.25, 0.0);
    let speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&speed_adj));
    speed_scale.add_css_class("nyx-tactile-slider");
    speed_scale.set_draw_value(false);
    speed_scale.set_hexpand(true);
    speed_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        speed_lbl.upcast_ref(),
    ])]);
    speed_scale.set_tooltip_text(Some(tr(
        loc,
        "调整合成器动画播放时长倍率 (0.5x–2.0x)",
        "Adjust compositor animation slowdown multiplier (0.5x-2.0x)",
    )));
    set_pointer(&speed_scale);
    let speed_ro = gtk4::Label::new(Some(&format!("{init_slow:.2}x")));
    speed_ro.add_css_class("nyx-metric-sm");

    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        ffm_sw.connect_state_set(move |_, a| {
            cfg_ref.borrow_mut().focus_follows_mouse = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        anim_sw.connect_state_set(move |_, a| {
            cfg_ref.borrow_mut().animations_enabled = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg_ref = Rc::clone(&desktop_cfg);
        let ro = speed_ro.clone();
        speed_scale.connect_value_changed(move |sc| {
            let v = (sc.value() * 20.0).round() / 20.0;
            cfg_ref.borrow_mut().animation_slowdown = v;
            ro.set_text(&format!("{v:.2}x"));
        });
    }

    anim_row.append(&ffm_lbl);
    anim_row.append(&ffm_sw);
    anim_row.append(&anim_lbl);
    anim_row.append(&anim_sw);
    anim_row.append(&speed_lbl);
    anim_row.append(&speed_scale);
    anim_row.append(&speed_ro);
    tile_body.append(&anim_row);

    {
        let rt = runtime.clone();
        let cfg_ref = Rc::clone(&desktop_cfg);
        let badge = desktop_status_badge;
        let coord_c = coord.clone();
        save_desktop_btn.connect_clicked(move |btn| {
            let snap = cfg_ref.borrow().clone();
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
                .join("conf/desktop-settings.kdl");
            let niri_c = rt.niri.clone();
            let badge_done = badge.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let res = snap.save_validated(&root, &target).await;
                    if res.is_ok()
                        && let Some(c) = niri_c
                    {
                        let _ = c.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    res.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_label(tr(loc, "保存布局设置", "Save Layout Settings"));
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            let msg = tr(loc, "已保存并校验", "Saved & Validated");
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            badge_done.set_tooltip_text(Some("conf/desktop-settings.kdl"));
                            coord_done.toast(tr(
                                loc,
                                "Niri 布局配置已保存并通过校验。",
                                "Niri layout settings saved and validated.",
                            ));
                        }
                        Err(err) => {
                            let msg = tr(loc, "校验未通过已回滚", "Validation Rolled Back");
                            set_badge_state(&badge_done, BadgeKind::Err, msg);
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("保存布局设置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving layout settings: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }

    page.append(&tile_card);

    // ========================================================================
    // Card 4: Keyboard Repeat & XKB Layout, Mouse, Touchpad & Fcitx5 (`InputSettingsKdl`)
    // ========================================================================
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
    coord.register_card("input-devices", &scroller, &in_card);

    let input_cfg: Rc<RefCell<InputSettingsKdl>> =
        Rc::new(RefCell::new(initial.input_kdl.clone()));

    let input_badge = gtk4::Label::new(Some("input.kdl"));
    input_badge.add_css_class("nyx-badge");
    in_actions.append(&input_badge);

    let input_status_badge = gtk4::Label::new(None);
    input_status_badge.add_css_class("nyx-badge");
    input_status_badge.set_visible(false);
    in_actions.append(&input_status_badge);

    let fcitx_btn =
        gtk4::Button::with_label(tr(loc, "Fcitx5 输入法配置", "Fcitx5 Preferences"));
    fcitx_btn.add_css_class("nyx-pill-btn");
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
            match std::process::Command::new("fcitx5-configtool")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(err) => {
                    coord_c.toast(&match loc {
                        UiLocale::ZhCn => format!("无法启动 fcitx5-configtool：{err}"),
                        UiLocale::EnUs => format!("Failed to launch fcitx5-configtool: {err}"),
                    });
                }
            }
        });
    }
    in_actions.append(&fcitx_btn);

    let save_input_btn =
        gtk4::Button::with_label(tr(loc, "保存输入设置", "Save Input Settings"));
    save_input_btn.add_css_class("nyx-action-primary");
    if runtime.read_only_mode {
        save_input_btn.set_sensitive(false);
        save_input_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&save_input_btn);
    in_actions.append(&save_input_btn);

    // Keyboard row: XKB Layout + Repeat Delay + Repeat Rate + NumLock
    let kb_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let xkb_labels = [
        tr(loc, "美式标准键盘", "US Standard"),
        tr(loc, "美式国际键盘", "US International"),
        tr(loc, "英式标准键盘", "UK Standard"),
        tr(loc, "德语标准键盘", "German"),
        tr(loc, "日语标准键盘", "Japanese"),
    ];
    let xkb_dd = gtk4::DropDown::from_strings(&xkb_labels);
    let init_xkb_idx = XKB_CODES
        .iter()
        .position(|c| *c == input_cfg.borrow().xkb_layout)
        .unwrap_or(0);
    xkb_dd.set_selected(init_xkb_idx as u32);
    xkb_dd.set_tooltip_text(Some(tr(
        loc,
        "选择全局 XKB 键盘布局映射",
        "Select global XKB keyboard layout",
    )));
    set_pointer(&xkb_dd);

    let init_delay = input_cfg.borrow().repeat_delay_ms.clamp(150, 800);
    let delay_adj = gtk4::Adjustment::new(f64::from(init_delay), 150.0, 800.0, 25.0, 50.0, 0.0);
    let delay_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&delay_adj));
    delay_scale.add_css_class("nyx-tactile-slider");
    delay_scale.set_draw_value(false);
    delay_scale.set_hexpand(true);
    delay_scale.set_tooltip_text(Some(tr(
        loc,
        "长按按键触发连发前的等待延迟",
        "Delay before held keys begin repeating",
    )));
    set_pointer(&delay_scale);
    let delay_ro = gtk4::Label::new(Some(&format!("{init_delay}ms")));
    delay_ro.add_css_class("nyx-metric-sm");

    let init_rate = input_cfg.borrow().repeat_rate.clamp(15, 80);
    let rate_adj = gtk4::Adjustment::new(f64::from(init_rate), 15.0, 80.0, 5.0, 10.0, 0.0);
    let rate_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&rate_adj));
    rate_scale.add_css_class("nyx-tactile-slider");
    rate_scale.set_draw_value(false);
    rate_scale.set_hexpand(true);
    rate_scale.set_tooltip_text(Some(tr(
        loc,
        "长按按键的每秒字符连发速率",
        "Key repeat frequency in characters per second",
    )));
    set_pointer(&rate_scale);
    let rate_ro = gtk4::Label::new(Some(&format!("{init_rate}Hz")));
    rate_ro.add_css_class("nyx-metric-sm");

    let numlock_lbl = gtk4::Label::new(Some(tr(loc, "开机启用数字小键盘", "NumLock")));
    numlock_lbl.add_css_class("nyx-caption");
    let numlock_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().numlock)
        .valign(gtk4::Align::Center)
        .build();
    numlock_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[numlock_lbl.upcast_ref()])]);
    numlock_sw.set_tooltip_text(Some(tr(
        loc,
        "桌面会话启动时自动开启 NumLock",
        "Enable NumLock automatically at session startup",
    )));
    set_pointer(&numlock_sw);

    kb_row.append(&labeled_field(tr(loc, "XKB 键盘布局", "XKB Layout"), &xkb_dd));
    kb_row.append(&labeled_field(tr(loc, "连发延迟", "Repeat Delay"), &delay_scale));
    kb_row.append(&delay_ro);
    kb_row.append(&labeled_field(tr(loc, "连发速率", "Repeat Rate"), &rate_scale));
    kb_row.append(&rate_ro);
    kb_row.append(&numlock_lbl);
    kb_row.append(&numlock_sw);
    in_body.append(&kb_row);

    // Mouse & Touchpad row
    let ptr_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    // Mouse subcard
    let mouse_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    mouse_box.add_css_class("nyx-subcard");
    let mouse_title = gtk4::Label::new(Some(tr(loc, "外接鼠标设置", "Mouse Pointer")));
    mouse_title.add_css_class("nyx-nav-title");
    mouse_title.set_halign(gtk4::Align::Start);

    let m_speed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let m_speed_lbl = gtk4::Label::new(Some(tr(loc, "指针速度：", "Speed:")));
    m_speed_lbl.add_css_class("nyx-caption");
    let init_ms = input_cfg.borrow().mouse_accel_speed.clamp(-1.0, 1.0);
    let m_speed_adj = gtk4::Adjustment::new(init_ms, -1.0, 1.0, 0.05, 0.2, 0.0);
    let m_speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&m_speed_adj));
    m_speed_scale.add_css_class("nyx-tactile-slider");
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
    m_speed_ro.add_css_class("nyx-metric-sm");
    m_speed_row.append(&m_speed_lbl);
    m_speed_row.append(&m_speed_scale);
    m_speed_row.append(&m_speed_ro);

    let m_opts_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let is_flat = input_cfg.borrow().mouse_accel_profile == "flat";
    let m_flat_btn = make_pill_button(tr(loc, "原始无加速", "Flat Profile"), is_flat);
    let m_adap_btn = make_pill_button(tr(loc, "自适应加速", "Adaptive"), !is_flat);
    let m_nat_lbl = gtk4::Label::new(Some(tr(loc, "自然滚动", "Natural Scroll")));
    m_nat_lbl.add_css_class("nyx-caption");
    let m_nat_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().mouse_natural_scroll)
        .valign(gtk4::Align::Center)
        .build();
    m_nat_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[m_nat_lbl.upcast_ref()])]);
    m_nat_sw.set_tooltip_text(Some(tr(
        loc,
        "反转外接鼠标滚轮方向",
        "Reverse physical mouse wheel scroll direction",
    )));
    set_pointer(&m_nat_sw);
    m_opts_row.append(&m_flat_btn);
    m_opts_row.append(&m_adap_btn);
    m_opts_row.append(&m_nat_lbl);
    m_opts_row.append(&m_nat_sw);

    let cur_hide_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cur_hide_lbl = gtk4::Label::new(Some(tr(loc, "静止隐藏光标：", "Hide Cursor:")));
    cur_hide_lbl.add_css_class("nyx-caption");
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
    cur_hide_row.append(&cur_hide_lbl);
    cur_hide_row.append(&cur_hide_dd);

    let warp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let warp_lbl = gtk4::Label::new(Some(tr(loc, "聚焦跟随光标：", "Warp to Focus:")));
    warp_lbl.add_css_class("nyx-caption");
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
    warp_row.append(&warp_lbl);
    warp_row.append(&warp_dd);

    mouse_box.append(&mouse_title);
    mouse_box.append(&m_speed_row);
    mouse_box.append(&m_opts_row);
    mouse_box.append(&cur_hide_row);
    mouse_box.append(&warp_row);

    // Touchpad subcard
    let tp_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tp_box.add_css_class("nyx-subcard");
    let tp_title = gtk4::Label::new(Some(tr(loc, "触控板手势设置", "Touchpad Gestures")));
    tp_title.add_css_class("nyx-nav-title");
    tp_title.set_halign(gtk4::Align::Start);

    let tp_speed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let tp_speed_lbl = gtk4::Label::new(Some(tr(loc, "触控速度：", "Speed:")));
    tp_speed_lbl.add_css_class("nyx-caption");
    let init_ts = input_cfg.borrow().touchpad_accel_speed.clamp(-1.0, 1.0);
    let tp_speed_adj = gtk4::Adjustment::new(init_ts, -1.0, 1.0, 0.05, 0.2, 0.0);
    let tp_speed_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&tp_speed_adj));
    tp_speed_scale.add_css_class("nyx-tactile-slider");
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
    tp_speed_ro.add_css_class("nyx-metric-sm");
    tp_speed_row.append(&tp_speed_lbl);
    tp_speed_row.append(&tp_speed_scale);
    tp_speed_row.append(&tp_speed_ro);

    let tp_opts_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let tp_tap_lbl = gtk4::Label::new(Some(tr(loc, "轻点点击", "Tap to Click")));
    tp_tap_lbl.add_css_class("nyx-caption");
    let tp_tap_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_tap)
        .valign(gtk4::Align::Center)
        .build();
    tp_tap_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[tp_tap_lbl.upcast_ref()])]);
    tp_tap_sw.set_tooltip_text(Some(tr(loc, "轻点触控板实现鼠标左键点击", "Tap touchpad to left-click")));
    set_pointer(&tp_tap_sw);

    let tp_dwt_lbl = gtk4::Label::new(Some(tr(loc, "打字防误触", "Disable While Typing")));
    tp_dwt_lbl.add_css_class("nyx-caption");
    let tp_dwt_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_dwt)
        .valign(gtk4::Align::Center)
        .build();
    tp_dwt_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[tp_dwt_lbl.upcast_ref()])]);
    tp_dwt_sw.set_tooltip_text(Some(tr(loc, "键盘输入期间暂时禁用触控板", "Disable touchpad while typing")));
    set_pointer(&tp_dwt_sw);

    let tp_nat_lbl = gtk4::Label::new(Some(tr(loc, "自然滚动", "Natural")));
    tp_nat_lbl.add_css_class("nyx-caption");
    let tp_nat_sw = gtk4::Switch::builder()
        .active(input_cfg.borrow().touchpad_natural_scroll)
        .valign(gtk4::Align::Center)
        .build();
    tp_nat_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        tp_nat_lbl.upcast_ref(),
    ])]);
    tp_nat_sw.set_tooltip_text(Some(tr(
        loc,
        "启用触控板双指自然滚动方向",
        "Invert touchpad scrolling to natural content direction",
    )));
    set_pointer(&tp_nat_sw);

    tp_opts_row.append(&tp_tap_lbl);
    tp_opts_row.append(&tp_tap_sw);
    tp_opts_row.append(&tp_dwt_lbl);
    tp_opts_row.append(&tp_dwt_sw);
    tp_opts_row.append(&tp_nat_lbl);
    tp_opts_row.append(&tp_nat_sw);

    let tp_map_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let tp_map_lbl = gtk4::Label::new(Some(tr(loc, "多指轻点映射：", "Tap Map:")));
    tp_map_lbl.add_css_class("nyx-caption");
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
    tp_map_row.append(&tp_map_lbl);
    tp_map_row.append(&tp_map_dd);

    tp_box.append(&tp_title);
    tp_box.append(&tp_speed_row);
    tp_box.append(&tp_opts_row);
    tp_box.append(&tp_map_row);

    ptr_grid.attach(&mouse_box, 0, 0, 1, 1);
    ptr_grid.attach(&tp_box, 1, 0, 1, 1);
    in_body.append(&ptr_grid);

    // Wire InputSettingsKdl widgets
    {
        let cfg = Rc::clone(&input_cfg);
        xkb_dd.connect_selected_notify(move |dd| {
            let i = (dd.selected() as usize).min(XKB_CODES.len() - 1);
            let code = XKB_CODES[i];
            if code == "us(intl)" {
                cfg.borrow_mut().xkb_layout = "us".into();
                cfg.borrow_mut().xkb_variant = "intl".into();
            } else {
                cfg.borrow_mut().xkb_layout = code.into();
                cfg.borrow_mut().xkb_variant.clear();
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
        let fb = m_flat_btn.clone();
        let ab = m_adap_btn.clone();
        m_flat_btn.connect_clicked(move |_| {
            cfg.borrow_mut().mouse_accel_profile = "flat".into();
            set_pill_active(&fb, true);
            set_pill_active(&ab, false);
        });
    }
    {
        let cfg = Rc::clone(&input_cfg);
        let fb = m_flat_btn;
        let ab = m_adap_btn.clone();
        m_adap_btn.connect_clicked(move |_| {
            cfg.borrow_mut().mouse_accel_profile = "adaptive".into();
            set_pill_active(&fb, false);
            set_pill_active(&ab, true);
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
                    if res.is_ok()
                        && let Some(c) = niri_c
                    {
                        let _ = c.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    res.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_label(tr(loc, "保存输入设置", "Save Input Settings"));
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            let msg = tr(loc, "已保存并校验", "Saved & Validated");
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            badge_done.set_tooltip_text(Some("conf/input.kdl"));
                            coord_done.toast(tr(
                                loc,
                                "输入设备配置已保存并通过校验。",
                                "Input device settings saved and validated.",
                            ));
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

    page.append(&in_card);

    // ========================================================================
    // Card 5: Hardware Lighting & Peripherals (`selandia-rgb` ARGB + Razer)
    // ========================================================================
    let hw_rgb_card = build_hardware_rgb_card(runtime, initial, coord, &scroller, loc);
    page.append(&hw_rgb_card);

    // ========================================================================
    // Card 6: Default Applications (`xdg-mime` across all 6 `DefaultAppRole`s)
    // ========================================================================
    let (apps_card, apps_actions, apps_body) = build_section_card(
        tr(loc, "默认应用程序", "Default Applications"),
        Some(tr(
            loc,
            "通过 xdg-mime 设置网页、文件管理、终端、文本编辑、图像与视频播放的默认关联程序。",
            "Assign default applications for web links, directories, terminal, plain text, images, and videos via xdg-mime.",
        )),
    );
    coord.register_card("default-apps", &scroller, &apps_card);

    let apps_status_badge = gtk4::Label::new(Some("xdg-mime"));
    apps_status_badge.add_css_class("nyx-badge");
    apps_actions.append(&apps_status_badge);

    let apps_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    for (r_idx, role) in DefaultAppRole::ALL.into_iter().enumerate() {
        let (role_title, icon_name) = default_app_role_copy(role, loc);
        let current_id = initial.default_apps.get(&role).and_then(Clone::clone);
        let candidates = filter_apps_for_role(&initial.desktop_apps, role, current_id.as_deref(), loc);

        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row_box.add_css_class("nyx-subcard");

        let icon = safe_icon(Some(icon_name), "applications-system-symbolic");
        let lbl = gtk4::Label::new(Some(role_title));
        lbl.add_css_class("nyx-nav-title");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_hexpand(true);

        if candidates.is_empty() {
            let empty_dd =
                gtk4::DropDown::from_strings(&[tr(loc, "未找到候选应用", "No candidates found")]);
            empty_dd.set_sensitive(false);
            empty_dd.set_tooltip_text(Some(tr(
                loc,
                "系统中未检测到匹配此角色的桌面应用 (.desktop)",
                "No desktop application candidates detected for this role",
            )));
            row_box.append(&icon);
            row_box.append(&lbl);
            row_box.append(&empty_dd);
            apps_grid.attach(&row_box, (r_idx % 2) as i32, (r_idx / 2) as i32, 1, 1);
            continue;
        }

        let display_names: Vec<String> = candidates
            .iter()
            .map(|(_, disp)| disp.clone())
            .collect();
        let display_refs: Vec<&str> = display_names.iter().map(String::as_str).collect();
        let model = gtk4::StringList::new(&display_refs);
        let expr = gtk4::PropertyExpression::new(
            gtk4::StringObject::static_type(),
            gtk4::Expression::NONE,
            "string",
        );
        let dd = gtk4::DropDown::new(Some(model), Some(expr));
        dd.set_enable_search(true);
        dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
        dd.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            lbl.upcast_ref(),
        ])]);
        set_pointer(&dd);
        if runtime.read_only_mode {
            dd.set_sensitive(false);
            dd.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
        if let Some(ref cur) = current_id
            && let Some(pos) = candidates.iter().position(|(id, _)| id == cur)
        {
            dd.set_selected(pos as u32);
        }

        let ids_owned: Vec<String> = candidates.into_iter().map(|(id, _)| id).collect();
        let rt_c = runtime.clone();
        let badge_c = apps_status_badge.clone();
        let coord_c = coord.clone();
        dd.connect_selected_notify(move |dropdown| {
            if rt_c.read_only_mode {
                return;
            }
            let pos = dropdown.selected() as usize;
            let Some(desktop_id) = ids_owned.get(pos).cloned() else {
                return;
            };
            let badge_done = badge_c.clone();
            let coord_done = coord_c.clone();
            rt_c.spawn_on_main(
                async move {
                    set_default_app(role, &desktop_id)
                        .await
                        .map(|()| desktop_id)
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(id) => {
                        set_badge_state(&badge_done, BadgeKind::Ok, &id);
                        badge_done.set_tooltip_text(Some(&id));
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("已更新默认应用：{id}"),
                            UiLocale::EnUs => format!("Default app updated: {id}"),
                        });
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Err,
                            tr(loc, "更新失败", "Update Failed"),
                        );
                        badge_done.set_tooltip_text(Some(&err));
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("更新默认应用失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating default app: {err}"),
                        });
                    }
                },
            );
        });

        row_box.append(&icon);
        row_box.append(&lbl);
        row_box.append(&dd);
        apps_grid.attach(&row_box, (r_idx % 2) as i32, (r_idx / 2) as i32, 1, 1);
    }

    apps_body.append(&apps_grid);
    page.append(&apps_card);

    scroller
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArgbColorSource {
    ThemeAccent,
    ThemeSecondary,
    WarmWhite,
}

fn select_ene_argb_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::EneMsArgb && d.is_control_interface)
}

fn select_razer_control_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface)
}

fn format_rgb_summary_badge(
    devices: Option<&[HidrawDeviceInfo]>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    let Some(list) = devices else {
        return (
            BadgeKind::Neutral,
            tr(locale, "正在检测外设…", "Probing Devices…").to_string(),
        );
    };
    let count = usize::from(select_ene_argb_device(list).is_some())
        + usize::from(select_razer_control_device(list).is_some());
    if count > 0 {
        let txt = match locale {
            UiLocale::ZhCn => format!("selandia-rgb · 已检测 {count} 台设备"),
            UiLocale::EnUs => format!(
                "selandia-rgb · {count} {} Detected",
                if count == 1 { "Device" } else { "Devices" }
            ),
        };
        (BadgeKind::Ok, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(locale, "selandia-rgb · 未检测到设备", "selandia-rgb · No Devices").to_string(),
        )
    }
}

fn format_ene_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = d.dev_path.display().to_string();
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("主板 ARGB 控制接口已就绪 ({path})，支持即时写入灯效。"),
                UiLocale::EnUs => {
                    format!("ENE MS-ARGB (0cf2:7750) control interface ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d)
            if matches!(
                d.permissions.status,
                AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly
            ) =>
        {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "需要权限 · 65-selandia-rgb.rules",
                "Needs udev · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到主板 ARGB 控制器 ({path})，请安装 /etc/udev/rules.d/65-selandia-rgb.rules 以授予写入权限。"
                ),
                UiLocale::EnUs => format!(
                    "ENE MS-ARGB (0cf2:7750) detected at {path}; install /etc/udev/rules.d/65-selandia-rgb.rules for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到设备", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现主板 ARGB 控制器。",
                "ENE MS-ARGB (0cf2:7750) controller not detected in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
}

fn format_razer_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = d.dev_path.display().to_string();
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("Razer 无线鼠标控制接口已就绪 ({path})。"),
                UiLocale::EnUs => {
                    format!("Razer DeathAdder V3 HyperSpeed (1532:00c5) ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::RootOnlyNeedsUdev => {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "需配置权限 · 65-selandia-rgb.rules",
                "Needs udev · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到 Razer 鼠标 ({path})，当前节点受限，请安装 /etc/udev/rules.d/65-selandia-rgb.rules 后重载规则。"
                ),
                UiLocale::EnUs => format!(
                    "Razer mouse detected at {path} (root-only); install /etc/udev/rules.d/65-selandia-rgb.rules for user access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::ReadOnly => {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "仅只读 · 65-selandia-rgb.rules",
                "Read-Only · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "当前对 {path} 仅有只读权限，请安装 /etc/udev/rules.d/65-selandia-rgb.rules 以启用配置写入。"
                ),
                UiLocale::EnUs => format!(
                    "Read-only access on {path}; install /etc/udev/rules.d/65-selandia-rgb.rules for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到鼠标", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现 Razer 鼠标控制接口。",
                "Razer DeathAdder V3 HyperSpeed (1532:00c5 / 00c4) not found in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
}

fn format_razer_battery_badge(
    battery: Option<BatteryStatus>,
    access: Option<AccessStatus>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    if let Some(b) = battery {
        let kind = if b.charging || b.percent >= 25 {
            BadgeKind::Ok
        } else if b.percent >= 10 {
            BadgeKind::Warn
        } else {
            BadgeKind::Err
        };
        let text = match (b.charging, locale) {
            (true, UiLocale::ZhCn) => format!("电量 {}% · 充电中", b.percent),
            (false, UiLocale::ZhCn) => format!("电量 {}%", b.percent),
            (true, UiLocale::EnUs) => format!("Battery {}% · Charging", b.percent),
            (false, UiLocale::EnUs) => format!("Battery {}%", b.percent),
        };
        return (kind, text);
    }
    match access {
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly) => (
            BadgeKind::Neutral,
            tr(locale, "电量：需配置权限规则", "Battery: Needs udev Rule").to_string(),
        ),
        Some(AccessStatus::ReadWrite) => (
            BadgeKind::Neutral,
            tr(locale, "电量：待读取", "Battery: Unread").to_string(),
        ),
        Some(AccessStatus::MissingNode) | None => (
            BadgeKind::Neutral,
            tr(locale, "电量：不可用", "Battery: Unavailable").to_string(),
        ),
    }
}

fn razer_udev_permission_hint(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "设备节点当前仅限管理员访问，安装 /etc/udev/rules.d/65-selandia-rgb.rules 并重新加载规则后即可查看实时电量并应用 DPI、回报率与休眠设置。",
        "Device node is root-only (0600). Install /etc/udev/rules.d/65-selandia-rgb.rules and reload udev to read live battery and apply DPI, polling rate, and sleep settings.",
    )
}

fn format_idle_sleep_label(secs: u16, locale: UiLocale) -> String {
    let clamped = secs.clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
    if clamped.is_multiple_of(60) {
        let mins = clamped / 60;
        match locale {
            UiLocale::ZhCn => format!("{clamped}s（{mins} 分钟）"),
            UiLocale::EnUs => format!("{clamped}s ({mins}m)"),
        }
    } else {
        format!("{clamped}s")
    }
}

fn format_rgb_mode_label(mode: RgbMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (RgbMode::Static, UiLocale::ZhCn) => "静态常亮",
        (RgbMode::Breath, UiLocale::ZhCn) => "呼吸灯效",
        (RgbMode::Off, UiLocale::ZhCn) => "关闭灯光",
        (RgbMode::Direct, UiLocale::ZhCn) => "直连流式",
        (RgbMode::Static, UiLocale::EnUs) => "Static",
        (RgbMode::Breath, UiLocale::EnUs) => "Breath",
        (RgbMode::Off, UiLocale::EnUs) => "Off",
        (RgbMode::Direct, UiLocale::EnUs) => "Direct",
    }
}

fn format_rgb_error_copy(err: &RgbError, locale: UiLocale) -> String {
    match err {
        RgbError::PermissionDenied { path } => match locale {
            UiLocale::ZhCn => format!(
                "权限不足，无法访问 {}：请安装 /etc/udev/rules.d/65-selandia-rgb.rules 规则。",
                path.display()
            ),
            UiLocale::EnUs => format!(
                "Permission denied on {}: install /etc/udev/rules.d/65-selandia-rgb.rules and reload udev.",
                path.display()
            ),
        },
        RgbError::DeviceNotFound(_) => tr(
            locale,
            "未检测到受支持的硬件外设，请检查 USB 连接后重新扫描。",
            "Supported hardware device not found; check USB connection and rescan.",
        )
        .to_string(),
        RgbError::RazerBusy { attempts } => match locale {
            UiLocale::ZhCn => format!("Razer 鼠标正忙（已重试 {attempts} 次），请稍后再试。"),
            UiLocale::EnUs => {
                format!("Razer mouse remained busy after {attempts} attempts; please try again.")
            }
        },
        RgbError::Timeout { .. } => tr(
            locale,
            "硬件通信超时，请确认无线鼠标已唤醒并靠近接收器。",
            "Hardware communication timed out; ensure the wireless mouse is awake.",
        )
        .to_string(),
        RgbError::OutOfRange { .. } | RgbError::UnsupportedPollingRate(_) => match locale {
            UiLocale::ZhCn => "参数超出硬件支持范围，请检查输入数值。".to_string(),
            UiLocale::EnUs => format!("Parameter out of supported range: {err}"),
        },
        _ => match locale {
            UiLocale::ZhCn => {
                "硬件操作失败，请检查设备连接与权限规则 65-selandia-rgb.rules。".to_string()
            }
            UiLocale::EnUs => format!("Hardware operation failed: {err}"),
        },
    }
}

fn apply_ene_argb_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    color: RgbColor,
    brightness: u8,
) -> Result<EneArgbPlan, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_ene_ms_argb_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = EneArgbController::new(hid);
    ctrl.apply_mode(0, mode, color, brightness, DEFAULT_ENE_ARGB_LEDS)
}

fn apply_ene_theme_sync_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    brightness: u8,
) -> Result<(ThemeRgbColors, EneArgbPlan), RgbError> {
    let theme_colors = load_active_theme_colors();
    let effective_mode = if mode == RgbMode::Off {
        RgbMode::Static
    } else {
        mode
    };
    let plan = apply_ene_argb_blocking(cached_path, effective_mode, theme_colors.accent, brightness)?;
    Ok((theme_colors, plan))
}

fn read_razer_status_blocking(cached_path: Option<PathBuf>) -> Result<MouseStatus, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    ctrl.query_status()
}

struct RazerApplySummary {
    dpi: DpiPair,
    polling_rate: PollingRate,
    idle_sleep_seconds: u16,
    battery: Option<BatteryStatus>,
}

fn apply_razer_settings_blocking(
    cached_path: Option<PathBuf>,
    dpi: u16,
    polling_rate: PollingRate,
    idle_sleep_seconds: u16,
) -> Result<RazerApplySummary, RgbError> {
    let pair = DpiPair::uniform(dpi)?;
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    let applied_dpi = ctrl.set_dpi(pair)?;
    let applied_rate = ctrl.set_polling_rate(polling_rate)?;
    let applied_sleep = ctrl.set_idle_time(idle_sleep_seconds)?;
    let battery = ctrl.get_battery().ok();
    Ok(RazerApplySummary {
        dpi: applied_dpi,
        polling_rate: applied_rate,
        idle_sleep_seconds: applied_sleep,
        battery,
    })
}

fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    scroller: &gtk4::ScrolledWindow,
    loc: UiLocale,
) -> gtk4::Box {
    let (rgb_card, rgb_actions, rgb_body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "通过 selandia-rgb 直连控制主板 ARGB 灯光并与当前 Selandia 主题强调色同步，配置 Razer 无线鼠标 DPI、回报率与无线休眠。",
            "Direct Linux hidraw control via selandia-rgb for ENE MS-ARGB motherboard lighting (0cf2:7750) with theme sync and Razer DeathAdder V3 HyperSpeed (1532:00c5) settings.",
        )),
    );
    coord.register_card("hardware-rgb-peripherals", scroller, &rgb_card);

    let (sum_kind, sum_txt) = format_rgb_summary_badge(initial.hidraw_devices.as_deref(), loc);
    let summary_badge = gtk4::Label::new(None);
    set_badge_state(&summary_badge, sum_kind, &sum_txt);
    rgb_actions.append(&summary_badge);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描", "Rescan"));
    rescan_btn.add_css_class("nyx-pill-btn");
    rescan_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新探测 /sys/class/hidraw 外设与权限状态（不向硬件写入任何数据）",
        "Read-only rescan of /sys/class/hidraw devices and udev permissions (zero hardware writes)",
    )));
    set_pointer(&rescan_btn);
    rgb_actions.append(&rescan_btn);

    let init_ene = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_ene_argb_device);
    let init_razer = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_razer_control_device);

    let ene_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_ene.map(|d| d.dev_path.clone())));
    let razer_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_razer.map(|d| d.dev_path.clone())));
    let razer_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_razer.map(|d| d.permissions.status)));

    // ========================================================================
    // Subsection A: Motherboard ARGB (`0cf2:7750` ENE MS-ARGB)
    // ========================================================================
    let ene_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    ene_box.add_css_class("nyx-subcard");

    let ene_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_icon = safe_icon(Some("preferences-color-symbolic"), "weather-clear-symbolic");
    let ene_title = gtk4::Label::new(Some(tr(
        loc,
        "主板 ARGB 灯效",
        "Motherboard ARGB (0cf2:7750 ENE MS-ARGB)",
    )));
    ene_title.add_css_class("nyx-nav-title");
    ene_title.set_halign(gtk4::Align::Start);
    ene_title.set_hexpand(true);

    let (ene_kind, ene_txt, ene_tip) = format_ene_status_badge(init_ene, loc);
    let ene_status_badge = gtk4::Label::new(None);
    set_badge_state(&ene_status_badge, ene_kind, &ene_txt);
    ene_status_badge.set_tooltip_text(Some(&ene_tip));

    ene_hdr.append(&ene_icon);
    ene_hdr.append(&ene_title);
    ene_hdr.append(&ene_status_badge);
    ene_box.append(&ene_hdr);

    // Color swatch + mode pills row
    let init_accent = RgbColor::from(runtime.theme_state.borrow().resolved.roles.accent);
    let argb_color: Rc<Cell<RgbColor>> = Rc::new(Cell::new(init_accent));
    let argb_color_src: Rc<Cell<ArgbColorSource>> = Rc::new(Cell::new(ArgbColorSource::ThemeAccent));
    let argb_mode: Rc<Cell<RgbMode>> = Rc::new(Cell::new(RgbMode::Static));
    let argb_brightness: Rc<Cell<u8>> = Rc::new(Cell::new(80));

    let ene_color_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let color_lbl = gtk4::Label::new(Some(tr(loc, "灯光颜色：", "Color:")));
    color_lbl.add_css_class("nyx-caption");

    let argb_swatch = gtk4::DrawingArea::builder()
        .content_width(22)
        .content_height(22)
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
            cr.rectangle(1.0, 1.0, (f64::from(w) - 2.0).max(2.0), (f64::from(h) - 2.0).max(2.0));
            let _ = cr.fill();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
            cr.set_line_width(1.0);
            cr.rectangle(0.5, 0.5, (f64::from(w) - 1.0).max(2.0), (f64::from(h) - 1.0).max(2.0));
            let _ = cr.stroke();
        });
    }

    let argb_hex_lbl = gtk4::Label::new(Some(&init_accent.to_hex()));
    argb_hex_lbl.add_css_class("nyx-badge");
    argb_hex_lbl.add_css_class("nyx-tabular");

    let src_choices = [
        (ArgbColorSource::ThemeAccent, tr(loc, "主题强调色", "Theme Accent")),
        (ArgbColorSource::ThemeSecondary, tr(loc, "主题辅助色", "Theme Secondary")),
        (ArgbColorSource::WarmWhite, tr(loc, "纯净暖白", "Warm White")),
    ];
    let src_btns: Rc<RefCell<Vec<(ArgbColorSource, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let src_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for (src, lbl) in src_choices {
        let btn = make_pill_button(lbl, src == ArgbColorSource::ThemeAccent);
        src_box.append(&btn);
        src_btns.borrow_mut().push((src, btn));
    }

    let mode_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mode_spacer.set_hexpand(true);

    let mode_lbl = gtk4::Label::new(Some(tr(loc, "灯效模式：", "Mode:")));
    mode_lbl.add_css_class("nyx-caption");

    let mode_choices = [RgbMode::Static, RgbMode::Breath, RgbMode::Off];
    let mode_btns: Rc<RefCell<Vec<(RgbMode, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let mode_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for m in mode_choices {
        let btn = make_pill_button(format_rgb_mode_label(m, loc), m == RgbMode::Static);
        mode_box.append(&btn);
        mode_btns.borrow_mut().push((m, btn));
    }

    ene_color_row.append(&color_lbl);
    ene_color_row.append(&argb_swatch);
    ene_color_row.append(&argb_hex_lbl);
    ene_color_row.append(&src_box);
    ene_color_row.append(&mode_spacer);
    ene_color_row.append(&mode_lbl);
    ene_color_row.append(&mode_box);
    ene_box.append(&ene_color_row);

    // Brightness slider row (`0..=100`)
    let ene_bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let ene_bright_lbl = gtk4::Label::new(Some(tr(loc, "灯光亮度：", "Brightness:")));
    ene_bright_lbl.add_css_class("nyx-caption");
    ene_bright_lbl.set_width_chars(11);
    ene_bright_lbl.set_xalign(0.0);

    let ene_bright_adj = gtk4::Adjustment::new(80.0, 0.0, 100.0, 1.0, 10.0, 0.0);
    let ene_bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&ene_bright_adj));
    ene_bright_scale.add_css_class("nyx-tactile-slider");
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
    ene_bright_ro.add_css_class("nyx-metric-sm");
    ene_bright_ro.add_css_class("nyx-tabular");
    ene_bright_ro.set_width_chars(5);
    ene_bright_ro.set_xalign(1.0);

    ene_bright_row.append(&ene_bright_lbl);
    ene_bright_row.append(&ene_bright_scale);
    ene_bright_row.append(&ene_bright_ro);
    ene_box.append(&ene_bright_row);

    // Action row: feedback + Sync Selandia Theme Accent + Apply
    let ene_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_feedback = gtk4::Label::new(Some(tr(
        loc,
        "仅在点击同步或应用时向硬件发送灯效指令，页面加载保持完全只读。",
        "Read-only on load; packets are sent only when you click Sync or Apply.",
    )));
    ene_feedback.add_css_class("nyx-caption");
    ene_feedback.set_halign(gtk4::Align::Start);
    ene_feedback.set_hexpand(true);
    ene_feedback.set_wrap(true);
    ene_feedback.set_xalign(0.0);

    let sync_theme_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前 Selandia 主题强调色",
        "Sync Selandia Theme Accent",
    ));
    sync_theme_btn.add_css_class("nyx-pill-btn");
    set_pointer(&sync_theme_btn);

    let apply_ene_btn = gtk4::Button::with_label(tr(loc, "应用灯效", "Apply Lighting"));
    apply_ene_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_ene_btn);

    if runtime.read_only_mode {
        sync_theme_btn.set_sensitive(false);
        sync_theme_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_ene_btn.set_sensitive(false);
        apply_ene_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        sync_theme_btn.set_tooltip_text(Some(tr(
            loc,
            "读取当前 Selandia 主题强调色并一键写入主板 ARGB 控制器",
            "Load the active Selandia theme accent and apply it directly to ENE MS-ARGB",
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
    ene_box.append(&ene_act_row);
    rgb_body.append(&ene_box);

    // Wire ARGB preview controls (100% local UI updates, zero hardware I/O)
    for (src, btn) in src_btns.borrow().iter() {
        let target_src = *src;
        let all_s = Rc::clone(&src_btns);
        let src_state = Rc::clone(&argb_color_src);
        let c_state = Rc::clone(&argb_color);
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
        let rt_c = runtime.clone();
        btn.connect_clicked(move |_| {
            src_state.set(target_src);
            for (s, b) in all_s.borrow().iter() {
                set_pill_active(b, *s == target_src);
            }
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
        });
    }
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
    for (mode_val, btn) in mode_btns.borrow().iter() {
        let target_mode = *mode_val;
        let all_m = Rc::clone(&mode_btns);
        let m_state = Rc::clone(&argb_mode);
        let br_scale = ene_bright_scale.clone();
        btn.connect_clicked(move |_| {
            m_state.set(target_mode);
            for (m, b) in all_m.borrow().iter() {
                set_pill_active(b, *m == target_mode);
            }
            br_scale.set_opacity(if target_mode == RgbMode::Off { 0.5 } else { 1.0 });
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

    // Wire 1-click "Sync Selandia Theme Accent" button (runs off GTK main thread)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let src_state = Rc::clone(&argb_color_src);
        let all_s = Rc::clone(&src_btns);
        let all_m = Rc::clone(&mode_btns);
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
        let br_scale = ene_bright_scale.clone();
        let fb_lbl = ene_feedback.clone();
        let apply_b = apply_ene_btn.clone();

        sync_theme_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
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
                "正在同步当前 Selandia 主题强调色至主板 ARGB…",
                "Syncing active Selandia theme accent to motherboard ARGB…",
            ));

            let btn_done = btn.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let c_done = Rc::clone(&c_state);
            let src_done = Rc::clone(&src_state);
            let m_done = Rc::clone(&m_state);
            let all_s_done = Rc::clone(&all_s);
            let all_m_done = Rc::clone(&all_m);
            let swatch_done = swatch.clone();
            let hex_done = hex_lbl.clone();
            let br_scale_done = br_scale.clone();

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
                    btn_done.set_sensitive(true);
                    apply_done.set_sensitive(true);
                    match res {
                        Ok((theme_colors, plan)) => {
                            c_done.set(theme_colors.accent);
                            src_done.set(ArgbColorSource::ThemeAccent);
                            m_done.set(plan.mode);
                            for (s, b) in all_s_done.borrow().iter() {
                                set_pill_active(b, *s == ArgbColorSource::ThemeAccent);
                            }
                            for (m, b) in all_m_done.borrow().iter() {
                                set_pill_active(b, *m == plan.mode);
                            }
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
                                    "Synced Selandia theme accent {} ({}, {}% brightness).",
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

    // Wire "Apply Lighting" button (runs off GTK main thread)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let fb_lbl = ene_feedback;
        let sync_b = sync_theme_btn;

        apply_ene_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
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
                    btn_done.set_sensitive(true);
                    sync_done.set_sensitive(true);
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

    // ========================================================================
    // Subsection B: Razer DeathAdder V3 HyperSpeed (`1532:00c5`)
    // ========================================================================
    let razer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    razer_box.add_css_class("nyx-subcard");

    let razer_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_icon = safe_icon(
        Some("input-mouse-symbolic"),
        "preferences-desktop-peripherals-symbolic",
    );
    let razer_title = gtk4::Label::new(Some(tr(
        loc,
        "Razer 炼狱蝰蛇 V3 极速版",
        "Razer DeathAdder V3 HyperSpeed (1532:00c5)",
    )));
    razer_title.add_css_class("nyx-nav-title");
    razer_title.set_halign(gtk4::Align::Start);
    razer_title.set_hexpand(true);

    let (batt_kind, batt_txt) = format_razer_battery_badge(None, razer_access.get(), loc);
    let razer_batt_badge = gtk4::Label::new(None);
    set_badge_state(&razer_batt_badge, batt_kind, &batt_txt);
    razer_batt_badge.add_css_class("nyx-tabular");
    razer_batt_badge.set_visible(init_razer.is_some());

    let (rz_kind, rz_txt, rz_tip) = format_razer_status_badge(init_razer, loc);
    let razer_status_badge = gtk4::Label::new(None);
    set_badge_state(&razer_status_badge, rz_kind, &rz_txt);
    razer_status_badge.set_tooltip_text(Some(&rz_tip));

    razer_hdr.append(&razer_icon);
    razer_hdr.append(&razer_title);
    razer_hdr.append(&razer_batt_badge);
    razer_hdr.append(&razer_status_badge);
    razer_box.append(&razer_hdr);

    // Clear udev permission hint banner when `RootOnlyNeedsUdev` / `ReadOnly`
    let razer_udev_hint = gtk4::Label::new(Some(razer_udev_permission_hint(loc)));
    razer_udev_hint.add_css_class("nyx-badge");
    razer_udev_hint.add_css_class("nyx-badge-warn");
    razer_udev_hint.set_halign(gtk4::Align::Start);
    razer_udev_hint.set_wrap(true);
    razer_udev_hint.set_xalign(0.0);
    razer_udev_hint.set_visible(matches!(
        razer_access.get(),
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    ));
    razer_box.append(&razer_udev_hint);

    // DPI preset pills + SpinButton (`100..=26000`)
    let razer_dpi: Rc<Cell<u16>> = Rc::new(Cell::new(1600));
    let razer_polling: Rc<Cell<PollingRate>> = Rc::new(Cell::new(PollingRate::Hz1000));
    let razer_sleep: Rc<Cell<u16>> = Rc::new(Cell::new(300));
    let suppress_razer_ui: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let dpi_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let dpi_lbl = gtk4::Label::new(Some(tr(loc, "传感器 DPI：", "Sensor DPI:")));
    dpi_lbl.add_css_class("nyx-caption");
    dpi_lbl.set_width_chars(11);
    dpi_lbl.set_xalign(0.0);

    let dpi_preset_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let dpi_preset_btns: Rc<RefCell<Vec<(u16, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for preset in RAZER_DPI_PRESETS {
        let btn = make_pill_button(&preset.to_string(), preset == 1600);
        btn.add_css_class("nyx-tabular");
        dpi_preset_box.append(&btn);
        dpi_preset_btns.borrow_mut().push((preset, btn));
    }

    let dpi_adj = gtk4::Adjustment::new(
        1600.0,
        f64::from(RAZER_MIN_DPI),
        f64::from(RAZER_MAX_DPI),
        50.0,
        200.0,
        0.0,
    );
    let dpi_spin = gtk4::SpinButton::builder()
        .adjustment(&dpi_adj)
        .climb_rate(50.0)
        .digits(0)
        .numeric(true)
        .width_chars(6)
        .build();
    dpi_spin.add_css_class("nyx-tabular");
    dpi_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 鼠标传感器 DPI",
        "Razer Mouse Sensor DPI",
    ))]);
    dpi_spin.set_tooltip_text(Some(tr(
        loc,
        "精确设置 Razer 鼠标传感器 DPI (100–26000)",
        "Set exact Razer mouse sensor DPI (100–26000)",
    )));

    let poll_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    poll_spacer.set_hexpand(true);

    let poll_lbl = gtk4::Label::new(Some(tr(loc, "USB 回报率：", "Polling Rate:")));
    poll_lbl.add_css_class("nyx-caption");

    let poll_choices = [PollingRate::Hz125, PollingRate::Hz500, PollingRate::Hz1000];
    let poll_btns: Rc<RefCell<Vec<(PollingRate, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let poll_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for rate in poll_choices {
        let btn = make_pill_button(&format!("{} Hz", rate.as_hz()), rate == PollingRate::Hz1000);
        btn.add_css_class("nyx-tabular");
        poll_box.append(&btn);
        poll_btns.borrow_mut().push((rate, btn));
    }

    dpi_row.append(&dpi_lbl);
    dpi_row.append(&dpi_preset_box);
    dpi_row.append(&dpi_spin);
    dpi_row.append(&poll_spacer);
    dpi_row.append(&poll_lbl);
    dpi_row.append(&poll_box);
    razer_box.append(&dpi_row);

    // Idle Sleep Timeout row (`60..=900s`)
    let sleep_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let sleep_lbl = gtk4::Label::new(Some(tr(loc, "无线休眠延时：", "Idle Sleep:")));
    sleep_lbl.add_css_class("nyx-caption");
    sleep_lbl.set_width_chars(11);
    sleep_lbl.set_xalign(0.0);

    let sleep_adj = gtk4::Adjustment::new(
        300.0,
        f64::from(RAZER_MIN_IDLE_SECS),
        f64::from(RAZER_MAX_IDLE_SECS),
        30.0,
        60.0,
        0.0,
    );
    let sleep_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&sleep_adj));
    sleep_scale.add_css_class("nyx-tactile-slider");
    sleep_scale.set_draw_value(false);
    sleep_scale.set_hexpand(true);
    sleep_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 无线鼠标休眠延时",
        "Razer Wireless Mouse Idle Sleep Timeout",
    ))]);
    sleep_scale.set_tooltip_text(Some(tr(
        loc,
        "设置鼠标无操作进入无线低功耗休眠的等待时间 (60s–900s)",
        "Set wireless idle sleep timeout before power saving (60s–900s)",
    )));
    set_pointer(&sleep_scale);

    let sleep_ro = gtk4::Label::new(Some(&format_idle_sleep_label(300, loc)));
    sleep_ro.add_css_class("nyx-metric-sm");
    sleep_ro.add_css_class("nyx-tabular");
    sleep_ro.set_width_chars(12);
    sleep_ro.set_xalign(1.0);

    sleep_row.append(&sleep_lbl);
    sleep_row.append(&sleep_scale);
    sleep_row.append(&sleep_ro);
    razer_box.append(&sleep_row);

    // Action row: feedback + Read Status + Apply Mouse Settings
    let razer_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_feedback = gtk4::Label::new(Some(tr(
        loc,
        "支持板载 DPI、USB 回报率与无线休眠写入；电量在设备可读时自动刷新。",
        "Configures onboard DPI, polling rate, and idle sleep; battery updates live when readable.",
    )));
    razer_feedback.add_css_class("nyx-caption");
    razer_feedback.set_halign(gtk4::Align::Start);
    razer_feedback.set_hexpand(true);
    razer_feedback.set_wrap(true);
    razer_feedback.set_xalign(0.0);

    let read_razer_btn = gtk4::Button::with_label(tr(loc, "读取状态", "Read Status"));
    read_razer_btn.add_css_class("nyx-pill-btn");
    set_pointer(&read_razer_btn);

    let apply_razer_btn = gtk4::Button::with_label(tr(loc, "应用鼠标设置", "Apply Mouse Settings"));
    apply_razer_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_razer_btn);

    if runtime.read_only_mode {
        read_razer_btn.set_sensitive(false);
        read_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_razer_btn.set_sensitive(false);
        apply_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        read_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "从 Razer 鼠标读取实时电量、充电状态与当前板载参数",
            "Read live battery, charging state, and current onboard settings from Razer mouse",
        )));
        apply_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "将 DPI、USB 回报率与无线休眠延时写入 Razer 鼠标板载存储",
            "Write DPI, polling rate, and idle sleep timeout to Razer mouse onboard memory",
        )));
    }

    razer_act_row.append(&razer_feedback);
    razer_act_row.append(&read_razer_btn);
    razer_act_row.append(&apply_razer_btn);
    razer_box.append(&razer_act_row);
    rgb_body.append(&razer_box);

    // Wire Razer local controls
    for (preset, btn) in dpi_preset_btns.borrow().iter() {
        let target_dpi = *preset;
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_c = dpi_spin.clone();
        btn.connect_clicked(move |_| {
            d_state.set(target_dpi);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == target_dpi);
            }
            sup.set(true);
            spin_c.set_value(f64::from(target_dpi));
            sup.set(false);
        });
    }
    {
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        dpi_spin.connect_value_changed(move |sp| {
            if sup.get() {
                return;
            }
            let v = (sp.value().round() as u16).clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            d_state.set(v);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == v);
            }
        });
    }
    for (rate, btn) in poll_btns.borrow().iter() {
        let target_rate = *rate;
        let all_p = Rc::clone(&poll_btns);
        let p_state = Rc::clone(&razer_polling);
        btn.connect_clicked(move |_| {
            p_state.set(target_rate);
            for (r, b) in all_p.borrow().iter() {
                set_pill_active(b, *r == target_rate);
            }
        });
    }
    {
        let s_state = Rc::clone(&razer_sleep);
        let ro = sleep_ro.clone();
        let sup = Rc::clone(&suppress_razer_ui);
        sleep_scale.connect_value_changed(move |sc| {
            if sup.get() {
                return;
            }
            let secs = ((sc.value() / 10.0).round() as u16 * 10)
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            s_state.set(secs);
            ro.set_text(&format_idle_sleep_label(secs, loc));
        });
    }

    // Shared closure: apply a live `MouseStatus` reading onto the Razer UI controls
    let apply_mouse_status_to_ui: Rc<dyn Fn(&MouseStatus)> = {
        let batt_b = razer_batt_badge.clone();
        let dpi_s = Rc::clone(&razer_dpi);
        let poll_s = Rc::clone(&razer_polling);
        let sleep_s = Rc::clone(&razer_sleep);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_w = dpi_spin.clone();
        let dpi_btns = Rc::clone(&dpi_preset_btns);
        let poll_bs = Rc::clone(&poll_btns);
        let sl_adj = sleep_adj.clone();
        let sl_ro = sleep_ro.clone();
        Rc::new(move |status: &MouseStatus| {
            let (bk, bt) =
                format_razer_battery_badge(Some(status.battery), Some(AccessStatus::ReadWrite), loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(true);

            let dpi_val = status.dpi.x.clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            dpi_s.set(dpi_val);
            sup.set(true);
            spin_w.set_value(f64::from(dpi_val));
            for (p, b) in dpi_btns.borrow().iter() {
                set_pill_active(b, *p == dpi_val);
            }
            if let Ok(rate) = PollingRate::from_hz(status.polling_rate_hz) {
                poll_s.set(rate);
                for (r, b) in poll_bs.borrow().iter() {
                    set_pill_active(b, *r == rate);
                }
            }
            let sleep_val = status
                .idle_sleep_seconds
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            sleep_s.set(sleep_val);
            sl_adj.set_value(f64::from(sleep_val));
            sl_ro.set_text(&format_idle_sleep_label(sleep_val, loc));
            sup.set(false);
        })
    };

    // Shared closure: trigger background read-only Razer status/battery query
    let trigger_razer_read: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&razer_dev_path);
        let apply_ui = Rc::clone(&apply_mouse_status_to_ui);
        let read_b = read_razer_btn.clone();
        let apply_b = apply_razer_btn.clone();
        let fb_lbl = razer_feedback.clone();
        Rc::new(move |show_toast: bool| {
            if rt.read_only_mode {
                return;
            }
            let cached_path = path_ref.borrow().clone();
            read_b.set_sensitive(false);
            apply_b.set_sensitive(false);

            let read_done = read_b.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let apply_ui_done = Rc::clone(&apply_ui);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || read_razer_status_blocking(cached_path))
                        .await
                        .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    read_done.set_sensitive(true);
                    apply_done.set_sensitive(true);
                    match res {
                        Ok(status) => {
                            apply_ui_done(&status);
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已读取 Razer 鼠标状态：{} DPI · {} Hz · 电量 {}%。",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                                UiLocale::EnUs => format!(
                                    "Loaded Razer mouse status: {} DPI · {} Hz · {}% battery.",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                            };
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                    }
                },
            );
        })
    };

    // Wire "Read Status" button
    {
        let read_fn = Rc::clone(&trigger_razer_read);
        read_razer_btn.connect_clicked(move |_| {
            read_fn(true);
        });
    }

    // Wire "Apply Mouse Settings" button (off main thread, clean error toast on permission denied)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&razer_dev_path);
        let d_state = Rc::clone(&razer_dpi);
        let p_state = Rc::clone(&razer_polling);
        let s_state = Rc::clone(&razer_sleep);
        let batt_b = razer_batt_badge.clone();
        let read_b = read_razer_btn;
        let fb_lbl = razer_feedback;

        apply_razer_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let dpi_val = d_state.get().clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            let poll_val = p_state.get();
            let sleep_val = s_state.get().clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            read_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在写入 Razer 鼠标板载参数…",
                "Applying Razer mouse onboard settings…",
            ));

            let btn_done = btn.clone();
            let read_done = read_b.clone();
            let batt_done = batt_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_razer_settings_blocking(cached_path, dpi_val, poll_val, sleep_val)
                    })
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    read_done.set_sensitive(true);
                    match res {
                        Ok(summary) => {
                            if let Some(batt) = summary.battery {
                                let (bk, bt) = format_razer_battery_badge(
                                    Some(batt),
                                    Some(AccessStatus::ReadWrite),
                                    loc,
                                );
                                set_badge_state(&batt_done, bk, &bt);
                                batt_done.set_visible(true);
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已应用 Razer 鼠标设置：{} DPI · {} Hz · 休眠 {}s。",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
                                ),
                                UiLocale::EnUs => format!(
                                    "Applied Razer mouse settings: {} DPI · {} Hz · {}s idle sleep.",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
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

    // Shared closure: apply a fresh read-only `probe_hidraw_devices()` result to UI badges
    type ProbeUiApplier = Rc<dyn Fn(&[HidrawDeviceInfo], bool)>;
    let apply_probe_to_ui: ProbeUiApplier = {
        let sum_b = summary_badge;
        let ene_b = ene_status_badge;
        let rz_b = razer_status_badge;
        let batt_b = razer_batt_badge;
        let udev_h = razer_udev_hint;
        let ene_p = Rc::clone(&ene_dev_path);
        let rz_p = Rc::clone(&razer_dev_path);
        let rz_acc = Rc::clone(&razer_access);
        let read_fn = Rc::clone(&trigger_razer_read);
        let ro_mode = runtime.read_only_mode;
        Rc::new(move |devices: &[HidrawDeviceInfo], auto_read_battery: bool| {
            let (sk, st) = format_rgb_summary_badge(Some(devices), loc);
            set_badge_state(&sum_b, sk, &st);

            let ene = select_ene_argb_device(devices);
            *ene_p.borrow_mut() = ene.map(|d| d.dev_path.clone());
            let (ek, et, etip) = format_ene_status_badge(ene, loc);
            set_badge_state(&ene_b, ek, &et);
            ene_b.set_tooltip_text(Some(&etip));

            let razer = select_razer_control_device(devices);
            *rz_p.borrow_mut() = razer.map(|d| d.dev_path.clone());
            let acc = razer.map(|d| d.permissions.status);
            rz_acc.set(acc);
            let (rk, rt_txt, rtip) = format_razer_status_badge(razer, loc);
            set_badge_state(&rz_b, rk, &rt_txt);
            rz_b.set_tooltip_text(Some(&rtip));

            udev_h.set_visible(matches!(
                acc,
                Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
            ));
            let (bk, bt) = format_razer_battery_badge(None, acc, loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(razer.is_some());

            if auto_read_battery && !ro_mode && acc == Some(AccessStatus::ReadWrite) {
                read_fn(false);
            }
        })
    };

    // Wire read-only Rescan button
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

    // If built during fast cold-start (`hidraw_devices == None`), trigger a single non-blocking
    // read-only probe off the GTK main thread; if already hydrated and Razer is `ReadWrite` in
    // interactive mode, read live battery/telemetry off the main thread (NEVER sends writes!).
    if initial.hidraw_devices.is_none() {
        let apply_done = Rc::clone(&apply_probe_to_ui);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(|| probe_hidraw_devices().unwrap_or_default())
                    .await
                    .unwrap_or_default()
            },
            move |devices| {
                apply_done(&devices, true);
            },
        );
    } else if !runtime.read_only_mode && razer_access.get() == Some(AccessStatus::ReadWrite) {
        trigger_razer_read(false);
    }

    rgb_card
}

fn filter_apps_for_role(
    all_apps: &[DesktopAppEntry],
    role: DefaultAppRole,
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let cat_needle = match role {
        DefaultAppRole::Browser => "WebBrowser",
        DefaultAppRole::FileManager => "FileManager",
        DefaultAppRole::Terminal => "TerminalEmulator",
        DefaultAppRole::Editor => "TextEditor",
        DefaultAppRole::ImageViewer => "Viewer",
        DefaultAppRole::VideoPlayer => "Video",
    };

    let label_for_id = |id: &str| -> String {
        if let Some(entry) = all_apps.iter().find(|a| a.desktop_id == id) {
            format_desktop_app_label(entry, locale)
        } else {
            id.to_string()
        }
    };

    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(cur) = current_id
        && !cur.is_empty()
        && cur.ends_with(".desktop")
    {
        out.push((cur.to_string(), label_for_id(cur)));
    }

    for app in all_apps {
        if app.categories.iter().any(|c| c.contains(cat_needle))
            && !out.iter().any(|(id, _)| id == &app.desktop_id)
        {
            out.push((
                app.desktop_id.clone(),
                format_desktop_app_label(app, locale),
            ));
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

fn monitors_differ(a: &[EditableMonitor], b: &[EditableMonitor]) -> bool {
    if a.len() != b.len() {
        return true;
    }
    a.iter().zip(b.iter()).any(|(x, y)| {
        x.raw.name != y.raw.name
            || x.selected_mode_idx != y.selected_mode_idx
            || (x.scale - y.scale).abs() > 0.005
            || x.transform != y.transform
            || x.pos_x != y.pos_x
            || x.pos_y != y.pos_y
            || x.vrr_enabled != y.vrr_enabled
            || x.vrr_on_demand != y.vrr_on_demand
    })
}

fn populate_mode_string_list(list: &gtk4::StringList, mon: &EditableMonitor) {
    while list.n_items() > 0 {
        list.remove(0);
    }
    for mode in &mon.raw.modes {
        let pref = if mode.is_preferred { " ★" } else { "" };
        list.append(&format!(
            "{}x{} @ {:.0}Hz{pref}",
            mode.width,
            mode.height,
            mode.refresh_hz()
        ));
    }
}

async fn dispatch_niri_output_configs(
    read_only_mode: bool,
    niri: Option<NiriClient>,
    configs: Vec<EditableMonitor>,
) -> Result<(), String> {
    if read_only_mode {
        return Err("read-only mode".to_string());
    }
    let Some(client_c) = niri else {
        return Err("niri compositor IPC unavailable".to_string());
    };
    for m in configs {
        if let Some(mode) = m.active_mode() {
            client_c
                .output_action(
                    &m.raw.name,
                    NiriOutputAction::Mode {
                        width: mode.width,
                        height: mode.height,
                        refresh: Some(mode.refresh_hz()),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        client_c
            .output_action(&m.raw.name, NiriOutputAction::Scale(m.scale))
            .await
            .map_err(|e| e.to_string())?;
        client_c
            .output_action(&m.raw.name, NiriOutputAction::Transform(m.transform.clone()))
            .await
            .map_err(|e| e.to_string())?;
        client_c
            .output_action(
                &m.raw.name,
                NiriOutputAction::Position {
                    x: m.pos_x,
                    y: m.pos_y,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        if m.raw.vrr_supported {
            client_c
                .set_output_vrr(&m.raw.name, m.vrr_enabled, m.vrr_on_demand)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn show_10s_auto_revert_dialog(
    overlay: &gtk4::Overlay,
    runtime: &StudioRuntime,
    loc: UiLocale,
    proposed: Vec<EditableMonitor>,
    previous: Vec<EditableMonitor>,
    live_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    status_lbl: gtk4::Label,
    sync_controls_ui: Rc<dyn Fn()>,
    active_revert_dialog: Rc<Cell<bool>>,
    apply_btn: gtk4::Button,
) {
    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nyx-revert-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    dialog.add_css_class("nyx-revert-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(440, -1);

    let title = gtk4::Label::new(Some(tr(
        loc,
        "确认保留当前显示配置？",
        "Keep Current Display Configuration?",
    )));
    title.add_css_class("nyx-section-title");
    title.set_halign(gtk4::Align::Start);

    let countdown_lbl = gtk4::Label::new(Some(tr(
        loc,
        "若画面显示正常请点击保留；否则将在 10 秒后自动还原先前设置。",
        "Click Keep Changes if the display looks right; reverting automatically in 10 seconds.",
    )));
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

    let revert_btn = gtk4::Button::with_label(tr(loc, "立即还原", "Revert Now"));
    revert_btn.add_css_class("nyx-pill-btn");
    set_pointer(&revert_btn);

    let keep_btn = gtk4::Button::with_label(tr(loc, "保留当前配置", "Keep Changes"));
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
        let sync_c = Rc::clone(&sync_controls_ui);
        let active_c = Rc::clone(&active_revert_dialog);
        let apply_c = apply_btn.clone();

        Rc::new(move || {
            if flag.replace(true) {
                return;
            }
            overlay_c.remove_overlay(&scrim_c);
            active_c.set(false);
            apply_c.set_sensitive(false);
            *mons_c.borrow_mut() = prev_c.clone();
            let ro_bg = rt_c.read_only_mode;
            let niri_bg = rt_c.niri.clone();
            let prev_bg = prev_c.clone();
            rt_c.tokio_rt.spawn(async move {
                let _ = dispatch_niri_output_configs(ro_bg, niri_bg, prev_bg).await;
            });
            sync_c();
            status_c.set_text(tr(
                loc,
                "已安全还原先前的显示器分辨率、缩放与刷新率设置。",
                "Reverted safely to previous resolution, scale, and VRR settings.",
            ));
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
        let active_c = Rc::clone(&active_revert_dialog);
        let apply_c = apply_btn;

        keep_btn.connect_clicked(move |_| {
            if flag.replace(true) {
                return;
            }
            overlay_c.remove_overlay(&scrim_c);
            active_c.set(false);
            apply_c.set_sensitive(true);

            let typed_cfgs: Vec<DisplayOutputConfig> =
                prop_c.iter().map(EditableMonitor::to_display_config).collect();
            let kdl_text = render_display_settings_kdl(&typed_cfgs);

            if rt_c.read_only_mode {
                *base_c.borrow_mut() = prop_c.clone();
                status_c.set_text(tr(loc, "预览模式：已确认显示配置。", "Preview mode: confirmed."));
                return;
            }

            let root_cfg = rt_c.niri_root_config.clone();
            let target_kdl = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/display-settings.kdl");
            let status_done = status_c.clone();
            let base_done = Rc::clone(&base_c);
            let prop_done = prop_c.clone();
            rt_c.spawn_on_main(
                async move { atomic_write_kdl_validated(&root_cfg, &target_kdl, &kdl_text).await },
                move |res| match res {
                    Ok(()) => {
                        *base_done.borrow_mut() = prop_done;
                        status_done.set_text(tr(
                            loc,
                            "已通过语法校验并保存至 display-settings.kdl。",
                            "Validated and saved to display-settings.kdl.",
                        ));
                    }
                    Err(_) => status_done.set_text(tr(
                        loc,
                        "语法校验未通过，已自动回滚原文件。",
                        "Validation failed; rolled back automatically.",
                    )),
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
        countdown_lbl.set_text(&match loc {
            UiLocale::ZhCn => format!("将在 {next} 秒后自动还原先前显示配置…"),
            UiLocale::EnUs => format!("Reverting automatically in {next} seconds..."),
        });
        if next == 0 {
            rev_tick();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn snap_drag_coordinate(start: i32, delta_px: f64, scale_f: f64) -> i32 {
    if !delta_px.is_finite() || !scale_f.is_finite() || scale_f <= 0.0001 {
        return start;
    }
    (((f64::from(start) + delta_px / scale_f) / 4.0).round() as i32) * 4
}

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

    cr.set_source_rgba(
        f64::from(r.surface_sunken.r) / 255.0,
        f64::from(r.surface_sunken.g) / 255.0,
        f64::from(r.surface_sunken.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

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
    let scale_f = ((w - 80.0) / span_w)
        .min((h - 30.0) / span_h)
        .clamp(0.02, 0.16);
    let origin_x = (w - span_w * scale_f) * 0.5 - f64::from(min_x) * scale_f;
    let origin_y = (h - span_h * scale_f) * 0.5 - f64::from(min_y) * scale_f;

    let bezel_r = f64::from(theme.geometry.card_radius_px.max(6));
    let rounded_monitor_path = |cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, rad: f64| {
        let rr = rad.min(width * 0.25).min(height * 0.25).max(2.0);
        cr.new_sub_path();
        cr.arc(x + width - rr, y + rr, rr, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(x + width - rr, y + height - rr, rr, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(x + rr, y + height - rr, rr, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(x + rr, y + rr, rr, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.close_path();
    };

    // Subtle grid snap guidelines aligned with the currently selected monitor
    if let Some(sel_m) = monitors.get(selected_idx) {
        let (slw, slh) = sel_m.logical_size();
        let sx = origin_x + f64::from(sel_m.pos_x) * scale_f;
        let sy = origin_y + f64::from(sel_m.pos_y) * scale_f;
        let sw = f64::from(slw) * scale_f;
        let sh = f64::from(slh) * scale_f;

        let _ = cr.save();
        cr.set_source_rgba(
            f64::from(r.accent.r) / 255.0,
            f64::from(r.accent.g) / 255.0,
            f64::from(r.accent.b) / 255.0,
            if dark { 0.22 } else { 0.26 },
        );
        cr.set_line_width(1.0);
        cr.set_dash(&[4.0, 4.0], 0.0);
        for gx_snap in [sx, sx + sw] {
            cr.move_to(gx_snap, 0.0);
            cr.line_to(gx_snap, h);
        }
        for gy_snap in [sy, sy + sh] {
            cr.move_to(0.0, gy_snap);
            cr.line_to(w, gy_snap);
        }
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    for (idx, m) in monitors.iter().enumerate() {
        let (lw, lh) = m.logical_size();
        let rx = origin_x + f64::from(m.pos_x) * scale_f;
        let ry = origin_y + f64::from(m.pos_y) * scale_f;
        let rw = f64::from(lw) * scale_f;
        let rh = f64::from(lh) * scale_f;

        // Crisp rounded monitor bezel clipped cleanly
        let _ = cr.save();
        rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
        cr.clip();

        cr.set_source_rgba(
            f64::from(r.surface_card.r) / 255.0,
            f64::from(r.surface_card.g) / 255.0,
            f64::from(r.surface_card.b) / 255.0,
            0.97,
        );
        cr.rectangle(rx, ry, rw, rh);
        let _ = cr.fill();

        let rail_px = (f64::from(theme.geometry.rail_width_px) * scale_f).max(6.0);
        cr.set_source_rgba(
            f64::from(r.accent.r) / 255.0,
            f64::from(r.accent.g) / 255.0,
            f64::from(r.accent.b) / 255.0,
            0.26,
        );
        cr.rectangle(rx, ry, rail_px, rh);
        let _ = cr.fill();

        let inner_x = rx + rail_px + 5.0;
        let inner_w = (rw - rail_px - 10.0).max(20.0);
        let col_w = (inner_w - 4.0) * 0.5;
        cr.set_source_rgba(
            f64::from(r.surface_high.r) / 255.0,
            f64::from(r.surface_high.g) / 255.0,
            f64::from(r.surface_high.b) / 255.0,
            0.85,
        );
        rounded_monitor_path(cr, inner_x, ry + 5.0, col_w, (rh - 10.0).max(12.0), (bezel_r - 2.0).max(2.0));
        let _ = cr.fill();
        rounded_monitor_path(
            cr,
            inner_x + col_w + 4.0,
            ry + 5.0,
            col_w,
            (rh - 10.0).max(12.0),
            (bezel_r - 2.0).max(2.0),
        );
        let _ = cr.fill();
        let _ = cr.restore();

        if idx == selected_idx {
            // Soft outer accent glow halo + sharp accent selection bezel
            cr.set_source_rgba(
                f64::from(r.accent.r) / 255.0,
                f64::from(r.accent.g) / 255.0,
                f64::from(r.accent.b) / 255.0,
                0.28,
            );
            cr.set_line_width(5.0);
            rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
            let _ = cr.stroke();

            cr.set_source_rgba(
                f64::from(r.accent.r) / 255.0,
                f64::from(r.accent.g) / 255.0,
                f64::from(r.accent.b) / 255.0,
                1.0,
            );
            cr.set_line_width(2.2);
        } else {
            cr.set_source_rgba(
                f64::from(r.hairline_strong.r) / 255.0,
                f64::from(r.hairline_strong.g) / 255.0,
                f64::from(r.hairline_strong.b) / 255.0,
                0.85,
            );
            cr.set_line_width(1.2);
        }
        rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
        let _ = cr.stroke();

        let _ = cr.save();
        let inset = 4.0;
        let clip_w = (rw - inset * 2.0).max(8.0);
        let clip_h = (rh - inset * 2.0).max(8.0);
        rounded_monitor_path(
            cr,
            rx + inset,
            ry + inset,
            clip_w,
            clip_h,
            (bezel_r - 2.0).max(2.0),
        );
        cr.clip();

        cr.select_font_face(
            &theme.mono_family,
            cairo::FontSlant::Normal,
            cairo::FontWeight::Bold,
        );
        cr.set_font_size(12.0);
        cr.set_source_rgba(
            f64::from(r.ink.r) / 255.0,
            f64::from(r.ink.g) / 255.0,
            f64::from(r.ink.b) / 255.0,
            1.0,
        );
        cr.move_to(inner_x + 8.0, ry + 24.0);
        let _ = cr.show_text(&m.raw.name);

        if let Some(mode) = m.active_mode() {
            cr.select_font_face(
                &theme.mono_family,
                cairo::FontSlant::Normal,
                cairo::FontWeight::Normal,
            );
            cr.set_font_size(10.5);
            cr.set_source_rgba(
                f64::from(r.ink_secondary.r) / 255.0,
                f64::from(r.ink_secondary.g) / 255.0,
                f64::from(r.ink_secondary.b) / 255.0,
                1.0,
            );
            let line2 = format!("{}x{} @ {:.0}Hz", mode.width, mode.height, mode.refresh_hz());
            cr.move_to(inner_x + 8.0, ry + 41.0);
            let _ = cr.show_text(&line2);

            let rot_tag = match m.transform.as_str() {
                "normal" => "0°",
                "90" => "90°",
                "180" => "180°",
                "270" => "270°",
                other => other,
            };
            let badge_txt = format!("{:.2}x · {} · {lw}x{lh}", m.scale, rot_tag);
            if let Ok(ext) = cr.text_extents(&badge_txt) {
                let bw = (ext.width() + 14.0).min((inner_w - 12.0).max(40.0));
                let bh = 18.0;
                let bx = inner_x + 8.0;
                let by = (ry + rh - bh - 7.0).max(ry + 48.0);
                if by + bh <= ry + rh - 2.0 {
                    cr.set_source_rgba(
                        f64::from(r.accent_container.r) / 255.0,
                        f64::from(r.accent_container.g) / 255.0,
                        f64::from(r.accent_container.b) / 255.0,
                        0.95,
                    );
                    rounded_monitor_path(cr, bx, by, bw, bh, 4.0);
                    let _ = cr.fill();

                    cr.set_source_rgba(
                        f64::from(r.on_accent_container.r) / 255.0,
                        f64::from(r.on_accent_container.g) / 255.0,
                        f64::from(r.on_accent_container.b) / 255.0,
                        1.0,
                    );
                    cr.set_font_size(9.5);
                    cr.move_to(bx + 7.0, by + 12.5);
                    let _ = cr.show_text(&badge_txt);
                }
            }
        }
        let _ = cr.restore();
    }

    (scale_f, origin_x, origin_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_hidpi_output() -> NiriOutput {
        NiriOutput {
            name: "DP-1".into(),
            make: String::new(),
            model: String::new(),
            serial: None,
            physical_size: Some([600, 340]),
            modes: vec![NiriOutputMode {
                width: 3840,
                height: 2160,
                refresh_rate: 160_000,
                is_preferred: true,
            }],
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
                transform: "normal".into(),
            }),
        }
    }

    #[test]
    fn editable_monitor_respects_vrr_enabled_and_swaps_rotated_logical_dimensions() {
        let fallback = fallback_preview_output();
        assert_eq!(fallback.name, "Display-1");
        assert_eq!(fallback.modes[0].width, 1920);
        assert_eq!(fallback.modes[0].height, 1080);

        let mut out = test_hidpi_output();
        out.vrr_supported = true;
        out.vrr_enabled = false;
        let mut mon = EditableMonitor::from_niri(out);
        assert!(!mon.vrr_enabled);
        assert_eq!(mon.logical_size(), (3072, 1728));

        mon.transform = "90".to_string();
        assert_eq!(mon.logical_size(), (1728, 3072));

        mon.transform = "flipped-270".to_string();
        assert_eq!(mon.logical_size(), (1728, 3072));

        mon.transform = "180".to_string();
        assert_eq!(mon.logical_size(), (3072, 1728));
    }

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

        // Simulate Studio widget edits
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
    fn snap_drag_coordinate_monitors_differ_and_to_display_config_work() {
        assert_eq!(snap_drag_coordinate(0, 10.0, 0.05), 200);
        assert_eq!(snap_drag_coordinate(120, -5.0, 0.05), 20);
        assert_eq!(snap_drag_coordinate(3072, 10.0, 0.0), 3072);
        assert_eq!(snap_drag_coordinate(100, f64::NAN, 0.05), 100);

        let a = EditableMonitor::from_niri(test_hidpi_output());
        let mut b = a.clone();
        assert!(!monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&b)));

        b.pos_x = 3072;
        b.scale = 1.5;
        b.transform = "90".into();
        b.vrr_enabled = true;
        b.vrr_on_demand = true;
        assert!(monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&b)));

        let cfg = b.to_display_config();
        assert_eq!(cfg.name, b.raw.name);
        assert_eq!(cfg.position, Some((3072, b.pos_y)));
        assert!((cfg.scale - 1.5).abs() < 1e-6);
        assert_eq!(cfg.transform, "90");
        assert!(cfg.vrr_enabled && cfg.vrr_on_demand);
    }

    #[test]
    fn hardware_rgb_badges_errors_and_device_selection_obey_single_language_copy() {
        let mk_dev = |name: &str,
                      driver: KnownDriver,
                      is_ctrl: bool,
                      status: AccessStatus|
         -> HidrawDeviceInfo {
            HidrawDeviceInfo {
                hidraw_name: name.into(),
                dev_path: PathBuf::from(format!("/dev/{name}")),
                sysfs_path: PathBuf::from(format!("/sys/class/hidraw/{name}")),
                bus_type: 3,
                vendor_id: 0,
                product_id: 0,
                vid_pid: "0000:0000".into(),
                kernel_driver: Some("hid-generic".into()),
                hid_name: None,
                hid_phys: None,
                hid_uniq: None,
                modalias: None,
                usb_manufacturer: None,
                usb_product: None,
                interface_number: Some(0),
                interface_class: None,
                interface_subclass: None,
                interface_protocol: None,
                permissions: selandia_rgb::DevicePermissions {
                    mode_octal: Some("0600".into()),
                    has_posix_acl: status == AccessStatus::ReadWrite,
                    readable: status != AccessStatus::RootOnlyNeedsUdev
                        && status != AccessStatus::MissingNode,
                    writable: status == AccessStatus::ReadWrite,
                    status,
                },
                ioctl_info: None,
                report_descriptor: None,
                driver,
                is_control_interface: is_ctrl,
                notes: None,
            }
        };

        let ene_rw = mk_dev("hidraw5", KnownDriver::EneMsArgb, true, AccessStatus::ReadWrite);
        let ene_udev = mk_dev(
            "hidraw5",
            KnownDriver::EneMsArgb,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_aux = mk_dev(
            "hidraw8",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_udev = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_rw = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadWrite,
        );
        let razer_ro = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadOnly,
        );
        let maxsun = mk_dev(
            "hidraw3",
            KnownDriver::MaxsunCompanionHid,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );

        let probed = vec![maxsun, ene_rw.clone(), razer_aux, razer_udev.clone()];
        assert_eq!(
            select_ene_argb_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw5")
        );
        assert_eq!(
            select_razer_control_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw7")
        );

        let sample_errors = [
            RgbError::PermissionDenied {
                path: PathBuf::from("/dev/hidraw7"),
            },
            RgbError::DeviceNotFound("missing".into()),
            RgbError::RazerBusy { attempts: 5 },
            RgbError::Timeout { timeout_ms: 500 },
            RgbError::UnsupportedPollingRate(250),
            RgbError::Cli("join error".into()),
        ];

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };

            for devs_opt in [None, Some(probed.as_slice()), Some(&[][..])] {
                let (_k, txt) = format_rgb_summary_badge(devs_opt, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for ene_opt in [Some(&ene_rw), Some(&ene_udev), None] {
                let (_k, txt, tip) = format_ene_status_badge(ene_opt, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for rz_opt in [Some(&razer_rw), Some(&razer_udev), Some(&razer_ro), None] {
                let (k, txt, tip) = format_razer_status_badge(rz_opt, loc);
                if matches!(
                    rz_opt.map(|d| d.permissions.status),
                    Some(AccessStatus::RootOnlyNeedsUdev)
                ) {
                    assert_eq!(k, BadgeKind::Warn);
                    assert!(txt.contains("65-selandia-rgb.rules"));
                }
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for (batt, acc) in [
                (
                    Some(BatteryStatus {
                        raw_level: 210,
                        percent: 82,
                        charging: true,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (
                    Some(BatteryStatus {
                        raw_level: 20,
                        percent: 8,
                        charging: false,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (None, Some(AccessStatus::RootOnlyNeedsUdev)),
                (None, Some(AccessStatus::ReadWrite)),
                (None, None),
            ] {
                let (_k, txt) = format_razer_battery_badge(batt, acc, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, razer_udev_permission_hint(loc)),
                Ok(())
            );
            for secs in [60, 150, 300, 900] {
                let txt = format_idle_sleep_label(secs, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for mode in [RgbMode::Static, RgbMode::Breath, RgbMode::Off] {
                let txt = format_rgb_mode_label(mode, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, txt), Ok(()));
            }
            for err in &sample_errors {
                let txt = format_rgb_error_copy(err, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
        }
    }
}
