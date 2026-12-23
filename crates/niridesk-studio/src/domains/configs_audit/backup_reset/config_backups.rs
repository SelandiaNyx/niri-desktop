//! Card `"config-backups-history"`: read/preview/prune browser over local `.bak` archives.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    StoredConfigBackupItem, delete_stored_config_backup, list_all_config_backups,
    read_stored_config_backup,
};

use super::super::{BoolTriggerSlot, ConfigsAuditHooks};
use super::snapshots_card::{INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    confirm_destructive, configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

/// Build Card `"config-backups-history"` inspecting `$XDG_STATE_HOME/niridesk/config-backups/`.
pub(in crate::domains::configs_audit) fn build_config_backups_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "单文件配置历史备份归档", "Config Backup History Archive"),
        Some(tr(
            loc,
            "集中浏览编辑器保存、内核调优、模块策略与 pacnew 处理前自动留存的历史备份，支持内容预览与按需清理。",
            "Browse local .bak backups created before config edits, kernel tuning, module updates, and .pacnew resolutions.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Loading...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新备份", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取本地配置备份目录…",
        "Loading local configuration backup archive...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(150)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    // Collapsible Backup Content Preview Panel
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "备份内容预览", "Backup Content Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let btn_close_prev = make_pill_button(tr(loc, "收起预览", "Hide Preview"), false);
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&btn_close_prev);
    preview_panel.append(&prev_hdr);

    let prev_buf = gtk4::TextBuffer::new(None);
    let prev_view = gtk4::TextView::with_buffer(&prev_buf);
    prev_view.set_monospace(true);
    prev_view.set_editable(false);
    prev_view.set_top_margin(6);
    prev_view.set_bottom_margin(6);
    prev_view.set_left_margin(10);
    prev_view.set_right_margin(10);
    prev_view.add_css_class("nd-code-editor");
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(140)
        .max_content_height(220)
        .hexpand(true)
        .child(&prev_view)
        .build();
    prev_scroll.add_css_class("nd-code-scroll");
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    {
        let pp = preview_panel.clone();
        btn_close_prev.connect_clicked(move |_| pp.set_visible(false));
    }

    let items_state: Rc<RefCell<Vec<StoredConfigBackupItem>>> = Rc::new(RefCell::new(Vec::new()));
    let load_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let show_all_backups = Rc::new(Cell::new(false));
    let probed_once = Rc::new(Cell::new(false));
    let trigger_slot: BoolTriggerSlot = Rc::new(RefCell::new(None));
    let weak_trigger_slot = Rc::downgrade(&trigger_slot);
    type WeakRenderSlot = Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>>;
    let self_render_slot: WeakRenderSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let items_ref = Rc::clone(&items_state);
        let err_ref = Rc::clone(&load_error);
        let show_all_r = Rc::clone(&show_all_backups);
        let probed_r = Rc::clone(&probed_once);
        let lb = list_box;
        let cnt_b = count_badge;
        let pp = preview_panel;
        let pp_lbl = prev_path_lbl;
        let pp_buf = prev_buf;
        let rt = runtime.clone();
        let coord_r = coord.clone();
        let trig_weak = weak_trigger_slot.clone();
        let self_r = Rc::clone(&self_render_slot);

        let render_rc: Rc<dyn Fn()> = Rc::new(move || {
            clear_box_children(&lb);
            if !probed_r.get() {
                return;
            }
            if let Some(ref err_msg) = *err_ref.borrow() {
                pp.set_visible(false);
                set_badge_state(&cnt_b, BadgeKind::Err, tr(loc, "读取失败", "Load Failed"));
                let msg = match loc {
                    UiLocale::ZhCn => format!("读取本地配置备份目录失败：{err_msg}"),
                    UiLocale::EnUs => format!("Failed loading config backup archive: {err_msg}"),
                };
                let err_lbl = gtk4::Label::new(Some(&msg));
                err_lbl.add_css_class("nd-caption");
                err_lbl.add_css_class("nd-user-content");
                err_lbl.add_css_class("error");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_wrap(true);
                err_lbl.set_xalign(0.0);
                lb.append(&err_lbl);
                return;
            }

            let list = items_ref.borrow().clone();
            let capped_at_fetch = list.len() >= MAX_FETCH_BACKUPS;
            cnt_b.set_text(&match (loc.is_zh(), capped_at_fetch) {
                (true, true) => format!("{} 份备份以上", list.len()),
                (true, false) => format!("{} 份备份", list.len()),
                (false, true) => format!("{}+ Backups", list.len()),
                (false, false) => format!("{} Backups", list.len()),
            });

            if list.is_empty() {
                pp.set_visible(false);
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无单文件配置备份记录，修改配置或处理 pacnew 后将自动留存于此。",
                    "No single-file config backups recorded yet; edits and .pacnew actions archive here automatically.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let expanded = show_all_r.get();
            let display_cap = if expanded {
                list.len()
            } else {
                INITIAL_BACKUP_CAP
            };

            let backups_list = build_list();
            for item in list.iter().take(display_cap) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let spec_lbl = gtk4::Label::new(Some(&item.spec_id));
                spec_lbl.add_css_class("nd-row-title");
                spec_lbl.add_css_class("nd-user-content");
                spec_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&spec_lbl, 34);
                let id_lbl = gtk4::Label::new(Some(&item.backup_id));
                id_lbl.add_css_class("nd-badge");
                id_lbl.add_css_class("nd-user-content");
                title_line.append(&spec_lbl);
                title_line.append(&id_lbl);
                col.append(&title_line);

                let ts_secs = (item.created_at_ms / 1000) as i64;
                let ts_txt = glib::DateTime::from_unix_local(ts_secs)
                    .ok()
                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S").ok())
                    .map(|g| g.to_string())
                    .unwrap_or_default();
                let size_txt = format_bytes_compact(item.byte_len);
                let meta_txt = if ts_txt.is_empty() {
                    size_txt
                } else {
                    format!("{ts_txt} · {size_txt}")
                };
                let meta_lbl = gtk4::Label::new(Some(&meta_txt));
                meta_lbl.add_css_class("nd-caption");
                meta_lbl.add_css_class("nd-tabular");
                meta_lbl.set_halign(gtk4::Align::Start);
                col.append(&meta_lbl);

                let full_label = format!("{}/{}", item.spec_id, item.backup_id);
                let btn_prev = make_pill_button(tr(loc, "预览内容", "Preview"), false);
                let prev_a11y = if loc.is_zh() {
                    format!("预览备份内容 {full_label}")
                } else {
                    format!("Preview backup {full_label}")
                };
                btn_prev.update_property(&[gtk4::accessible::Property::Label(&prev_a11y)]);
                {
                    let p_bg = item.backup_path.clone();
                    let label_txt = full_label.clone();
                    let rt_p = rt.clone();
                    let coord_p = coord_r.clone();
                    let pp_c = pp.clone();
                    let ppl_c = pp_lbl.clone();
                    let ppb_c = pp_buf.clone();
                    btn_prev.connect_clicked(move |_| {
                        let path_c = p_bg.clone();
                        let lbl_c = label_txt.clone();
                        let pp_d = pp_c.clone();
                        let ppl_d = ppl_c.clone();
                        let ppb_d = ppb_c.clone();
                        let coord_d = coord_p.clone();
                        coord_p.spawn_scoped(
                            &rt_p,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    read_stored_config_backup(&path_c).map_err(|e| e.to_string())
                                })
                                .await
                                .map_err(|e| e.to_string())?
                            },
                            move |res| match res {
                                Ok(content) => {
                                    ppl_d.set_text(&lbl_c);
                                    ppb_d.set_text(&content);
                                    pp_d.set_visible(true);
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("无法读取该备份文件内容：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Unable to preview backup file: {err}")
                                        }
                                    };
                                    coord_d.toast(&msg);
                                }
                            },
                        );
                    });
                }

                let btn_del = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del.add_css_class("nd-action-danger");
                let del_a11y = if loc.is_zh() {
                    format!("删除备份 {full_label}")
                } else {
                    format!("Delete backup {full_label}")
                };
                btn_del.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                if rt.read_only_mode {
                    btn_del.set_sensitive(false);
                    btn_del.set_tooltip_text(Some(ro_tip));
                } else {
                    let p_bg = item.backup_path.clone();
                    let spec_n = item.spec_id.clone();
                    let bak_n = item.backup_id.clone();
                    let rt_d = rt.clone();
                    let coord_d = coord_r.clone();
                    let trig_d = trig_weak.clone();
                    btn_del.connect_clicked(move |b| {
                        if rt_d.read_only_mode {
                            return;
                        }
                        let body = if loc.is_zh() {
                            format!("确定删除本地历史备份 {spec_n}/{bak_n} 吗？")
                        } else {
                            format!("Delete local backup archive {spec_n}/{bak_n}?")
                        };
                        let path_run = p_bg.clone();
                        let rt_run = rt_d.clone();
                        let coord_run = coord_d.clone();
                        let trig_run = trig_d.clone();
                        confirm_destructive(
                            Some(b),
                            tr(loc, "删除本地配置备份", "Delete Config Backup"),
                            &body,
                            tr(loc, "确认删除", "Delete"),
                            move || {
                                let coord_done = coord_run.clone();
                                let trig_done = trig_run.clone();
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            delete_stored_config_backup(&path_run)
                                                .map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| match res {
                                        Ok(()) => {
                                            if let Some(trig_rc) = trig_done.upgrade()
                                                && let Some(ref f) = *trig_rc.borrow()
                                            {
                                                f(false);
                                            }
                                            coord_done.toast(tr(
                                                loc,
                                                "已清理所选配置备份。",
                                                "Deleted selected config backup.",
                                            ));
                                        }
                                        Err(err) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("删除配置备份失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed deleting config backup: {err}")
                                                }
                                            };
                                            coord_done.toast(&msg);
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                row.append(&col);
                row.append(&btn_prev);
                row.append(&btn_del);
                backups_list.append(&row);
            }
            lb.append(&backups_list);

            if list.len() > INITIAL_BACKUP_CAP || capped_at_fetch {
                let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let note_txt = if expanded {
                    if loc.is_zh() {
                        if capped_at_fetch {
                            format!("已展开最新 {} 份（达到单次加载上限）。", list.len())
                        } else {
                            format!("已展开全部 {} 份历史备份。", list.len())
                        }
                    } else if capped_at_fetch {
                        format!("Showing newest {} backups (fetch cap reached).", list.len())
                    } else {
                        format!("Showing all {} backups.", list.len())
                    }
                } else if loc.is_zh() {
                    if capped_at_fetch {
                        format!(
                            "仅展示最新 {INITIAL_BACKUP_CAP} 份（至少 {} 份）。",
                            list.len()
                        )
                    } else {
                        format!(
                            "仅展示最新 {INITIAL_BACKUP_CAP} 份（共 {} 份）。",
                            list.len()
                        )
                    }
                } else if capped_at_fetch {
                    format!(
                        "Showing latest {INITIAL_BACKUP_CAP} of {}+ backups.",
                        list.len()
                    )
                } else {
                    format!(
                        "Showing latest {INITIAL_BACKUP_CAP} of {} backups.",
                        list.len()
                    )
                };
                let note = gtk4::Label::new(Some(&note_txt));
                note.add_css_class("nd-caption");
                note.set_hexpand(true);
                note.set_halign(gtk4::Align::Start);
                foot.append(&note);
                if list.len() > INITIAL_BACKUP_CAP {
                    let toggle_btn = make_pill_button(
                        if expanded {
                            tr(loc, "收起列表", "Show Less")
                        } else {
                            tr(loc, "显示全部", "Show All")
                        },
                        false,
                    );
                    let sa = Rc::clone(&show_all_r);
                    let sr = Rc::clone(&self_r);
                    toggle_btn.connect_clicked(move |_| {
                        sa.set(!sa.get());
                        if let Some(f) = sr.borrow().as_ref().and_then(|w| w.upgrade()) {
                            f();
                        }
                    });
                    foot.append(&toggle_btn);
                }
                lb.append(&foot);
            }
        });
        *self_render_slot.borrow_mut() = Some(Rc::downgrade(&render_rc));
        render_rc
    };

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let items_r = Rc::clone(&items_state);
        let err_r = Rc::clone(&load_error);
        let probed_r = Rc::clone(&probed_once);
        let r_fn = Rc::clone(&render_fn);
        let btn_l = refresh_btn.clone();

        Rc::new(move |notify_toast: bool| {
            btn_l.set_sensitive(false);
            let items_done = Rc::clone(&items_r);
            let err_done = Rc::clone(&err_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done = btn_l.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| list_all_config_backups(MAX_FETCH_BACKUPS))
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    probed_done.set(true);
                    match res {
                        Ok(items) => {
                            *err_done.borrow_mut() = None;
                            *items_done.borrow_mut() = items;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新本地配置备份历史列表。",
                                    "Refreshed config backup archive.",
                                ));
                            }
                        }
                        Err(err) => {
                            *err_done.borrow_mut() = Some(err.clone());
                            r_done();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("刷新本地配置备份失败：{err}"),
                                UiLocale::EnUs => format!("Failed refreshing backup archive: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *trigger_slot.borrow_mut() = Some(Rc::clone(&trigger_load));
    {
        let slot_clear = Rc::clone(&trigger_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    {
        let tl_hook = Rc::clone(&trigger_load);
        *hooks.refresh_backup_archive.borrow_mut() = Some(Rc::new(move || tl_hook(false)));
    }

    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    card
}
