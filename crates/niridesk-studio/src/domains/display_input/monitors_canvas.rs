//! Domain 3 Submodule — Interactive Multi-Monitor Spatial Canvas & 10s Auto-Revert
//! (`display-canvas` inside Sub-Tab 1 `"monitors"`).
//!
//! - **What this file owns**:
//!   1. `EditableMonitor` view-model wrapping `niridesk_sys::NiriOutput` (resolution/refresh modes,
//!      fractional scale presets, rotation transforms, `(x, y)` 4px grid coordinates, and VRR).
//!   2. Interactive Cairo multi-monitor topology canvas (`draw_monitors_canvas`) with drag gestures
//!      and theme-reactive color rendering (`coord.on_theme_changed`).
//!   3. Live Niri IPC application (`dispatch_niri_output_configs`) gated behind a 10-second
//!      auto-revert confirmation overlay (`show_10s_auto_revert_dialog`) that writes
//!      `conf/display-settings.kdl` via `atomic_write_kdl_validated` only upon user confirmation.
//! - **Explicitly does NOT touch**: Never writes `conf/input.kdl` or `conf/desktop-settings.kdl`,
//!   never hardcodes physical monitor connector names (e.g. `DP-*` / `HDMI-*`), and never
//!   invokes Niri IPC in `read_only_mode` or unit tests.
//! - **Fault-isolation & safety boundaries**: Uses an `active_revert_dialog` guard so concurrent
//!   display applies cannot overlap, and automatically restores previous output settings after 10s
//!   if the user does not confirm visibility.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DisplayOutputConfig, EdidFallbackReason, NiriClient, NiriLogicalOutput, NiriOutput,
    NiriOutputAction, NiriOutputMode, OutputIdentityMode, atomic_write_kdl_validated,
    render_display_settings_kdl,
};

use crate::domains::{
    DomainCoordinator, SegmentedControl, build_list, build_list_row, build_section_card,
    build_segmented, labeled_field, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const SCALE_PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const TRANSFORM_SLUGS: [&str; 4] = ["normal", "90", "180", "270"];

#[derive(Clone)]
pub(super) struct EditableMonitor {
    pub raw: NiriOutput,
    pub selected_mode_idx: usize,
    pub scale: f64,
    pub transform: String,
    pub pos_x: i32,
    pub pos_y: i32,
    pub vrr_enabled: bool,
    pub vrr_on_demand: bool,
    pub identity_mode: OutputIdentityMode,
}

impl EditableMonitor {
    pub(super) fn from_niri(out: NiriOutput) -> Self {
        let selected_mode_idx = out
            .current_mode
            .unwrap_or(0)
            .min(out.modes.len().saturating_sub(1));
        let (scale, transform, pos_x, pos_y) = match out.logical {
            Some(ref l) => (l.scale, l.transform.to_ascii_lowercase(), l.x, l.y),
            None => (1.0, "normal".into(), 0, 0),
        };
        Self {
            selected_mode_idx,
            scale,
            transform,
            pos_x,
            pos_y,
            vrr_enabled: out.vrr_enabled,
            vrr_on_demand: true,
            identity_mode: OutputIdentityMode::AutoEdid,
            raw: out,
        }
    }

    pub(super) fn active_mode(&self) -> Option<&NiriOutputMode> {
        self.raw.modes.get(self.selected_mode_idx)
    }

    pub(super) fn logical_size(&self) -> (u32, u32) {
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

    pub(super) fn to_display_config(&self, peers: &[&NiriOutput]) -> DisplayOutputConfig {
        let mode = self
            .active_mode()
            .map(|m| format!("{}x{}@{:.3}", m.width, m.height, m.refresh_hz()));
        let resolved = self.raw.resolve_kdl_selector(peers, self.identity_mode);
        DisplayOutputConfig {
            name: self.raw.name.clone(),
            enabled: true,
            mode,
            scale: self.scale,
            transform: self.transform.clone(),
            position: Some((self.pos_x, self.pos_y)),
            vrr_enabled: self.vrr_enabled,
            vrr_on_demand: self.vrr_on_demand,
            match_selector: Some(resolved.selector),
            identity_mode: self.identity_mode,
        }
    }
}

fn format_selector_hint(
    loc: UiLocale,
    mon: &EditableMonitor,
    peers: &[&NiriOutput],
) -> (String, &'static str) {
    let res = mon.raw.resolve_kdl_selector(peers, mon.identity_mode);
    let reason = match (loc, res.fallback_reason, res.uses_edid) {
        (UiLocale::ZhCn, None, true) => "将按 EDID 厂商/型号/序列号持久化匹配（换插口不串屏）",
        (UiLocale::EnUs, None, true) => {
            "Matched persistently by EDID make/model/serial across port swaps"
        }
        (UiLocale::ZhCn, None, false) => "已固定按物理显示接口名持久化写入配置",
        (UiLocale::EnUs, None, false) => "Matched persistently by physical connector name",
        (UiLocale::ZhCn, Some(EdidFallbackReason::PlaceholderSerial), _) => {
            "固件序列号为占位值且型号唯一，已安全降级为厂商与型号匹配"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::PlaceholderSerial), _) => {
            "Placeholder firmware serial with unique model; matched by make and model"
        }
        (UiLocale::ZhCn, Some(EdidFallbackReason::DuplicateModelWithoutSerial), _) => {
            "同型号多屏缺少唯一序列号，已自动回退物理接口名防串屏"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::DuplicateModelWithoutSerial), _) => {
            "Duplicate model without unique serial; fell back to connector name"
        }
        (UiLocale::ZhCn, Some(EdidFallbackReason::MissingEdid), _) => {
            "显示器未上报有效 EDID，已自动回退物理接口名"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::MissingEdid), _) => {
            "Valid EDID unavailable; fell back to connector name"
        }
    };
    (res.selector, reason)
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
        modes: vec![NiriOutputMode {
            width: 1920,
            height: 1080,
            refresh_rate: 60_000,
            is_preferred: true,
        }],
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

