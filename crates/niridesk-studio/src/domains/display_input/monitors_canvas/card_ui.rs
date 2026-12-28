//! Widget tree construction for Card `"display-canvas"` (Sub-Tab 1 `"monitors"`).
//!
//! - **Owns**: `CanvasControls`, `ScaleRefreshSlot`, and `build_monitors_canvas_card`.
//! - **Does NOT own**: Signal/gesture wiring (`card_wire.rs`) or Cairo draw routines (`canvas_draw.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriOutput, OutputIdentityMode};

use super::canvas_draw::draw_monitors_canvas;
use super::card_wire::wire_monitors_canvas_controls;
use super::model::{
    EditableMonitor, SCALE_PRESETS, TRANSFORM_SLUGS, format_selector_hint,
    populate_mode_string_list,
};
use crate::domains::{
    DomainCoordinator, SegmentedControl, build_list, build_list_row, build_section_card,
    build_segmented, labeled_field, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type ScaleRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) struct CanvasControls {
    pub monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    pub selected_idx: Rc<Cell<usize>>,
    pub canvas: gtk4::DrawingArea,
    pub canvas_transform_state: Rc<RefCell<(f64, f64, f64)>>,
    pub body: gtk4::Box,
    pub refresh_btn: gtk4::Button,
    pub undo_btn: gtk4::Button,
    pub apply_display_btn: gtk4::Button,
    pub out_dropdown: gtk4::DropDown,
    pub mode_model: gtk4::StringList,
    pub mode_dropdown: gtk4::DropDown,
    pub tf_dropdown: gtk4::DropDown,
    pub scale_seg: SegmentedControl<usize>,
    pub scale_refresh_slot: ScaleRefreshSlot,
    pub vrr_switch: gtk4::Switch,
    pub vrr_ondemand_btn: gtk4::ToggleButton,
    pub id_seg: SegmentedControl<OutputIdentityMode>,
    pub id_refresh_slot: ScaleRefreshSlot,
    pub id_subtitle_lbl: Option<gtk4::Label>,
    pub id_selector_lbl: gtk4::Label,
    pub display_status_lbl: gtk4::Label,
}

