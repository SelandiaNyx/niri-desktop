//! Event handlers for Card `"net-hosts"` (Add Entry, Discard Changes, Restore Backup, Apply via
//! Polkit) in `network_remote::vpn_proxy_hosts`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomHostEntry, StoredConfigBackupItem, SystemOpsError, apply_etc_hosts_entries_via_polkit,
    parse_hostnames_input, parse_niridesk_hosts_block, read_stored_config_backup,
    validate_custom_host_entry, validate_hosts_ip,
};

use super::super::confirm_suggested;
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

pub(super) struct HostsActionsUi<'a> {
    pub(super) ip_entry: &'a gtk4::Entry,
    pub(super) hosts_entry: &'a gtk4::Entry,
    pub(super) comment_entry: &'a gtk4::Entry,
    pub(super) add_entry_btn: &'a gtk4::Button,
    pub(super) feedback_lbl: &'a gtk4::Label,
    pub(super) restore_backup_btn: &'a gtk4::Button,
    pub(super) discard_btn: &'a gtk4::Button,
    pub(super) apply_btn: &'a gtk4::Button,
    pub(super) saved_entries: &'a Rc<RefCell<Vec<CustomHostEntry>>>,
    pub(super) draft_entries: &'a Rc<RefCell<Vec<CustomHostEntry>>>,
    pub(super) latest_backup: &'a Rc<RefCell<Option<StoredConfigBackupItem>>>,
    pub(super) render_hosts: &'a Rc<dyn Fn()>,
    pub(super) refresh_hosts: &'a Rc<dyn Fn(bool)>,
}