/// Parse per-output `variable-refresh-rate on-demand=...` hints from `conf/display-settings.kdl`
/// so opening the Multi-Monitor Canvas preserves Always-On VRR instead of silently overwriting it
/// back to On-Demand VRR.
fn parse_display_kdl_vrr_on_demand(kdl: &str) -> std::collections::HashMap<String, bool> {
    let mut map = std::collections::HashMap::new();
    let mut current_output: Option<String> = None;
    let mut brace_depth: i32 = 0;

    for raw in kdl.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if brace_depth == 0
            && let Some(rest) = line.strip_prefix("output ")
            && let Some(first_q) = rest.find('"')
            && let Some(rel_end) = rest[first_q + 1..].find('"')
        {
            current_output = Some(rest[first_q + 1..first_q + 1 + rel_end].to_string());
        }
        if let Some(ref out_name) = current_output
            && line.contains("variable-refresh-rate")
        {
            // Handle whitespace around `=` (`on-demand = true`) and inline single-line blocks.
            let compact: String = line.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            let on_demand = compact.contains("on-demand=true");
            map.insert(out_name.clone(), on_demand);
        }
        brace_depth += line.matches('{').count() as i32;
        brace_depth -= line.matches('}').count() as i32;
        if brace_depth <= 0 {
            brace_depth = 0;
            current_output = None;
        }
    }
    map
}

/// Build the initial `EditableMonitor` snapshot and format the Domain 3 hero readout badge.
pub(super) fn initial_monitors_and_hero_summary(
    initial: &StudioInitialData,
) -> (Vec<EditableMonitor>, String) {
    let raw_outputs = if initial.niri_outputs.is_empty() {
        vec![fallback_preview_output()]
    } else {
        initial.niri_outputs.clone()
    };
    let list: Vec<EditableMonitor> = raw_outputs
        .into_iter()
        .map(EditableMonitor::from_niri)
        .collect();
    let m = &list[0];
    let (lw, lh) = m.logical_size();
    let hz = m.active_mode().map_or(60.0, NiriOutputMode::refresh_hz);
    let summary = format!("{} · {:.0}Hz · {:.2}x ({lw}x{lh})", m.raw.name, hz, m.scale);
    (list, summary)
}