/// Build Card `"display-canvas"` for Sub-Tab 1 (`"monitors"`, `显示与画布`).
pub(in crate::domains::display_input) fn build_monitors_canvas_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    initial_monitors: Vec<EditableMonitor>,
    loc: UiLocale,
) -> gtk4::Box {
    let monitors: Rc<RefCell<Vec<EditableMonitor>>> = Rc::new(RefCell::new(initial_monitors));
    let selected_idx = Rc::new(Cell::new(0_usize));

    let (canvas_card, canvas_actions, canvas_body) = build_section_card(
        tr(
            loc,
            "多显示器排列与显示模式",
            "Multi-Monitor Layout & Display Mode",
        ),
        Some(tr(
            loc,
            "拖动屏幕调整位置。应用或撤销后，若 10 秒内没有确认，系统会自动还原。",
            "Drag to arrange displays. Confirm changes or undo within 10 seconds to keep the preview.",
        )),
    );

    let align_badge = gtk4::Label::new(Some(tr(loc, "4 像素对齐", "4 px grid")));
    align_badge.add_css_class("nd-badge");
    align_badge.add_css_class("nd-badge-ok");
    canvas_actions.append(&align_badge);

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    let scan = tr(
        loc,
        "重新检测显示器并清除未应用的改动",
        "Detect displays again and discard pending changes",
    );
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(scan));
    refresh_btn.update_property(&[gtk4::accessible::Property::Label(scan)]);
    set_pointer(&refresh_btn);
    canvas_actions.append(&refresh_btn);

    let undo_btn = gtk4::Button::with_label(tr(loc, "撤销上次更改", "Undo last change"));
    undo_btn.add_css_class("nd-pill-btn");
    undo_btn.set_sensitive(false);
    undo_btn.set_tooltip_text(Some(tr(
        loc,
        "预览上次保存前的布局，确认后还原",
        "Preview the previous layout before restoring it",
    )));
    set_pointer(&undo_btn);
    canvas_actions.append(&undo_btn);

    let apply_display_btn = gtk4::Button::with_label(tr(loc, "应用显示设置", "Apply Display Mode"));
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

    canvas.add_css_class("nd-user-content");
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
        .map(EditableMonitor::display_name)
        .collect();
    let has_monitor = !out_labels.is_empty();
    let out_refs: Vec<&str> = out_labels.iter().map(String::as_str).collect();
    let out_dropdown = gtk4::DropDown::from_strings(&out_refs);
    out_dropdown.add_css_class("nd-user-content");
    if has_monitor {
        out_dropdown.set_selected(0);
    }
    out_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择要配置的物理显示器接口",
        "Select physical monitor output to configure",
    )));
    set_pointer(&out_dropdown);

    let mode_model = gtk4::StringList::new(&[]);
    let (
        init_mode_idx,
        init_tf_idx,
        init_scale,
        init_vrr_supported,
        init_vrr_enabled,
        init_vrr_on_demand,
        init_raw_selector,
        init_id_reason,
        init_id_mode,
    ) = {
        let guard = monitors.borrow();
        let peers: Vec<&NiriOutput> = guard.iter().map(|m| &m.raw).collect();
        if let Some(first) = guard.first() {
            populate_mode_string_list(&mode_model, first);
            let tf_idx = TRANSFORM_SLUGS
                .iter()
                .position(|t| *t == first.transform)
                .unwrap_or(0);
            let vrr_sup = first.raw.vrr_supported;
            let (raw_sel, reason) = format_selector_hint(loc, first, &peers);
            (
                first.selected_mode_idx as u32,
                tf_idx as u32,
                first.scale,
                vrr_sup,
                vrr_sup && first.vrr_enabled,
                first.vrr_on_demand,
                raw_sel,
                reason,
                first.identity_mode,
            )
        } else {
            (
                0,
                0,
                1.0,
                false,
                false,
                false,
                String::new(),
                tr(
                    loc,
                    "未检测到活动显示器输出",
                    "No active display outputs detected",
                ),
                OutputIdentityMode::AutoEdid,
            )
        }
    };
    let mode_dropdown = gtk4::DropDown::new(Some(mode_model.clone()), gtk4::Expression::NONE);
    if has_monitor {
        mode_dropdown.set_selected(init_mode_idx);
    }
    mode_dropdown.set_sensitive(
        monitors
            .borrow()
            .first()
            .is_some_and(|m| !m.raw.is_custom_mode),
    );
    mode_dropdown.set_hexpand(true);
    mode_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择分辨率与最高支持刷新率模式",
        "Select resolution and refresh rate mode",
    )));
    set_pointer(&mode_dropdown);

    let tf_labels = [
        tr(loc, "标准横向", "Normal"),
        tr(loc, "逆时针 90°", "90° left"),
        tr(loc, "旋转 180°", "180°"),
        tr(loc, "顺时针 90°", "90° right"),
        tr(loc, "水平镜像", "Mirror"),
        tr(loc, "镜像左转", "Mirror left"),
        tr(loc, "垂直镜像", "Flip vertical"),
        tr(loc, "镜像右转", "Mirror right"),
    ];
    let tf_dropdown = gtk4::DropDown::from_strings(&tf_labels);
    tf_dropdown.set_selected(init_tf_idx);
    tf_dropdown.set_tooltip_text(Some(tr(
        loc,
        "设置屏幕旋转方向",
        "Set display rotation orientation",
    )));
    set_pointer(&tf_dropdown);

    row_top.append(&labeled_field(
        tr(loc, "显示器接口", "Output"),
        &out_dropdown,
    ));
    row_top.append(&labeled_field(
        tr(loc, "分辨率与刷新率", "Resolution & Refresh"),
        &mode_dropdown,
    ));
    row_top.append(&labeled_field(
        tr(loc, "屏幕旋转", "Rotation"),
        &tf_dropdown,
    ));
    canvas_body.append(&row_top);

    let controls_list = build_list();

    let scale_row = build_list_row(None, tr(loc, "显示缩放比例", "Display Scale"), None, false);
    let init_scale_idx = SCALE_PRESETS
        .iter()
        .position(|&sc| (sc - init_scale).abs() < 0.0001)
        .unwrap_or(usize::MAX);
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
            let refresh = ref_slot.borrow().clone();
            if let Some(refresh) = refresh {
                refresh();
            }
        })
    };
    scale_seg.container.add_css_class("nd-tabular");
    scale_row.trailing.append(&scale_seg.container);
    controls_list.append(&scale_row.root);

    let vrr_row = build_list_row(
        None,
        tr(loc, "可变刷新率 (VRR)", "Variable Refresh Rate (VRR)"),
        None,
        false,
    );
    let vrr_switch = gtk4::Switch::builder()
        .active(init_vrr_enabled)
        .sensitive(!runtime.read_only_mode && init_vrr_supported)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&vrr_switch);

    let vrr_ondemand_btn = gtk4::ToggleButton::with_label(tr(loc, "按需开启", "On-Demand"));
    vrr_ondemand_btn.add_css_class("nd-pill-btn");
    vrr_ondemand_btn.set_active(init_vrr_on_demand);
    vrr_ondemand_btn
        .set_sensitive(!runtime.read_only_mode && init_vrr_supported && init_vrr_enabled);
    set_pointer(&vrr_ondemand_btn);

    vrr_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[vrr_row
        .title
        .upcast_ref()])]);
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
    let id_refresh_slot: ScaleRefreshSlot = Rc::new(RefCell::new(None));
    let id_seg = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let ref_slot = Rc::clone(&id_refresh_slot);
        build_segmented(&id_opts, init_id_mode, move |mode| {
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.identity_mode = mode;
            }
            let refresh = ref_slot.borrow().clone();
            if let Some(refresh) = refresh {
                refresh();
            }
        })
    };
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
    display_status_lbl.set_wrap(true);
    display_status_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    display_status_lbl.set_halign(gtk4::Align::Start);
    canvas_body.append(&display_status_lbl);

    let controls = CanvasControls {
        monitors,
        selected_idx,
        canvas,
        canvas_transform_state,
        body: canvas_body,
        undo_btn,
        refresh_btn,
        apply_display_btn,
        out_dropdown,
        mode_model,
        mode_dropdown,
        tf_dropdown,
        scale_seg,
        scale_refresh_slot,
        vrr_switch,
        vrr_ondemand_btn,
        id_seg,
        id_refresh_slot,
        id_subtitle_lbl,
        id_selector_lbl,
        display_status_lbl,
    };
    wire_monitors_canvas_controls(runtime, coord, hero_badge, controls, loc);

    canvas_card
}