pub(super) fn wire_hosts_actions(
    ui: HostsActionsUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let ip_entry = ui.ip_entry;
    let hosts_entry = ui.hosts_entry;
    let comment_entry = ui.comment_entry;
    let add_entry_btn = ui.add_entry_btn;
    let feedback_lbl = ui.feedback_lbl;
    let restore_backup_btn = ui.restore_backup_btn;
    let discard_btn = ui.discard_btn;
    let apply_btn = ui.apply_btn;
    let saved_entries = ui.saved_entries;
    let draft_entries = ui.draft_entries;
    let latest_backup = ui.latest_backup;
    let render_hosts = ui.render_hosts;
    let refresh_hosts = ui.refresh_hosts;

    // Add Entry handler
    {
        let rt_a = runtime.clone();
        let coord_a = coord.clone();
        let ip_w = ip_entry.clone();
        let hosts_w = hosts_entry.clone();
        let comment_w = comment_entry.clone();
        let draft_a = Rc::clone(draft_entries);
        let render_a = Rc::clone(render_hosts);
        let fb_a = feedback_lbl.clone();

        add_entry_btn.connect_clicked(move |_| {
            if rt_a.read_only_mode {
                return;
            }
            ip_w.remove_css_class("error");
            hosts_w.remove_css_class("error");
            comment_w.remove_css_class("error");
            fb_a.remove_css_class("error");

            let ip = match validate_hosts_ip(&ip_w.text()) {
                Ok(v) => v,
                Err(err) => {
                    ip_w.add_css_class("error");
                    ip_w.grab_focus();
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("IP 地址格式无效：{err}"),
                        UiLocale::EnUs => format!("Invalid IP address: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };
            let hostnames = match parse_hostnames_input(&hosts_w.text()) {
                Ok(v) => v,
                Err(err) => {
                    hosts_w.add_css_class("error");
                    hosts_w.grab_focus();
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("主机名格式无效：{err}"),
                        UiLocale::EnUs => format!("Invalid hostnames: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };
            let raw_comment = comment_w.text().trim().to_string();
            let comment = if raw_comment.is_empty() {
                None
            } else {
                Some(raw_comment)
            };
            let entry = match validate_custom_host_entry(&CustomHostEntry {
                ip,
                hostnames,
                comment,
            }) {
                Ok(v) => v,
                Err(err) => {
                    let msg_raw = err.to_string().to_ascii_lowercase();
                    if msg_raw.contains("comment") {
                        comment_w.add_css_class("error");
                        comment_w.grab_focus();
                    } else if msg_raw.contains("ip") {
                        ip_w.add_css_class("error");
                        ip_w.grab_focus();
                    } else if msg_raw.contains("host") {
                        hosts_w.add_css_class("error");
                        hosts_w.grab_focus();
                    } else {
                        comment_w.add_css_class("error");
                    }
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("Hosts 条目无效：{err}"),
                        UiLocale::EnUs => format!("Invalid hosts entry: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };

            draft_a.borrow_mut().push(entry);
            ip_w.set_text("");
            hosts_w.set_text("");
            comment_w.set_text("");
            render_a();
            fb_a.set_text(tr(
                loc,
                "已加入待写入列表，请点击“写入 /etc/hosts”完成应用。",
                "Added to draft list; click Apply to /etc/hosts to save.",
            ));
        });
    }

    // Discard Changes handler
    {
        let saved_d = Rc::clone(saved_entries);
        let draft_d = Rc::clone(draft_entries);
        let render_d = Rc::clone(render_hosts);
        let fb_d = feedback_lbl.clone();
        discard_btn.connect_clicked(move |_| {
            *draft_d.borrow_mut() = saved_d.borrow().clone();
            render_d();
            fb_d.remove_css_class("error");
            fb_d.set_text(tr(
                loc,
                "已撤销未保存的 Hosts 改动。",
                "Discarded unsaved Hosts edits.",
            ));
        });
    }

    // Restore Backup handler (reads latest `etc.hosts` backup and restores only the managed block)
    {
        let rt_rb = runtime.clone();
        let coord_rb = coord.clone();
        let bak_rb = Rc::clone(latest_backup);
        let ref_rb = Rc::clone(refresh_hosts);
        let fb_rb = feedback_lbl.clone();
        restore_backup_btn.connect_clicked(move |btn| {
            if rt_rb.read_only_mode {
                return;
            }
            let Some(bak) = bak_rb.borrow().clone() else {
                return;
            };
            let bak_path = bak.backup_path.clone();
            let bak_id = bak.backup_id.clone();
            let btn_w = btn.clone();
            let rt_bg = rt_rb.clone();
            let coord_bg = coord_rb.clone();
            let ref_bg = Rc::clone(&ref_rb);
            let fb_bg = fb_rb.clone();
            btn.set_sensitive(false);
            coord_rb.spawn_scoped(
                &rt_rb,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let raw = read_stored_config_backup(&bak_path)?;
                        parse_niridesk_hosts_block(&raw)
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_w.set_sensitive(!rt_bg.read_only_mode);
                    let entries = match res {
                        Ok(v) => v,
                        Err(err) => {
                            fb_bg.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 /etc/hosts 备份失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading /etc/hosts backup: {err}"),
                            };
                            fb_bg.set_text(&msg);
                            coord_bg.toast(&msg);
                            return;
                        }
                    };
                    let heading = tr(
                        loc,
                        "从历史备份恢复托管 Hosts 区块？",
                        "Restore Managed /etc/hosts Block?",
                    );
                    let body = match loc {
                        UiLocale::ZhCn => format!(
                            "将从备份“{bak_id}”读取并恢复 {} 条托管自定义映射（系统与手动条目仍保持不变），并请求 Polkit 授权写入。是否继续？",
                            entries.len()
                        ),
                        UiLocale::EnUs => format!(
                            "Restores {} managed entry(ies) from backup \"{bak_id}\" inside the isolated NiriDesk block via Polkit. System and manual lines remain untouched. Continue?",
                            entries.len()
                        ),
                    };
                    let btn_run = btn_w.clone();
                    let rt_apply = rt_bg.clone();
                    let coord_apply = coord_bg.clone();
                    let ref_apply = Rc::clone(&ref_bg);
                    let fb_apply = fb_bg.clone();
                    confirm_suggested(
                        Some(&btn_w),
                        heading,
                        &body,
                        tr(loc, "授权恢复", "Restore Backup"),
                        loc,
                        move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_apply.clone();
                            let ref_done = Rc::clone(&ref_apply);
                            let fb_done = fb_apply.clone();
                            coord_apply.spawn_scoped(
                                &rt_apply,
                                async move { apply_etc_hosts_entries_via_polkit(&entries).await },
                                move |apply_res| {
                                    btn_done.set_sensitive(true);
                                    match apply_res {
                                        Ok(()) => {
                                            fb_done.remove_css_class("error");
                                            let msg = tr(
                                                loc,
                                                "已从历史备份恢复 /etc/hosts 托管区块。",
                                                "Restored managed /etc/hosts block from backup.",
                                            );
                                            fb_done.set_text(msg);
                                            coord_done.toast(msg);
                                            ref_done(false);
                                        }
                                        Err(SystemOpsError::PermissionDenied(_)) => {
                                            let msg = tr(
                                                loc,
                                                "已取消 Polkit 授权，未恢复备份。",
                                                "Polkit authorization cancelled; backup not restored.",
                                            );
                                            fb_done.set_text(msg);
                                            coord_done.toast(msg);
                                        }
                                        Err(err) => {
                                            fb_done.add_css_class("error");
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("恢复 /etc/hosts 备份失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed restoring /etc/hosts backup: {err}")
                                                }
                                            };
                                            fb_done.set_text(&msg);
                                            coord_done.toast(&msg);
                                        }
                                    }
                                },
                            );
                        },
                        || {},
                    );
                },
            );
        });
    }

    // Apply to /etc/hosts via Polkit
    {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let draft_p = Rc::clone(draft_entries);
        let ref_p = Rc::clone(refresh_hosts);
        let fb_p = feedback_lbl.clone();

        apply_btn.connect_clicked(move |btn| {
            if rt_p.read_only_mode {
                return;
            }
            let payload = draft_p.borrow().clone();
            let heading = tr(loc, "保存自定义映射至 /etc/hosts？", "Write Custom Entries to /etc/hosts?");
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将备份当前 /etc/hosts 并通过 Polkit 授权更新其中的 {} 条自定义映射；所有系统默认与手动条目将原样保留。是否继续？",
                    payload.len()
                ),
                UiLocale::EnUs => format!(
                    "Backs up /etc/hosts and requests Polkit authorization to apply {} custom entry(ies) inside the isolated NiriDesk block without modifying system entries. Continue?",
                    payload.len()
                ),
            };
            let accept = tr(loc, "授权写入", "Authorize & Write");

            let btn_run = btn.clone();
            let rt_bg = rt_p.clone();
            let coord_bg = coord_p.clone();
            let ref_bg = Rc::clone(&ref_p);
            let fb_bg = fb_p.clone();

            confirm_destructive(Some(btn), heading, &body, accept, move || {
                btn_run.set_sensitive(false);
                fb_bg.remove_css_class("error");
                fb_bg.set_text(tr(
                    loc,
                    "正在备份 /etc/hosts 并请求 Polkit 授权写入…",
                    "Backing up /etc/hosts and requesting Polkit authorization...",
                ));

                let btn_done = btn_run.clone();
                let coord_done = coord_bg.clone();
                let ref_done = Rc::clone(&ref_bg);
                let fb_done = fb_bg.clone();

                coord_bg.spawn_scoped(
                    &rt_bg,
                    async move { apply_etc_hosts_entries_via_polkit(&payload).await },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                let msg = tr(
                                    loc,
                                    "已成功更新 /etc/hosts 并保留原文件备份。",
                                    "Updated /etc/hosts successfully with pre-write backup.",
                                );
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                ref_done(false);
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                let msg = tr(
                                    loc,
                                    "已取消 Polkit 授权，/etc/hosts 未变更。",
                                    "Polkit authorization cancelled; /etc/hosts unchanged.",
                                );
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err(err) => {
                                fb_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("写入 /etc/hosts 失败：{err}"),
                                    UiLocale::EnUs => format!("Failed updating /etc/hosts: {err}"),
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }
}
