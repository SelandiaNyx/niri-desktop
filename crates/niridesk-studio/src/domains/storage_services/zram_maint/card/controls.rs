//! Visual ZRAM preset configurator pane, custom size, and maintenance guard rows.
//!
//! - **What this file owns**: Building the capacity/algorithm preset pill grids, the
//!   review, undo and reset buttons, and the `systemd-oomd.service` / `fstrim.timer` maintenance guard list rows.
//! - **Explicitly does NOT own**: Polkit confirmation dialogs or execution
//!   (`super::editor`), live status probing (`status`), or preset tables
//!   (`super::super::helpers`).
//! - **Safety & degradation boundaries**: Pill click closures capture only `glib::WeakRef`
//!   handles to sibling buttons to avoid GTK/`Rc` reference cycles; switches start disabled
//!   until the first probe completes and always bind accessible `LabelledBy` relations;
//!   `read_only_mode` disables apply mutations and switches tooltips accordingly.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{build_list, set_pointer};
use crate::runtime::StudioRuntime;

use super::super::helpers::{ZRAM_ALGO_PRESETS, ZRAM_SIZE_PRESETS, make_two_line_pill};

/// Widgets and selection state backing the visual ZRAM configurator pane.
pub(super) struct ConfiguratorWidgets {
    pub(super) pane: gtk4::Box,
    pub(super) saved: gtk4::Label,
    pub(super) message: gtk4::Label,
    pub(super) size: gtk4::Entry,
    pub(super) reset: gtk4::Button,
    pub(super) undo: gtk4::Button,
    pub(super) size_buttons: Vec<(&'static str, gtk4::Button)>,
    pub(super) algo_buttons: Vec<(&'static str, gtk4::Button)>,
    pub(super) apply_zram_btn: gtk4::Button,
}

/// Widgets backing the background maintenance guard section.
pub(super) struct MaintenanceWidgets {
    pub(super) header: gtk4::Label,
    pub(super) list: gtk4::Box,
    pub(super) oomd_badge: gtk4::Label,
    pub(super) oomd_switch: gtk4::Switch,
    pub(super) fstrim_badge: gtk4::Label,
    pub(super) fstrim_switch: gtk4::Switch,
}

/// Build the visual ZRAM capacity and compression algorithm configurator pane.
pub(super) fn build_configurator_pane(
    runtime: &StudioRuntime,
    loc: UiLocale,
) -> ConfiguratorWidgets {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    pane.add_css_class("nd-inset");

    let saved = caption("");
    saved.add_css_class("nd-user-content");
    pane.append(&saved);

    let size_hdr = gtk4::Label::new(Some(tr(loc, "ZRAM 容量上限预设", "ZRAM Capacity Preset")));
    size_hdr.add_css_class("nd-caption");
    size_hdr.set_halign(gtk4::Align::Start);
    pane.append(&size_hdr);

    let size_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .build();
    let mut size_buttons = Vec::with_capacity(ZRAM_SIZE_PRESETS.len());
    for &(expr, zh_lbl, en_lbl) in ZRAM_SIZE_PRESETS {
        let btn = make_two_line_pill(tr(loc, zh_lbl, en_lbl), expr, false, true, false);
        size_flow.insert(&btn, -1);
        size_buttons.push((expr, btn));
    }
    let mut s_idx = 0;
    while let Some(child) = size_flow.child_at_index(s_idx) {
        child.set_focusable(false);
        s_idx += 1;
    }
    pane.append(&size_flow);

    let size = gtk4::Entry::builder()
        .hexpand(true)
        .placeholder_text("min(ram / 2, 16384)")
        .build();
    size.add_css_class("nd-user-content");
    let custom_title = tr(loc, "自定义容量", "Custom capacity");
    size.update_property(&[gtk4::accessible::Property::Label(custom_title)]);
    let custom = gtk4::Expander::new(Some(custom_title));
    let advanced = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    advanced.append(&caption(tr(
        loc,
        "可填写 256 到 262144 之间的整数（单位为二进制兆字节），也可按示例填写公式。",
        "Enter 256 to 262144 MiB or use ram, min and max in a formula.",
    )));
    advanced.append(&size);
    custom.set_child(Some(&advanced));
    pane.append(&custom);

    let algo_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    algo_col.set_hexpand(true);
    let algo_hdr = gtk4::Label::new(Some(tr(loc, "压缩算法选择", "Compression Algorithm")));
    algo_hdr.add_css_class("nd-caption");
    algo_hdr.set_halign(gtk4::Align::Start);
    algo_col.append(&algo_hdr);

    let algo_box = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let mut algo_buttons = Vec::with_capacity(ZRAM_ALGO_PRESETS.len());
    for &(algo, zh_desc, en_desc) in ZRAM_ALGO_PRESETS {
        let btn = make_two_line_pill(algo, tr(loc, zh_desc, en_desc), true, false, false);
        algo_box.insert(&btn, -1);
        if let Some(child) = algo_box.last_child() {
            child.set_focusable(false);
        }
        algo_buttons.push((algo, btn));
    }
    algo_col.append(&algo_box);

    pane.append(&algo_col);
    let message = caption(tr(loc, "正在读取启动配置…", "Reading boot settings…"));
    message.set_accessible_role(gtk4::AccessibleRole::Status);
    pane.append(&message);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset = gtk4::Button::with_label(tr(loc, "清除修改", "Reset edits"));
    let undo = gtk4::Button::with_label(tr(loc, "撤销保存", "Undo save"));
    let apply_zram_btn = gtk4::Button::with_label(tr(loc, "预览修改", "Review changes"));
    for btn in [&reset, &undo, &apply_zram_btn] {
        btn.set_sensitive(false);
        set_pointer(btn);
        actions.append(btn);
    }
    reset.add_css_class("nd-pill-btn");
    undo.add_css_class("nd-pill-btn");
    apply_zram_btn.add_css_class("nd-action-primary");
    pane.append(&actions);
    if runtime.read_only_mode {
        message.set_text(tr(loc, "只读预览模式", "Read-only preview"));
    }

    ConfiguratorWidgets {
        pane,
        saved,
        message,
        size,
        reset,
        undo,
        size_buttons,
        algo_buttons,
        apply_zram_btn,
    }
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn make_maint_row(
    title_txt: &str,
    desc_txt: &str,
    read_only_mode: bool,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Label, gtk4::Switch) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let t_lbl = gtk4::Label::new(Some(title_txt));
    t_lbl.add_css_class("nd-row-title");
    t_lbl.set_halign(gtk4::Align::Start);
    let d_lbl = gtk4::Label::new(Some(desc_txt));
    d_lbl.add_css_class("nd-caption");
    d_lbl.set_halign(gtk4::Align::Start);
    d_lbl.set_xalign(0.0);
    d_lbl.set_wrap(true);
    col.append(&t_lbl);
    col.append(&d_lbl);

    let badge = gtk4::Label::new(Some(tr(loc, "检测中", "Probing")));
    badge.add_css_class("nd-badge");
    badge.set_valign(gtk4::Align::Center);

    let sw = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(
        &[t_lbl.upcast_ref()],
    )]);
    sw.set_tooltip_text(Some(if read_only_mode {
        tr(loc, "只读预览模式", "Read-only preview")
    } else {
        tr(
            loc,
            "通过 Polkit 立即启用或停用该系统守护单元并设置开机自启",
            "Enable or disable this system maintenance unit immediately via Polkit",
        )
    }));
    set_pointer(&sw);

