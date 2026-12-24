//! Per-entry row builder for Arch `.pacnew` / `.pacsave` files: status badges, diff preview
//! trigger, backup-first Polkit apply (`.pacnew`), and backup-first Polkit removal.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PacFileEntry, PacFileKind, apply_pacnew_via_polkit, remove_pac_file_via_polkit,
};

use super::super::{PolkitOpError, classify_polkit_error};
use super::helpers::{format_pac_kind_badge, format_pac_status_badge};
use super::pacnew_card::PacnewRowCtx;
use crate::domains::{confirm_destructive, configure_ellipsize, make_pill_button, set_badge_state};

pub(super) fn build_pacnew_entry_row(
    entry: &PacFileEntry,
    is_busy: bool,
    ctx: &PacnewRowCtx,
) -> gtk4::Box {
    let loc = ctx.loc;
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);

    let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let kind_badge = gtk4::Label::new(Some(format_pac_kind_badge(entry.kind)));
    kind_badge.add_css_class("nd-badge");
    kind_badge.add_css_class("nd-badge-accent");

    let (st_txt, st_kind) = format_pac_status_badge(entry, loc);
    let st_badge = gtk4::Label::new(Some(st_txt));
    st_badge.add_css_class("nd-badge");
    set_badge_state(&st_badge, st_kind, st_txt);

    let pac_disp = entry.pac_path.display().to_string();
    let pac_lbl = gtk4::Label::new(Some(&pac_disp));
    pac_lbl.add_css_class("nd-row-title");
    pac_lbl.add_css_class("nd-user-content");
    pac_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pac_lbl, 42);

    top_line.append(&kind_badge);
    top_line.append(&st_badge);
    top_line.append(&pac_lbl);
    col.append(&top_line);

    let live_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let pair_prefix = gtk4::Label::new(Some(tr(
        loc,
        "对应现行配置：",
        "Paired live config:",
    )));
    pair_prefix.add_css_class("nd-caption");
    let live_lbl = gtk4::Label::new(Some(&entry.live_path.display().to_string()));
    live_lbl.add_css_class("nd-caption");
    live_lbl.add_css_class("nd-user-content");
    live_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&live_lbl, 46);
    live_row.append(&pair_prefix);
    live_row.append(&live_lbl);
    col.append(&live_row);

    let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    btn_box.set_valign(gtk4::Align::Center);

    let btn_view = make_pill_button(tr(loc, "查看差异", "View Diff"), false);
    let view_a11y = if loc.is_zh() {
        format!("查看差异 {pac_disp}")
    } else {
        format!("View diff for {pac_disp}")
    };
    btn_view.update_property(&[gtk4::accessible::Property::Label(&view_a11y)]);
    {
        let entry_c = entry.clone();
        let dp_c = ctx.diff_panel.clone();
        let dt_c = ctx.diff_target_lbl.clone();
        let dn_c = ctx.diff_note_lbl.clone();
        let db_c = ctx.diff_buffer.clone();
        let ds_c = ctx.diff_scroll.clone();
        btn_view.connect_clicked(move |_| {
            dt_c.set_text(&format!(
                "{}  ↔  {}",
                entry_c.live_path.display(),
                entry_c.pac_path.display()
            ));
            if entry_c.requires_root_read {
                ds_c.set_visible(false);
                dn_c.set_text(tr(
                    loc,
                    "该文件或对应现行配置仅限管理员读取（如 0600 权限），无法在非特权状态下直接生成差异，请在终端以管理员权限审阅合并。",
                    "Root-read permissions (e.g. 0600) are required to inspect this file; review and merge manually with elevated privileges.",
                ));
            } else if entry_c.is_binary {
                ds_c.set_visible(false);
                dn_c.set_text(tr(
                    loc,
                    "文件内容包含二进制数据或超出预览大小上限，无法以文本差异展示。",
                    "File is binary or exceeds text diff preview size limit.",
                ));
            } else if entry_c.identical {
                ds_c.set_visible(false);
                dn_c.set_text(tr(
                    loc,
                    "两者文本内容完全一致，可安全执行「备份并清理」移除冗余文件。",
                    "Contents are byte-identical to the live config; safe to backup and remove.",
                ));
            } else if let Some(ref diff) = entry_c.diff_text {
                dn_c.set_text(if entry_c.is_sensitive_auth {
                    tr(
                        loc,
                        "注意：此文件属于关键账户或认证安全文件，已锁定一键覆盖以防系统无法登录，请参考下方差异人工审阅。",
                        "Warning: critical authentication/credential file — auto-overwrite is locked; review diff below and merge manually.",
                    )
                } else if !entry_c.live_exists {
                    tr(
                        loc,
                        "现行目标文件不存在，下方展示待合并文件完整新增内容。",
                        "Live config file does not exist; full file additions shown below.",
                    )
                } else {
                    tr(
                        loc,
                        "已生成统一差异（- 为现行配置，+ 为新配置内容）。",
                        "Unified diff (- live config, + incoming file).",
                    )
                });
                db_c.set_text(diff);
                ds_c.set_visible(true);
            }
            dp_c.set_visible(true);
        });
    }
    btn_box.append(&btn_view);

    if entry.kind == PacFileKind::Pacnew {
        let btn_apply = make_pill_button(tr(loc, "备份并应用 .pacnew", "Backup & Apply"), true);
        let apply_a11y = if loc.is_zh() {
            format!("备份并应用 {pac_disp}")
        } else {
            format!("Backup and apply {pac_disp}")
        };
        btn_apply.update_property(&[gtk4::accessible::Property::Label(&apply_a11y)]);
        if ctx.rt.read_only_mode {
            btn_apply.set_sensitive(false);
            btn_apply.set_tooltip_text(Some(ctx.ro_tip));
        } else if entry.is_sensitive_auth {
            btn_apply.set_sensitive(false);
            btn_apply.set_tooltip_text(Some(tr(
                loc,
                "关键身份认证或凭据文件禁止自动覆盖，请人工合并检查",
                "Critical auth/credential file cannot be auto-overwritten; merge manually",
            )));
        } else if entry.requires_root_read {
            btn_apply.set_sensitive(false);
            btn_apply.set_tooltip_text(Some(tr(
                loc,
                "需要管理员读取权限后方可安全备份并应用",
                "Requires root read access before safe backup and apply",
            )));
        } else if is_busy {
            btn_apply.set_sensitive(false);
            btn_apply.set_tooltip_text(Some(ctx.action_busy_tip));
        } else {
            let pac_p = entry.pac_path.clone();
            let live_p = entry.live_path.clone();
            let rt_c = ctx.rt.clone();
            let coord_c = ctx.coord.clone();
            let busy_c = Rc::clone(&ctx.busy);
            let meta_c = ctx.meta_lbl.clone();
            let hooks_c = ctx.hooks.clone();
            let scan_c = ctx.scan_slot_weak.clone();
            let rerender_c = Rc::clone(&ctx.rerender_slot);
            let dp_c = ctx.diff_panel.clone();
            btn_apply.connect_clicked(move |b| {
                if rt_c.read_only_mode || busy_c.get() {
                    return;
                }
                let body = if loc.is_zh() {
                    format!(
                        "将先同时备份现行配置 {} 与新文件 {} 至本地备份目录，再通过管理员鉴权以 .pacnew 覆盖生效并清理残留。是否继续？",
                        live_p.display(),
                        pac_p.display()
                    )
                } else {
                    format!(
                        "Back up both {} and {} to $XDG_STATE_HOME/niridesk/config-backups/ and apply .pacnew over the live config via Polkit?",
                        live_p.display(),
                        pac_p.display()
                    )
                };
                let pac_bg = pac_p.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let busy_run = Rc::clone(&busy_c);
                let meta_run = meta_c.clone();
                let hooks_run = hooks_c.clone();
                let scan_run = scan_c.clone();
                let rerender_run = Rc::clone(&rerender_c);
                let dp_run = dp_c.clone();
                confirm_destructive(
                    Some(b),
                    tr(loc, "备份并应用 .pacnew", "Backup & Apply .pacnew"),
                    &body,
                    tr(loc, "备份并鉴权应用", "Backup & Apply"),
                    move || {
                        if busy_run.get() {
                            return;
                        }
                        busy_run.set(true);
                        if let Some(rr) = rerender_run.borrow().as_ref().and_then(|w| w.upgrade()) {
                            rr();
                        }
                        meta_run.remove_css_class("error");
                        meta_run.set_text(tr(
                            loc,
                            "正在备份现行配置与 .pacnew 并请求管理员鉴权应用…",
                            "Backing up live config and .pacnew, then requesting Polkit authorization...",
                        ));
                        let busy_done = Rc::clone(&busy_run);
                        let meta_done = meta_run.clone();
                        let coord_done = coord_run.clone();
                        let hooks_done = hooks_run.clone();
                        let scan_done = scan_run.clone();
                        let rerender_done = Rc::clone(&rerender_run);
                        let dp_done = dp_run.clone();
                        coord_run.spawn_scoped(
                            &rt_run,
                            async move {
                                apply_pacnew_via_polkit(&pac_bg)
                                    .await
                                    .map_err(classify_polkit_error)
                            },
                            move |res| {
                                busy_done.set(false);
                                if let Some(rr) = rerender_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                                    rr();
                                }
                                match res {
                                    Ok(baks) => {
                                        dp_done.set_visible(false);
                                        hooks_done.trigger_refresh_editor_catalog();
                                        hooks_done.trigger_refresh_backup_archive();
                                        if let Some(scan_rc) = scan_done.upgrade()
                                            && let Some(ref f) = *scan_rc.borrow()
                                        {
                                            f(false);
                                        }
                                        let msg = if loc.is_zh() {
                                            format!(
                                                "已留存 {} 份备份并成功应用 .pacnew 配置。",
                                                baks.len()
                                            )
                                        } else {
                                            format!(
                                                "Saved {} backup(s) and applied .pacnew cleanly.",
                                                baks.len()
                                            )
                                        };
                                        meta_done.remove_css_class("error");
                                        meta_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                    Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!(
                                                "已取消管理员鉴权或受安全策略保护，配置文件未改动：{detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Polkit cancelled or blocked by safety policy; files unchanged: {detail}"
                                            ),
                                        };
                                        meta_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                    Err(PolkitOpError::Failed(detail)) => {
                                        meta_done.add_css_class("error");
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!(
                                                "应用 .pacnew 配置失败：{detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Failed applying .pacnew file: {detail}"
                                            ),
                                        };
                                        meta_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                }
                            },
                        );
                    },
                );
            });
        }
        btn_box.append(&btn_apply);
    }

    let btn_remove = make_pill_button(tr(loc, "备份并清理", "Backup & Remove"), false);
    btn_remove.add_css_class("nd-action-danger");
    let rm_a11y = if loc.is_zh() {
        format!("备份并清理 {pac_disp}")
    } else {
        format!("Backup and remove {pac_disp}")
    };
    btn_remove.update_property(&[gtk4::accessible::Property::Label(&rm_a11y)]);
    if ctx.rt.read_only_mode {
        btn_remove.set_sensitive(false);
        btn_remove.set_tooltip_text(Some(ctx.ro_tip));
    } else if entry.requires_root_read {
        btn_remove.set_sensitive(false);
        btn_remove.set_tooltip_text(Some(tr(
            loc,
            "需要管理员读取权限后方可先备份再移除",
            "Requires root read access before safe backup and removal",
        )));
    } else if is_busy {
        btn_remove.set_sensitive(false);
        btn_remove.set_tooltip_text(Some(ctx.action_busy_tip));
    } else {
        let pac_p = entry.pac_path.clone();
        let rt_c = ctx.rt.clone();
        let coord_c = ctx.coord.clone();
        let busy_c = Rc::clone(&ctx.busy);
        let meta_c = ctx.meta_lbl.clone();
        let hooks_c = ctx.hooks.clone();
        let scan_c = ctx.scan_slot_weak.clone();
        let rerender_c = Rc::clone(&ctx.rerender_slot);
        let dp_c = ctx.diff_panel.clone();
        btn_remove.connect_clicked(move |b| {
            if rt_c.read_only_mode || busy_c.get() {
                return;
            }
            let body = if loc.is_zh() {
                format!(
                    "将先备份 {} 至本地配置备份目录，再通过管理员鉴权安全移除该冗余文件。是否继续？",
                    pac_p.display()
                )
            } else {
                format!(
                    "Back up {} to $XDG_STATE_HOME/niridesk/config-backups/ and remove it via Polkit?",
                    pac_p.display()
                )
            };
            let pac_bg = pac_p.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let busy_run = Rc::clone(&busy_c);
            let meta_run = meta_c.clone();
            let hooks_run = hooks_c.clone();
            let scan_run = scan_c.clone();
            let rerender_run = Rc::clone(&rerender_c);
            let dp_run = dp_c.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "备份并清理更新残留文件", "Backup & Remove Residual File"),
                &body,
                tr(loc, "备份并清理", "Backup & Remove"),
                move || {
                    if busy_run.get() {
                        return;
                    }
                    busy_run.set(true);
                    if let Some(rr) = rerender_run.borrow().as_ref().and_then(|w| w.upgrade()) {
                        rr();
                    }
                    meta_run.remove_css_class("error");
                    meta_run.set_text(tr(
                        loc,
                        "正在备份冗余文件并请求管理员鉴权移除…",
                        "Backing up residual file and requesting Polkit removal...",
                    ));
                    let busy_done = Rc::clone(&busy_run);
                    let meta_done = meta_run.clone();
                    let coord_done = coord_run.clone();
                    let hooks_done = hooks_run.clone();
                    let scan_done = scan_run.clone();
                    let rerender_done = Rc::clone(&rerender_run);
                    let dp_done = dp_run.clone();
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            remove_pac_file_via_polkit(&pac_bg)
                                .await
                                .map_err(classify_polkit_error)
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(rr) = rerender_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                                rr();
                            }
                            match res {
                                Ok(_) => {
                                    dp_done.set_visible(false);
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    if let Some(scan_rc) = scan_done.upgrade()
                                        && let Some(ref f) = *scan_rc.borrow()
                                    {
                                        f(false);
                                    }
                                    let msg = tr(
                                        loc,
                                        "已完成本地备份并清理残留文件。",
                                        "Backed up and removed residual file.",
                                    );
                                    meta_done.remove_css_class("error");
                                    meta_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，文件未删除：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or permission denied; file untouched: {detail}"
                                        ),
                                    };
                                    meta_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    meta_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("清理残留文件失败：{detail}"),
                                        UiLocale::EnUs => {
                                            format!("Failed removing residual file: {detail}")
                                        }
                                    };
                                    meta_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }
    btn_box.append(&btn_remove);

    row.append(&col);
    row.append(&btn_box);
    row
}
