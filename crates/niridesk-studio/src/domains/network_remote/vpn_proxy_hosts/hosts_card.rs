//! Card `"net-hosts"` (visual `# BEGIN NIRIDESK HOSTS` manager for `/etc/hosts`) in
//! `network_remote::vpn_proxy_hosts`. Layout only. The editor holds weak handles,
//! stages changes in memory and saves only after reviewing a document-bound diff.

use super::hosts_actions::{Controls, Editor};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_list, build_section_card, set_pointer,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

// ============================================================================
// Card 3: `/etc/hosts` Visual Custom Entries (`"net-hosts"`)
// ============================================================================

/// Build Card `"net-hosts"` for visual custom `/etc/hosts` entries via Polkit.
pub(in crate::domains::network_remote) fn build_hosts_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "/etc/hosts 自定义映射", "/etc/hosts Custom Entries"),
        Some(tr(
            loc,
            "只编辑专用区块。系统条目和手写映射将原样保留，保存前可预览并授权。",
            "Edit only the dedicated block. System and manual entries are preserved. Review and authorize before saving.",
        )),
    );

    let custom_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    custom_badge.add_css_class("nd-badge");
    custom_badge.add_css_class("nd-tabular");

    let preserved_badge = gtk4::Label::new(Some(tr(loc, "系统条目 0 条", "0 System")));
    preserved_badge.add_css_class("nd-badge");
    preserved_badge.add_css_class("nd-tabular");

    let dirty_badge = gtk4::Label::new(Some(tr(loc, "有未保存修改", "Unsaved")));
    dirty_badge.add_css_class("nd-badge");
    dirty_badge.add_css_class("nd-badge-warn");
    dirty_badge.set_visible(false);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新读取 /etc/hosts 自定义区块与备份记录",
        "Reload /etc/hosts custom entries and available backup",
    )));
    set_pointer(&refresh_btn);

    actions.append(&custom_badge);
    actions.append(&preserved_badge);
    actions.append(&dirty_badge);
    actions.append(&refresh_btn);

    let hosts_list_box = build_list();
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取 /etc/hosts 自定义映射区块…",
            "Reading /etc/hosts custom entries...",
        )));
        lbl.add_css_class("nd-caption");
        probe_row.append(&lbl);
        hosts_list_box.append(&probe_row);
    }
    body.append(&hosts_list_box);

    // Two-line responsive builder folded in a disclosure prevents overflow and keeps Hosts concise.
    let builder_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let builder_row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let builder_row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let ip_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "输入 IPv4 或 IPv6 地址", "IP (e.g. 127.0.0.1)"))
        .width_chars(16)
        .build();
    ip_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "IPv4 或 IPv6 地址",
        "IPv4 or IPv6 address",
    ))]);
    let hosts_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入空格分隔的主机名",
            "Hostnames (e.g. api.local web.local)",
        ))
        .hexpand(true)
        .build();
    hosts_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主机名列表",
        "Hostnames",
    ))]);
    let comment_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "备注（可选）", "Comment (optional)"))
        .hexpand(true)
        .build();
    comment_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "条目备注",
        "Entry comment",
    ))]);
    let add_entry_btn = gtk4::Button::with_label(tr(loc, "添加映射", "Add Entry"));
    add_entry_btn.add_css_class("nd-pill-btn");
    add_entry_btn.set_tooltip_text(Some(tr(
        loc,
        "将此映射加入待写入列表",
        "Stage this entry in the draft list",
    )));
    set_pointer(&add_entry_btn);

    for e in [&ip_entry, &hosts_entry, &comment_entry] {
        e.add_css_class("nd-user-content");
        let btn_w = add_entry_btn.downgrade();
        e.connect_activate(move |_| {
            if let Some(btn_enter) = btn_w.upgrade()
                && btn_enter.is_sensitive()
            {
                btn_enter.emit_clicked();
            }
        });
    }

    for w in [
        ip_entry.upcast_ref::<gtk4::Widget>(),
        hosts_entry.upcast_ref::<gtk4::Widget>(),
        comment_entry.upcast_ref::<gtk4::Widget>(),
        add_entry_btn.upcast_ref::<gtk4::Widget>(),
    ] {
        w.set_sensitive(!runtime.read_only_mode);
        if runtime.read_only_mode {
            w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    }

    builder_row1.append(&ip_entry);
    builder_row1.append(&hosts_entry);
    builder_row2.append(&comment_entry);
    let cancel = gtk4::Button::with_label(tr(loc, "清空输入", "Clear"));
    cancel.add_css_class("nd-pill-btn");
    set_pointer(&cancel);
    builder_row2.append(&cancel);
    builder_row2.append(&add_entry_btn);
    builder_box.append(&builder_row1);
    builder_box.append(&builder_row2);
    let hosts_builder_disc = build_disclosure(
        tr(loc, "添加或编辑映射", "Add or edit entry"),
        None,
        false,
        &builder_box,
    );
    body.append(&hosts_builder_disc);

    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "可先添加或移除多条映射，再预览并保存。",
        "Stage multiple entries, then review and save them together.",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);
    feedback_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    feedback_lbl.set_accessible_role(gtk4::AccessibleRole::Status);

    let legacy = gtk4::Button::with_label(tr(loc, "查看旧备份", "View old backup"));
    legacy.add_css_class("nd-pill-btn");
    set_pointer(&legacy);
    let restore_backup_btn = gtk4::Button::with_label(tr(loc, "撤销保存", "Undo save"));
    restore_backup_btn.add_css_class("nd-pill-btn");
    restore_backup_btn.set_sensitive(false);
    restore_backup_btn.set_tooltip_text(Some(tr(
        loc,
        "查看最近一次保存前后的差异并撤销",
        "Review and undo the last verified save",
    )));
    set_pointer(&restore_backup_btn);

    let discard_btn = gtk4::Button::with_label(tr(loc, "放弃草稿", "Discard"));
    discard_btn.add_css_class("nd-pill-btn");
    discard_btn.set_sensitive(false);
    discard_btn.set_tooltip_text(Some(tr(
        loc,
        "放弃尚未写入 /etc/hosts 的草稿改动",
        "Discard staged draft changes not yet applied to /etc/hosts",
    )));
    set_pointer(&discard_btn);

    let apply_btn = gtk4::Button::with_label(tr(loc, "预览修改", "Review changes"));
    apply_btn.add_css_class("nd-action-primary");
    apply_btn.set_sensitive(false);
    apply_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 鉴权并自动备份后原子写入自定义区块",
        "Back up /etc/hosts and apply staged entries via Polkit",
    )));
    set_pointer(&apply_btn);

    // On a partial final row a non-homogeneous FlowBox may measure the
    // longer Apply action against the smaller Discard column. Let GTK use
    // the widest minimum before deciding whether the actions need to wrap.
    let footer_actions = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .min_children_per_line(1)
        .halign(gtk4::Align::End)
        .build();
    for b in [&legacy, &restore_backup_btn, &discard_btn, &apply_btn] {
        footer_actions.insert(b, -1);
        if let Some(child) = footer_actions.last_child() {
            child.set_focusable(false);
        }
    }

    footer_row.append(&feedback_lbl);
    footer_row.append(&footer_actions);
    body.append(&footer_row);

    let controls = Controls {
        list: hosts_list_box.downgrade(),
        custom: custom_badge.downgrade(),
        preserved: preserved_badge.downgrade(),
        dirty: dirty_badge.downgrade(),
        refresh: refresh_btn.downgrade(),
        builder: hosts_builder_disc.downgrade(),
        address: ip_entry.downgrade(),
        names: hosts_entry.downgrade(),
        comment: comment_entry.downgrade(),
        add: add_entry_btn.downgrade(),
        cancel: cancel.downgrade(),
        feedback: feedback_lbl.downgrade(),
        legacy: legacy.downgrade(),
        undo: restore_backup_btn.downgrade(),
        discard: discard_btn.downgrade(),
        apply: apply_btn.downgrade(),
    };
    Editor::bind(controls, runtime, coord, loc);
    card
}

pub(in crate::domains::network_remote) fn format_hosts_count_badges(
    custom_count: usize,
    system_count: usize,
    locale: UiLocale,
) -> (String, String) {
    let custom = match locale {
        UiLocale::ZhCn => format!("自定义 {custom_count} 条"),
        UiLocale::EnUs => format!("{custom_count} Custom"),
    };
    let system = match locale {
        UiLocale::ZhCn => format!("系统条目 {system_count} 条"),
        UiLocale::EnUs => format!("{system_count} System"),
    };
    (custom, system)
}