    row.append(&col);
    row.append(&badge);
    row.append(&sw);
    (row, badge, sw)
}

/// Build the background maintenance guard section (`systemd-oomd.service` & `fstrim.timer`).
pub(super) fn build_maintenance_section(
    runtime: &StudioRuntime,
    loc: UiLocale,
) -> MaintenanceWidgets {
    let header = gtk4::Label::new(Some(tr(
        loc,
        "系统后台维护与防卡死保护",
        "Background Maintenance Guards",
    )));
    header.add_css_class("nd-overline");
    header.set_halign(gtk4::Align::Start);

    let (oomd_row, oomd_badge, oomd_switch) = make_maint_row(
        tr(loc, "内存溢出防卡死保护", "OOM Freeze Protection"),
        tr(
            loc,
            "通过 systemd-oomd.service 在内存耗尽触发整机卡死前温和释放压力",
            "Use systemd-oomd.service to relieve memory pressure before system OOM freezes",
        ),
        runtime.read_only_mode,
        loc,
    );
    let (fstrim_row, fstrim_badge, fstrim_switch) = make_maint_row(
        tr(loc, "固态硬盘每周自动 TRIM", "Weekly SSD TRIM"),
        tr(
            loc,
            "通过 fstrim.timer 每周自动整理空闲闪存块以维持 SSD / NVMe 写入性能",
            "Run fstrim.timer weekly to discard unused flash blocks and sustain SSD performance",
        ),
        runtime.read_only_mode,
        loc,
    );
    let list = build_list();
    list.append(&oomd_row);
    list.append(&fstrim_row);

    MaintenanceWidgets {
        header,
        list,
        oomd_badge,
        oomd_switch,
        fstrim_badge,
        fstrim_switch,
    }
}
