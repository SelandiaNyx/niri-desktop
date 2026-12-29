//! Widget layout construction for Card `"appearance-timezone"`.
//!
//! - **Owns**: `TimezoneCardWidgets` and `build_card_layout` (section header, mode badge,
//!   4-column OS identity grid, RFC-1123 hostname entry row, NTP sync switch row, and initial
//!   read-only gating).
//! - **Does NOT own**: Async probing or Polkit signal handlers (`wiring.rs`), message formatting
//!   (`format.rs`), or dual-clock preview controls (`super::super::timezone_controls`).
//! - **Fault-isolation & safety boundaries**: Applies `nd-user-content` to probed host/OS fields
//!   and disables mutating controls immediately when `read_only` is active.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    build_list, build_list_row, build_section_card, configure_ellipsize, set_pointer,
};

/// GTK widget handles returned from `build_card_layout` for dual-tz attachment and wiring.
pub(super) struct TimezoneCardWidgets {
    pub(super) card: gtk4::Box,
    pub(super) body: gtk4::Box,
    pub(super) mode_badge: gtk4::Label,
    pub(super) os_val_lbl: gtk4::Label,
    pub(super) kern_val_lbl: gtk4::Label,
    pub(super) arch_val_lbl: gtk4::Label,
    pub(super) sys_loc_val_lbl: gtk4::Label,
    pub(super) host_entry: gtk4::Entry,
    pub(super) apply_host_btn: gtk4::Button,
    pub(super) reload_host: gtk4::Button,
    pub(super) undo_host: gtk4::Button,
    pub(super) host_summary: gtk4::Label,
    pub(super) host_message: gtk4::Label,
    pub(super) ntp_startup: gtk4::Switch,
    pub(super) ntp_startup_row: gtk4::Widget,
    pub(super) ntp_unit: gtk4::Label,
    pub(super) ntp_message: gtk4::Label,
    pub(super) undo_ntp: gtk4::Button,
    pub(super) ntp_badge: gtk4::Label,
    pub(super) ntp_switch: gtk4::Switch,
    pub(super) read_ntp: gtk4::Button,
}

fn note(text: &str, user: bool) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .hexpand(true)
        .width_chars(1)
        .build();
    label.add_css_class("nd-caption");
    if user {
        label.add_css_class("nd-user-content");
    }
    label.set_visible(!text.is_empty());
    label
}

fn auxiliary(label: &gtk4::Label, read: &gtk4::Button, undo: &gtk4::Button) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    row.append(label);
    for button in [read, undo] {
        set_pointer(button);
        button.set_sensitive(false);
        row.append(button);
    }
    undo.set_visible(false);
    row
}

fn make_identity_cell(cap_txt: &str, init_val: &str, mono: bool) -> (gtk4::Box, gtk4::Label) {
    let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let cap = gtk4::Label::new(Some(cap_txt));
    cap.add_css_class("nd-caption");
    cap.set_halign(gtk4::Align::Start);
    cap.set_wrap(true);
    cap.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    cap.set_xalign(0.0);
    let val = gtk4::Label::new(Some(init_val));
    val.add_css_class(if mono { "nd-metric-sm" } else { "nd-row-title" });
    val.add_css_class("nd-user-content");
    val.set_halign(gtk4::Align::Start);
    configure_ellipsize(&val, 28);
    cell.append(&cap);
    cell.append(&val);
    (cell, val)
}