/// Build Card `"display-canvas"` for Sub-Tab 1 (`"monitors"`, `显示与画布`).
pub(super) fn build_monitors_canvas_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    initial_monitors: Vec<EditableMonitor>,
    loc: UiLocale,
) -> gtk4::Box {
    let monitors: Rc<RefCell<Vec<EditableMonitor>>> = Rc::new(RefCell::new(initial_monitors));
    let selected_idx = Rc::new(Cell::new(0_usize));

    let (canvas_card, canvas_actions, canvas_body) = build_section_card(
        tr(loc, "多显示器排列与显示模式", "Multi-Monitor Layout & Display Mode"),
        Some(tr(
            loc,
            "拖拽屏幕调整多屏坐标，配置分辨率、刷新率、分数缩放与 VRR，应用时具备 10 秒防黑屏自动回退保护。",
            "Drag displays to position logical coordinates, set resolution, scale, and VRR with a 10-second safety auto-revert.",
        )),
    );

    let align_badge = gtk4::Label::new(Some(tr(
        loc,
        "4px 整数网格对齐",
        "4px Integer Grid Aligned",
    )));
    align_badge.add_css_class("nd-badge");
    align_badge.add_css_class("nd-badge-ok");
    canvas_actions.append(&align_badge);

    let apply_display_btn =
        gtk4::Button::with_label(tr(loc, "应用显示设置", "Apply Display Mode"));
    apply_display_btn.add_css_class("nd-action-primary");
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
    canvas_actions.append(&apply_display_btn);

    let canvas_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    canvas_frame.add_css_class("nd-inset");
    let canvas = gtk4::DrawingArea::builder()
        .content_width(480)
        .content_height(164)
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

    let controls_list = build_list();

    let scale_row = build_list_row(
        None,
        tr(loc, "显示缩放比例", "Display Scale"),
        None,
        false,
    );
    let init_scale = monitors.borrow()[0].scale;
    let init_scale_idx = SCALE_PRESETS
        .iter()
        .position(|&sc| (sc - init_scale).abs() < 0.02)
        .unwrap_or(0);
    let scale_labels: Vec<String> = SCALE_PRESETS.iter().map(|sc| format!("{sc:.2}x")).collect();
    let scale_tips: Vec<String> = SCALE_PRESETS
        .iter()
        .map(|sc| match loc {
            UiLocale::ZhCn => format!("将所选显示器逻辑缩放设为 {sc:.2} 倍"),
            UiLocale::EnUs => format!("Set selected display logical scale to {sc:.2}x"),
        })
        .collect();
    let scale_opts: Vec<(usize, &str, Option<&str>)> = scale_labels
        .iter()
        .zip(scale_tips.iter())
        .enumerate()
        .map(|(idx, (lbl, tip))| (idx, lbl.as_str(), Some(tip.as_str())))
        .collect();
    type ScaleRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let scale_seg_slot: Rc<RefCell<Option<SegmentedControl<usize>>>> = Rc::new(RefCell::new(None));
    let scale_refresh_slot: ScaleRefreshSlot = Rc::new(RefCell::new(None));
    let scale_seg = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let ref_slot = Rc::clone(&scale_refresh_slot);
        build_segmented(&scale_opts, init_scale_idx, move |idx| {
            let target_scale = SCALE_PRESETS[idx];
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.scale = target_scale;
            }
            if let Some(ref refresh) = *ref_slot.borrow() {
                refresh();
            }
        })
    };
    scale_seg.container.add_css_class("nd-tabular");
    *scale_seg_slot.borrow_mut() = Some(scale_seg.clone());
    scale_row.trailing.append(&scale_seg.container);
    controls_list.append(&scale_row.root);

    let vrr_row = build_list_row(
        None,
        tr(loc, "可变刷新率 (VRR)", "Variable Refresh Rate (VRR)"),
        None,
        false,
    );
    let init_vrr_supported = monitors.borrow()[0].raw.vrr_supported;
    let init_vrr_enabled = init_vrr_supported && monitors.borrow()[0].vrr_enabled;
    let vrr_switch = gtk4::Switch::builder()
        .active(init_vrr_enabled)
        .sensitive(!runtime.read_only_mode && init_vrr_supported)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&vrr_switch);

    let vrr_ondemand_btn = gtk4::ToggleButton::with_label(tr(loc, "按需开启", "On-Demand"));
    vrr_ondemand_btn.add_css_class("nd-pill-btn");
    vrr_ondemand_btn.set_active(monitors.borrow()[0].vrr_on_demand);
    vrr_ondemand_btn.set_sensitive(!runtime.read_only_mode && init_vrr_supported && init_vrr_enabled);
    set_pointer(&vrr_ondemand_btn);

    vrr_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        vrr_row.title.upcast_ref(),
    ])]);
    vrr_switch.set_tooltip_text(Some(if init_vrr_supported {
        tr(
            loc,
            "启用或关闭显示器可变刷新率 (VRR)",
            "Enable or disable Variable Refresh Rate (VRR)",
        )
    } else {
        tr(
            loc,
            "当前显示器未报告支持可变刷新率 (VRR)",
            "This display does not report Variable Refresh Rate (VRR) support",
        )
    }));

    vrr_row.trailing.append(&vrr_ondemand_btn);
    vrr_row.trailing.append(&vrr_switch);
    controls_list.append(&vrr_row.root);

    let (init_raw_selector, init_id_reason) = {
        let guard = monitors.borrow();
        let peers: Vec<&NiriOutput> = guard.iter().map(|m| &m.raw).collect();
        format_selector_hint(loc, &guard[0], &peers)
    };
    let identity_row = build_list_row(
        None,
        tr(loc, "持久化匹配方式", "Persistent Match Mode"),
        Some(init_id_reason),
        false,
    );
    if let Some(s) = identity_row.subtitle.as_ref() {
        s.set_wrap(true);
        s.set_xalign(0.0);
        s.set_tooltip_text(Some(init_id_reason));
    }
    let id_selector_val_lbl = gtk4::Label::new(Some(&init_raw_selector));
    id_selector_val_lbl.add_css_class("nd-caption");
    id_selector_val_lbl.add_css_class("nd-mono");
    id_selector_val_lbl.add_css_class("nd-user-content");
    id_selector_val_lbl.set_halign(gtk4::Align::Start);
    id_selector_val_lbl.set_xalign(0.0);
    id_selector_val_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    id_selector_val_lbl.set_max_width_chars(36);
    id_selector_val_lbl.set_selectable(true);
    id_selector_val_lbl.set_tooltip_text(Some(&init_raw_selector));
    let id_opts: [(OutputIdentityMode, &str, Option<&str>); 2] = [
        (
            OutputIdentityMode::AutoEdid,
            tr(loc, "自动 EDID", "Auto EDID"),
            Some(tr(
                loc,
                "优先按 EDID 厂商/型号/序列号匹配，防止换口串屏；同型号无唯一序列号时自动回退接口名",
                "Prefer EDID make/model/serial across port swaps; safely fall back to connector for duplicate models",
            )),
        ),
        (
            OutputIdentityMode::Connector,
            tr(loc, "接口名", "Connector"),
            Some(tr(
                loc,
                "始终按物理显示接口名写入 display-settings.kdl",
                "Always write the physical connector name into display-settings.kdl",
            )),
        ),
    ];
    let id_seg_slot: Rc<RefCell<Option<SegmentedControl<OutputIdentityMode>>>> =
        Rc::new(RefCell::new(None));
    let id_refresh_slot: ScaleRefreshSlot = Rc::new(RefCell::new(None));
    let id_seg = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let ref_slot = Rc::clone(&id_refresh_slot);
        build_segmented(&id_opts, monitors.borrow()[0].identity_mode, move |mode| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.identity_mode = mode;
            }
            if let Some(ref refresh) = *ref_slot.borrow() {
                refresh();
            }
        })
    };
    *id_seg_slot.borrow_mut() = Some(id_seg.clone());
    identity_row.trailing.append(&id_seg.container);
    controls_list.append(&identity_row.root);
    let selector_row = build_list_row(
        None,
        tr(loc, "当前写入匹配键", "Active Output Selector"),
        None,
        false,
    );
    selector_row.trailing.append(&id_selector_val_lbl);
    controls_list.append(&selector_row.root);
    let id_subtitle_lbl = identity_row.subtitle.clone();
    let id_selector_lbl = id_selector_val_lbl;
    canvas_body.append(&controls_list);

    let display_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "显示参数将在确认保留后校验保存至 display-settings.kdl。",
        "Display settings will be validated and saved to display-settings.kdl upon confirmation.",
    )));
    display_status_lbl.add_css_class("nd-caption");
    display_status_lbl.set_halign(gtk4::Align::Start);
    canvas_body.append(&display_status_lbl);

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
        let scale_seg_r = Rc::clone(&scale_seg_slot);
        let id_seg_r = Rc::clone(&id_seg_slot);
        let id_sub_r = id_subtitle_lbl.clone();
        let id_sel_r = id_selector_lbl.clone();
        let apply_btn_r = apply_display_btn.clone();
        let active_rev_r = Rc::clone(&coord.active_revert_dialog);

        Rc::new(move || {
            let guard = mons.borrow();
            let Some(m) = guard.get(sel.get()) else {
                return;
            };
            let peers: Vec<&NiriOutput> = guard.iter().map(|mon| &mon.raw).collect();
            let (lw, lh) = m.logical_size();
            let hz = m.active_mode().map_or(60.0, NiriOutputMode::refresh_hz);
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

            let (raw_selector, reason) = format_selector_hint(loc, m, &peers);
            if let Some(sub) = id_sub_r.as_ref() {
                sub.set_text(reason);
                sub.set_tooltip_text(Some(reason));
            }
            id_sel_r.set_text(&raw_selector);
            id_sel_r.set_tooltip_text(Some(&raw_selector));
            if let Some(seg) = id_seg_r.borrow().as_ref() {
                seg.set_active(m.identity_mode);
            }

            if let Some(idx) = SCALE_PRESETS
                .iter()
                .position(|&sc| (sc - m.scale).abs() < 0.02)
                && let Some(seg) = scale_seg_r.borrow().as_ref()
            {
                seg.set_active(idx);
            }
            let dirty = monitors_differ(&guard, &base_r.borrow());
            apply_btn_r.set_sensitive(!rt_r.read_only_mode && !active_rev_r.get() && dirty);
            canvas_ref.queue_draw();
        })
    };
    *scale_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));
    *id_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));
    {
        let seg_clear = Rc::clone(&scale_seg_slot);
        let ref_clear = Rc::clone(&scale_refresh_slot);
        scale_seg.container.connect_destroy(move |_| {
            seg_clear.borrow_mut().take();
            ref_clear.borrow_mut().take();
        });
    }
    {
        let seg_clear = Rc::clone(&id_seg_slot);
        let ref_clear = Rc::clone(&id_refresh_slot);
        id_seg.container.connect_destroy(move |_| {
            seg_clear.borrow_mut().take();
            ref_clear.borrow_mut().take();
        });
    }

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
        let ro_mode = runtime.read_only_mode;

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
            vrr_sw_c.set_sensitive(!ro_mode && m.raw.vrr_supported);
            vrr_sw_c.set_active(m.raw.vrr_supported && m.vrr_enabled);
            vrr_sw_c.set_tooltip_text(Some(if m.raw.vrr_supported {
                tr(
                    loc,
                    "启用或关闭显示器可变刷新率 (VRR)",
                    "Enable or disable Variable Refresh Rate (VRR)",
                )
            } else {
                tr(
                    loc,
                    "当前显示器未报告支持可变刷新率 (VRR)",
                    "This display does not report Variable Refresh Rate (VRR) support",
                )
            }));
            vrr_od_c.set_active(m.vrr_on_demand);
            vrr_od_c.set_sensitive(!ro_mode && m.raw.vrr_supported && m.vrr_enabled);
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
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        let od_btn = vrr_ondemand_btn.clone();
        let ro_mode = runtime.read_only_mode;
        vrr_switch.connect_state_set(move |_, active| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            let supported = mons
                .borrow()
                .get(sel.get())
                .is_some_and(|m| m.raw.vrr_supported);
            if !supported {
                return glib::Propagation::Stop;
            }
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_enabled = active;
            }
            od_btn.set_sensitive(!ro_mode && active);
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
        // Load `variable-refresh-rate on-demand=...` hints off the GTK main thread so cold
        // rendering never blocks on filesystem I/O.
        let kdl_path = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("conf/display-settings.kdl");
        let mons_kdl = Rc::clone(&monitors);
        let base_kdl = Rc::clone(&baseline_monitors);
        let sync_kdl = Rc::clone(&sync_controls_from_selected);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    std::fs::read_to_string(&kdl_path)
                        .ok()
                        .map(|raw| parse_display_kdl_vrr_on_demand(&raw))
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default()
            },
            move |vrr_modes| {
                if vrr_modes.is_empty() {
                    return;
                }
                let is_dirty = monitors_differ(&base_kdl.borrow(), &mons_kdl.borrow());
                if is_dirty {
                    return;
                }
                for m in base_kdl.borrow_mut().iter_mut() {
                    if let Some(&on_demand) = vrr_modes.get(&m.raw.name) {
                        m.vrr_on_demand = on_demand;
                    }
                }
                for m in mons_kdl.borrow_mut().iter_mut() {
                    if let Some(&on_demand) = vrr_modes.get(&m.raw.name) {
                        m.vrr_on_demand = on_demand;
                    }
                }
                sync_kdl();
            },
        );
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

    canvas_card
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
            || x.identity_mode != y.identity_mode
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
    scrim.add_css_class("nd-revert-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    dialog.add_css_class("nd-revert-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(440, -1);

    let title = gtk4::Label::new(Some(tr(
        loc,
        "确认保留当前显示配置？",
        "Keep Current Display Configuration?",
    )));
    title.add_css_class("nd-section-title");
    title.set_halign(gtk4::Align::Start);

    let countdown_lbl = gtk4::Label::new(Some(tr(
        loc,
        "若画面显示正常请点击保留；否则将在 10 秒后自动还原先前设置。",
        "Click Keep Changes if the display looks right; reverting automatically in 10 seconds.",
    )));
    countdown_lbl.add_css_class("nd-caption");
    countdown_lbl.add_css_class("nd-tabular");
    countdown_lbl.set_halign(gtk4::Align::Start);
    countdown_lbl.set_wrap(true);
    countdown_lbl.set_xalign(0.0);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("nd-meter");
    bar.add_css_class("warn");
    bar.set_fraction(1.0);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    btn_row.set_halign(gtk4::Align::End);

    let revert_btn = gtk4::Button::with_label(tr(loc, "立即还原", "Revert Now"));
    revert_btn.add_css_class("nd-pill-btn");
    set_pointer(&revert_btn);

    let keep_btn = gtk4::Button::with_label(tr(loc, "保留当前配置", "Keep Changes"));
    keep_btn.add_css_class("nd-action-primary");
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
                if let Err(err) = dispatch_niri_output_configs(ro_bg, niri_bg, prev_bg).await {
                    tracing::warn!(%err, "failed dispatching reverted niri output configs");
                }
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
            apply_c.set_sensitive(false);

            let peer_outputs: Vec<&NiriOutput> = prop_c.iter().map(|m| &m.raw).collect();
            let typed_cfgs: Vec<DisplayOutputConfig> = prop_c
                .iter()
                .map(|m| m.to_display_config(&peer_outputs))
                .collect();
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
    theme: &niridesk_design::ResolvedTheme,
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
        rounded_monitor_path(
            cr,
            inner_x,
            ry + 5.0,
            col_w,
            (rh - 10.0).max(12.0),
            (bezel_r - 2.0).max(2.0),
        );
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

        let peers = vec![&b.raw];
        let cfg = b.to_display_config(&peers);
        assert_eq!(cfg.name, b.raw.name);
        assert_eq!(cfg.match_selector.as_deref(), Some("DP-1"));
        assert_eq!(cfg.identity_mode, OutputIdentityMode::AutoEdid);
        assert_eq!(cfg.position, Some((3072, b.pos_y)));
        assert!((cfg.scale - 1.5).abs() < 1e-6);
        assert_eq!(cfg.transform, "90");
        assert!(cfg.vrr_enabled && cfg.vrr_on_demand);

        let mut c = EditableMonitor::from_niri(test_hidpi_output());
        c.raw.make = "Acme".into();
        c.raw.model = "Ultra27".into();
        c.raw.serial = Some("SN-12345".into());
        assert!(!monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&c)));
        c.identity_mode = OutputIdentityMode::Connector;
        assert!(monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&c)));
        let c_peers = vec![&c.raw];
        assert_eq!(c.to_display_config(&c_peers).match_selector.as_deref(), Some("DP-1"));
        c.identity_mode = OutputIdentityMode::AutoEdid;
        assert_eq!(
            c.to_display_config(&c_peers).match_selector.as_deref(),
            Some("Acme Ultra27 SN-12345")
        );
    }

    #[test]
    fn parse_display_kdl_vrr_on_demand_handles_inline_and_spaced_attributes() {
        let kdl = r#"
output "DP-1" {
    mode "2560x1440@144"
    variable-refresh-rate on-demand = true
}
output "HDMI-A-1" {
    variable-refresh-rate on-demand=false
}
output "eDP-1" { variable-refresh-rate on-demand=true }
"#;
        let parsed = parse_display_kdl_vrr_on_demand(kdl);
        assert_eq!(parsed.get("DP-1"), Some(&true));
        assert_eq!(parsed.get("HDMI-A-1"), Some(&false));
        assert_eq!(parsed.get("eDP-1"), Some(&true));
    }
}
