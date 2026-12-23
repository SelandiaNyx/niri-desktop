//! Card `"net-hosts"` (visual `# BEGIN NIRIDESK HOSTS` manager for `/etc/hosts`) in
//! `network_remote::vpn_proxy_hosts`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomHostEntry, HostsEntriesSnapshot, StoredConfigBackupItem, SystemOpsError,
    list_all_config_backups,
    probe_etc_hosts_entries,
};

use super::hosts_actions::{HostsActionsUi, wire_hosts_actions};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, configure_ellipsize, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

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
            "仅管理 /etc/hosts 中由 Studio 托管的独立隔离区块，绝不改动系统默认及手动条目，写入前自动备份并请求 Polkit 授权。",
            "Manage only the isolated # BEGIN NIRIDESK HOSTS .. # END NIRIDESK HOSTS block inside /etc/hosts; system and manual lines stay untouched.",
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
        let btn_enter = add_entry_btn.clone();
        e.connect_activate(move |_| {
            if btn_enter.is_sensitive() {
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
    builder_row2.append(&add_entry_btn);
    builder_box.append(&builder_row1);
    builder_box.append(&builder_row2);
    let hosts_builder_disc = build_disclosure(
        tr(loc, "添加自定义 Hosts 映射", "Add Custom Hosts Entry"),
        None,
        false,
        &builder_box,
    );
    body.append(&hosts_builder_disc);

    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改会在点击右侧写入按钮后统一通过 Polkit 鉴权保存至 /etc/hosts。",
        "Stage multiple entries above, then click Apply to write /etc/hosts atomically via Polkit.",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let restore_backup_btn = gtk4::Button::with_label(tr(loc, "恢复备份", "Restore Backup"));
    restore_backup_btn.add_css_class("nd-pill-btn");
    restore_backup_btn.set_sensitive(false);
    restore_backup_btn.set_tooltip_text(Some(tr(
        loc,
        "尚未检测到可恢复的 /etc/hosts 历史备份",
        "No stored /etc/hosts backup available yet",
    )));
    set_pointer(&restore_backup_btn);

    let discard_btn = gtk4::Button::with_label(tr(loc, "撤销更改", "Discard"));
    discard_btn.add_css_class("nd-pill-btn");
    discard_btn.set_sensitive(false);
    discard_btn.set_tooltip_text(Some(tr(
        loc,
        "放弃尚未写入 /etc/hosts 的草稿改动",
        "Discard staged draft changes not yet applied to /etc/hosts",
    )));
    set_pointer(&discard_btn);

    let apply_btn = gtk4::Button::with_label(tr(loc, "写入 /etc/hosts", "Apply to /etc/hosts"));
    apply_btn.add_css_class("nd-action-primary");
    apply_btn.set_sensitive(false);
    apply_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 鉴权并自动备份后原子写入自定义区块",
        "Back up /etc/hosts and apply staged entries via Polkit",
    )));
    set_pointer(&apply_btn);

    let footer_actions = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(3)
        .min_children_per_line(1)
        .halign(gtk4::Align::End)
        .build();
    for b in [&restore_backup_btn, &discard_btn, &apply_btn] {
        footer_actions.insert(b, -1);
        if let Some(child) = footer_actions.last_child() {
            child.set_focusable(false);
        }
    }

    footer_row.append(&feedback_lbl);
    footer_row.append(&footer_actions);
    body.append(&footer_row);

    let saved_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let draft_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let latest_backup: Rc<RefCell<Option<StoredConfigBackupItem>>> = Rc::new(RefCell::new(None));
    let preserved_count = Rc::new(Cell::new(0_usize));

    type HostsRenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: HostsRenderSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let render_hosts: Rc<dyn Fn()> = {
        let list_w = hosts_list_box;
        let c_badge = custom_badge;
        let p_badge = preserved_badge;
        let d_badge = dirty_badge;
        let rest_b = restore_backup_btn.clone();
        let disc_b = discard_btn.clone();
        let app_b = apply_btn.clone();
        let saved_rc = Rc::clone(&saved_entries);
        let draft_rc = Rc::clone(&draft_entries);
        let bak_rc = Rc::clone(&latest_backup);
        let pres_cnt = Rc::clone(&preserved_count);
        let slot_w = render_slot_weak;
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            let draft = draft_rc.borrow().clone();
            let saved = saved_rc.borrow().clone();
            let dirty = draft != saved;

            let (c_txt, p_txt) = format_hosts_count_badges(draft.len(), pres_cnt.get(), loc);
            set_badge_state(
                &c_badge,
                if draft.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Accent
                },
                &c_txt,
            );
            p_badge.set_text(&p_txt);
            d_badge.set_visible(dirty);
            disc_b.set_sensitive(!ro && dirty);
            app_b.set_sensitive(!ro && dirty);

            if let Some(ref bak) = *bak_rc.borrow() {
                rest_b.set_sensitive(!ro);
                rest_b.set_tooltip_text(Some(&match loc {
                    UiLocale::ZhCn => format!("从历史备份恢复托管区块：{}", bak.backup_id),
                    UiLocale::EnUs => format!("Restore managed block from backup: {}", bak.backup_id),
                }));
            } else {
                rest_b.set_sensitive(false);
                rest_b.set_tooltip_text(Some(tr(
                    loc,
                    "尚未检测到可恢复的 /etc/hosts 历史备份",
                    "No stored /etc/hosts backup available yet",
                )));
            }

            clear_box_children(&list_w);
            if draft.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置自定义 Hosts 映射。展开下方添加栏即可新增条目。",
                    "No custom Hosts entries configured yet. Expand the editor below to add entries.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                list_w.append(&empty);
                return;
            }

            for (idx, entry) in draft.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");

                let ip_pill = gtk4::Label::new(Some(&entry.ip));
                ip_pill.add_css_class("nd-badge");
                ip_pill.add_css_class("nd-badge-accent");
                ip_pill.add_css_class("nd-tabular");
                ip_pill.add_css_class("nd-user-content");
                row.append(&ip_pill);

                let hosts_lbl = gtk4::Label::new(Some(&entry.hostnames.join("  ")));
                hosts_lbl.add_css_class("nd-row-title");
                hosts_lbl.add_css_class("nd-user-content");
                hosts_lbl.set_halign(gtk4::Align::Start);
                hosts_lbl.set_hexpand(true);
                configure_ellipsize(&hosts_lbl, 42);
                row.append(&hosts_lbl);

                if let Some(ref c) = entry.comment {
                    let c_txt = format!("# {c}");
                    let c_lbl = gtk4::Label::new(Some(&c_txt));
                    c_lbl.add_css_class("nd-caption");
                    c_lbl.add_css_class("nd-user-content");
                    configure_ellipsize(&c_lbl, 24);
                    row.append(&c_lbl);
                }

                let rem_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                rem_btn.add_css_class("nd-action-danger");
                rem_btn.set_valign(gtk4::Align::Center);
                rem_btn.set_sensitive(!ro);
                rem_btn.set_tooltip_text(Some(tr(
                    loc,
                    "从待写入列表中移除该自定义条目（点击写入后生效）",
                    "Remove this entry from the draft list (click Apply to save)",
                )));
                set_pointer(&rem_btn);
                {
                    let draft_rem = Rc::clone(&draft_rc);
                    let slot_rem = slot_w.clone();
                    rem_btn.connect_clicked(move |_| {
                        if ro {
                            return;
                        }
                        {
                            let mut list = draft_rem.borrow_mut();
                            if idx < list.len() {
                                list.remove(idx);
                            }
                        }
                        if let Some(slot) = slot_rem.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    });
                }
                row.append(&rem_btn);

                list_w.append(&row);
            }
        })
    };
    *render_slot.borrow_mut() = Some(Rc::clone(&render_hosts));
    {
        let slot_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    let refresh_hosts: Rc<dyn Fn(bool)> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let saved_r = Rc::clone(&saved_entries);
        let draft_r = Rc::clone(&draft_entries);
        let bak_r = Rc::clone(&latest_backup);
        let pres_r = Rc::clone(&preserved_count);
        let render_r = Rc::clone(&render_hosts);
        let fb_r = feedback_lbl.clone();

        Rc::new(move |show_toast: bool| {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let saved_done = Rc::clone(&saved_r);
            let draft_done = Rc::clone(&draft_r);
            let bak_done = Rc::clone(&bak_r);
            let pres_done = Rc::clone(&pres_r);
            let render_done = Rc::clone(&render_r);
            let fb_done = fb_r.clone();
            let coord_done = coord_r.clone();

            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(|| {
                        let snap = probe_etc_hosts_entries()?;
                        let backup = list_all_config_backups(120)
                            .into_iter()
                            .find(|item| item.spec_id == "etc.hosts");
                        Ok::<_, SystemOpsError>((snap, backup))
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((
                            HostsEntriesSnapshot {
                                custom_entries,
                                system_entries_count,
                                ..
                            },
                            backup,
                        )) => {
                            *saved_done.borrow_mut() = custom_entries.clone();
                            *draft_done.borrow_mut() = custom_entries;
                            *bak_done.borrow_mut() = backup;
                            pres_done.set(system_entries_count);
                            render_done();
                            fb_done.remove_css_class("error");
                            if show_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新 /etc/hosts 自定义映射。",
                                    "Refreshed /etc/hosts custom entries.",
                                ));
                            }
                        }
                        Err(err) => {
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 /etc/hosts 失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading /etc/hosts: {err}"),
                            };
                            fb_done.set_text(&msg);
                            render_done();
                        }
                    }
                },
            );
        })
    };

    refresh_hosts(false);
    {
        let rf = Rc::clone(&refresh_hosts);
        refresh_btn.connect_clicked(move |_| rf(true));
    }


    wire_hosts_actions(
        HostsActionsUi {
            ip_entry: &ip_entry,
            hosts_entry: &hosts_entry,
            comment_entry: &comment_entry,
            add_entry_btn: &add_entry_btn,
            feedback_lbl: &feedback_lbl,
            restore_backup_btn: &restore_backup_btn,
            discard_btn: &discard_btn,
            apply_btn: &apply_btn,
            saved_entries: &saved_entries,
            draft_entries: &draft_entries,
            latest_backup: &latest_backup,
            render_hosts: &render_hosts,
            refresh_hosts: &refresh_hosts,
        },
        runtime,
        coord,
        loc,
    );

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