/// Construct card chrome, OS identity grid, and hostname / NTP rows for `"appearance-timezone"`.
pub(super) fn build_card_layout(
    read_only: bool,
    init_sync: bool,
    loc: UiLocale,
) -> TimezoneCardWidgets {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "系统身份、主机名与时间同步",
            "System Identity, Hostname & Time Sync",
        ),
        Some(tr(
            loc,
            "查看操作系统与内核架构标识、配置系统主机名与网络自动校时，并独立控制全局与状态栏时钟时区。",
            "Inspect OS and kernel identity, configure hostname and network time sync, and independently manage OS and status bar timezones.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let mode_badge = gtk4::Label::new(Some(if init_sync {
        tr(loc, "栏上时区跟随系统", "Bar uses system zone")
    } else {
        tr(loc, "独立栏上时区", "Custom bar zone")
    }));
    mode_badge.add_css_class("nd-badge");
    if init_sync {
        mode_badge.add_css_class("nd-badge-ok");
    }
    actions.append(&mode_badge);

    // Universal System Identity strip (`.nd-inset`) + Hostname & NTP Sync list (`.nd-list`).
    let id_inset = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    id_inset.add_css_class("nd-inset");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (os_cell, os_val_lbl) =
        make_identity_cell(tr(loc, "操作系统", "Operating System"), "…", false);
    let (kern_cell, kern_val_lbl) =
        make_identity_cell(tr(loc, "内核版本", "Kernel Release"), "…", true);
    let (arch_cell, arch_val_lbl) = make_identity_cell(
        tr(loc, "系统架构", "Architecture"),
        std::env::consts::ARCH,
        true,
    );
    let (loc_cell, sys_loc_val_lbl) =
        make_identity_cell(tr(loc, "系统区域设置", "System Locale"), "…", true);

    id_grid.attach(&os_cell, 0, 0, 1, 1);
    id_grid.attach(&kern_cell, 1, 0, 1, 1);
    id_grid.attach(&arch_cell, 2, 0, 1, 1);
    id_grid.attach(&loc_cell, 3, 0, 1, 1);
    id_inset.append(&id_grid);
    body.append(&id_inset);

    let identity_list = build_list();

    let host_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    host_row.add_css_class("nd-row");
    host_row.set_hexpand(true);
    let host_lbl = gtk4::Label::new(Some(tr(loc, "主机名", "Host name")));
    host_lbl.add_css_class("nd-row-title");
    host_lbl.set_halign(gtk4::Align::Start);
    host_lbl.set_wrap(true);
    let host_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入主机名（仅限字母、数字与连字符）",
            "Enter hostname (letters, digits, hyphens)",
        ))
        .hexpand(true)
        .build();
    host_entry.set_width_chars(8);
    host_entry.add_css_class("nd-user-content");
    host_entry.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        host_lbl.upcast_ref()
    ])]);
    host_entry.set_tooltip_text(Some(tr(
        loc,
        "主机名长度 1 到 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符",
        "Hostname must be 1–63 characters of ASCII letters, digits, or hyphens (no leading/trailing hyphen)",
    )));

    let apply_host_btn = gtk4::Button::with_label(tr(loc, "核对", "Review"));
    apply_host_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_host_btn);
    host_entry.set_sensitive(false);
    apply_host_btn.set_sensitive(false);
    if read_only {
        host_entry.set_tooltip_text(Some(ro_tip));
        apply_host_btn.set_tooltip_text(Some(ro_tip));
    }
    host_row.append(&host_lbl);
    host_row.append(&host_entry);
    host_row.append(&apply_host_btn);
    identity_list.append(&host_row);
    let host_summary = note(
        tr(loc, "正在读取当前名称…", "Reading the current name…"),
        true,
    );
    let reload_host = gtk4::Button::with_label(tr(loc, "重读", "Reload"));
    let undo_host = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    identity_list.append(&auxiliary(&host_summary, &reload_host, &undo_host));
    let host_message = note("", false);
    identity_list.append(&host_message);

    let ntp_lr = build_list_row(
        None,
        tr(loc, "网络校时", "Network time"),
        Some(tr(
            loc,
            "只启动或停止当前服务，不更改开机设置。",
            "Start or stop this service without changing its startup settings.",
        )),
        false,
    );
    if let Some(ref sub) = ntp_lr.subtitle {
        sub.set_wrap(true);
    }

    let ntp_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    ntp_badge.add_css_class("nd-badge");
    ntp_badge.set_valign(gtk4::Align::Center);

    let ntp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    ntp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[ntp_lr
        .title
        .upcast_ref()])]);
    ntp_switch.set_tooltip_text(Some(if read_only {
        ro_tip
    } else {
        tr(
            loc,
            "启用或停用系统网络自动校时",
            "Enable or disable OS network time synchronization",
        )
    }));
    set_pointer(&ntp_switch);

    ntp_lr.trailing.append(&ntp_badge);
    ntp_lr.trailing.append(&ntp_switch);
    identity_list.append(&ntp_lr.root);
    let startup = build_list_row(
        None,
        tr(loc, "开机启动校时服务", "Start at boot"),
        Some(tr(
            loc,
            "仅改变下次启动时的行为，不中断当前服务。",
            "Change the next boot without interrupting the current service.",
        )),
        false,
    );
    let ntp_startup = gtk4::Switch::builder()
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    ntp_startup.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[startup
        .title
        .upcast_ref()])]);
    set_pointer(&ntp_startup);
    startup.trailing.append(&ntp_startup);
    let ntp_startup_row = startup.root;
    ntp_startup_row.set_visible(false);
    identity_list.append(&ntp_startup_row);
    let ntp_unit = note(
        tr(loc, "按需核对校时服务", "Check the time service on demand"),
        true,
    );
    let read_ntp = gtk4::Button::with_label(tr(loc, "读取状态", "Check status"));
    read_ntp.set_visible(false);
    read_ntp.set_tooltip_text(Some(tr(
        loc,
        "读取服务和开机状态，不启动校时服务。",
        "Read the service and boot states without starting time synchronization.",
    )));
    let undo_ntp = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    identity_list.append(&auxiliary(&ntp_unit, &read_ntp, &undo_ntp));
    let ntp_message = note("", false);
    identity_list.append(&ntp_message);
    body.append(&identity_list);

    TimezoneCardWidgets {
        card,
        body,
        mode_badge,
        os_val_lbl,
        kern_val_lbl,
        arch_val_lbl,
        sys_loc_val_lbl,
        host_entry,
        apply_host_btn,
        reload_host,
        undo_host,
        host_summary,
        host_message,
        ntp_startup,
        ntp_startup_row,
        ntp_unit,
        ntp_message,
        undo_ntp,
        ntp_badge,
        ntp_switch,
        read_ntp,
    }
}
