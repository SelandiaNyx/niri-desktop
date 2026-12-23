//! Card `"storage-snapper-coredump"` — Btrfs Snapper file-level diff & single-file restore
//! plus `systemd-coredump` crash black-box inspector & vacuum.
//!
//! - **What this file owns**:
//!   - 2-column summary tile grid (Snapper config/count & coredump count/size).
//!   - Config selector, snapshot diff list, per-file Polkit restore, and policy cleanup trigger.
//!   - Collapsible `systemd-coredump` crash inspector with sanitized clipboard copy and vacuum.
//! - **Explicitly does NOT own**: Bootloader default kernel switching or snapshot creation
//!   (`boot_kernels.rs`) or privileged backend helpers (`niridesk-sys::os_convergence::snapper_coredump`).
//! - **Safety & degradation boundaries**: Protected auth/boot files are blocked in `niridesk-sys`;
//!   destructive restores/vacuums require `confirm_destructive`; missing Snapper degrades cleanly.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    CoredumpInventory, SnapperInventory, probe_snapper_inventory, query_sanitized_coredump_info,
    query_snapper_diff, restore_snapper_file_via_polkit, run_snapper_cleanup_via_polkit,
    scan_coredump_dir, vacuum_coredumps_via_polkit,
};

use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_disclosure, build_empty_state, build_list,
    build_list_row, build_section_card, build_tile_grid, clear_box_children, confirm_action,
    confirm_destructive, make_pill_button,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

#[derive(Clone, Default)]
struct SnapCoreSnapshot {
    snapper: SnapperInventory,
    coredumps: CoredumpInventory,
}

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

/// Build Domain 7 card `"storage-snapper-coredump"`.
pub(in crate::domains::storage_services) fn build_snapper_coredump_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "快照差异恢复与崩溃记录",
            "Snapshot Diff Restore & Crash Inspector",
        ),
        Some(tr(
            loc,
            "对比 Btrfs Snapper 快照差异并安全恢复单文件，或审阅与清理 systemd-coredump 崩溃记录。",
            "Diff Btrfs Snapper snapshots for single-file restore and inspect or vacuum systemd-coredump records.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let cleanup_btn = make_pill_button(tr(loc, "策略清理", "Run Cleanup"), false);
    cleanup_btn.set_sensitive(!runtime.read_only_mode);
    actions.append(&refresh_btn);
    actions.append(&cleanup_btn);

    let grid = build_tile_grid(2);
    let (snap_tile, snap_val) = make_stat_tile(
        tr(loc, "Snapper 快照状态", "Snapper Snapshots"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (core_tile, core_val) = make_stat_tile(
        tr(loc, "coredump 崩溃转储", "Coredump Storage"),
        "—",
    );
    append_tile_to_grid(&grid, &snap_tile, 150);
    append_tile_to_grid(&grid, &core_tile, 150);

    let cfg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cfg_lbl = gtk4::Label::new(Some(tr(loc, "快照配置：", "Config:")));
    cfg_lbl.add_css_class("nd-caption");
    let cfg_dropdown = gtk4::DropDown::from_strings(&[]);
    cfg_dropdown.set_visible(false);
    cfg_row.append(&cfg_lbl);
    cfg_row.append(&cfg_dropdown);
    cfg_row.set_visible(false);

    let snap_list = build_list();
    let diff_header = gtk4::Label::new(None);
    diff_header.add_css_class("nd-caption");
    diff_header.set_xalign(0.0);
    diff_header.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    diff_header.set_visible(false);
    let diff_list = build_list();
    diff_list.set_visible(false);

    let core_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    core_box.set_margin_top(6);
    let vacuum_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    vacuum_row.set_halign(gtk4::Align::End);
    let vacuum_btn = make_pill_button(tr(loc, "清空崩溃转储", "Vacuum Coredumps"), false);
    vacuum_btn.set_sensitive(!runtime.read_only_mode);
    vacuum_row.append(&vacuum_btn);
    let core_list = build_list();
    core_box.append(&vacuum_row);
    core_box.append(&core_list);
    let core_disc = build_disclosure(
        tr(loc, "systemd-coredump 崩溃记录", "systemd-coredump Crash Inspector"),
        None,
        false,
        &core_box,
    );

    body.append(&grid);
    body.append(&cfg_row);
    body.append(&snap_list);
    body.append(&diff_header);
    body.append(&diff_list);
    body.append(&core_disc);

    let active_cfg: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let suppress_cfg_cb = Rc::new(RefCell::new(false));

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ac = Rc::clone(&active_cfg);
        let sup = Rc::clone(&suppress_cfg_cb);
        let cr = cfg_row.clone();
        let dd = cfg_dropdown.clone();
        let sv = snap_val;
        let cv = core_val;
        let sl = snap_list;
        let dh = diff_header;
        let dl = diff_list;
        let cl = core_list;
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let chosen = ac.borrow().clone();
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let ac_d = Rc::clone(&ac);
            let sup_d = Rc::clone(&sup);
            let cr_d = cr.clone();
            let dd_d = dd.clone();
            let sv_d = sv.clone();
            let cv_d = cv.clone();
            let sl_d = sl.clone();
            let dh_d = dh.clone();
            let dl_d = dl.clone();
            let cl_d = cl.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || SnapCoreSnapshot {
                        snapper: probe_snapper_inventory(&chosen),
                        coredumps: scan_coredump_dir(),
                    })
                    .await
                },
                move |res| {
                    let Ok(snap) = res else { return };
                    clear_box_children(&sl_d);
                    clear_box_children(&cl_d);

                    if !snap.snapper.snapper_installed || snap.snapper.configs.is_empty() {
                        sv_d.set_text(tr(loc, "未配置", "Unavailable"));
                        cr_d.set_visible(false);
                        dh_d.set_visible(false);
                        dl_d.set_visible(false);
                        sl_d.append(&build_empty_state(
                            "system-reboot-symbolic",
                            tr(loc, "未检测到 Snapper 快照配置", "No Snapper configs detected"),
                            tr(
                                loc,
                                "在 Btrfs 上配置 Snapper 后可在此查看快照差异并恢复单文件。",
                                "Configure Snapper on Btrfs to inspect diffs and restore individual files.",
                            ),
                        ));
                    } else {
                        let sel_cfg = if ac_d.borrow().is_empty()
                            || !snap.snapper.configs.contains(&ac_d.borrow())
                        {
                            snap.snapper.configs[0].clone()
                        } else {
                            ac_d.borrow().clone()
                        };
                        *ac_d.borrow_mut() = sel_cfg.clone();

                        if snap.snapper.configs.len() > 1 {
                            *sup_d.borrow_mut() = true;
                            let items: Vec<&str> =
                                snap.snapper.configs.iter().map(String::as_str).collect();
                            let model = gtk4::StringList::new(&items);
                            dd_d.set_model(Some(&model));
                            if let Some(pos) =
                                snap.snapper.configs.iter().position(|c| c == &sel_cfg)
                            {
                                dd_d.set_selected(pos as u32);
                            }
                            dd_d.set_visible(true);
                            cr_d.set_visible(true);
                            *sup_d.borrow_mut() = false;
                        } else {
                            cr_d.set_visible(false);
                        }

                        sv_d.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("{sel_cfg} · {} 个快照", snap.snapper.snapshots.len())
                            }
                            UiLocale::EnUs => {
                                format!("{sel_cfg} · {} snapshots", snap.snapper.snapshots.len())
                            }
                        });

                        let rows: Vec<_> = snap
                            .snapper
                            .snapshots
                            .iter()
                            .filter(|s| s.id > 0)
                            .take(10)
                            .collect();
                        if rows.is_empty() {
                            sl_d.append(&build_empty_state(
                                "document-revert-symbolic",
                                tr(loc, "暂无可对比的历史快照", "No snapshots available"),
                                tr(loc, "创建快照后可在此对比差异。", "Create a snapshot to diff against live files."),
                            ));
                        } else {
                            for s in rows {
                                let title = format!("#{} · {}", s.id, s.description);
                                let sub = format!("{} · {}", s.kind, s.date);
                                let row = build_list_row(
                                    Some("document-revert-symbolic"),
                                    &title,
                                    Some(&sub),
                                    false,
                                );
                                row.title.add_css_class("nd-user-content");
                                if let Some(sub) = &row.subtitle {
                                    sub.add_css_class("nd-user-content");
                                }
                                let diff_btn = make_pill_button(tr(loc, "查看差异", "View Diff"), false);
                                let snap_id = s.id;
                                let cfg_c = sel_cfg.clone();
                                let rt_d = rt_bg.clone();
                                let cd_d = cd_done.clone();
                                let dh_c = dh_d.clone();
                                let dl_c = dl_d.clone();
                                diff_btn.connect_clicked(move |_| {
                                    let cfg_bg = cfg_c.clone();
                                    let dh_in = dh_c.clone();
                                    let dl_in = dl_c.clone();
                                    let rt_r = rt_d.clone();
                                    let cd_r = cd_d.clone();
                                    let cfg_r = cfg_c.clone();
                                    cd_d.spawn_scoped(
                                        &rt_d,
                                        async move {
                                            tokio::task::spawn_blocking(move || {
                                                query_snapper_diff(&cfg_bg, snap_id, 0)
                                            })
                                            .await
                                        },
                                        move |diff_res| {
                                            clear_box_children(&dl_in);
                                            dh_in.set_visible(true);
                                            dl_in.set_visible(true);
                                            match diff_res {
                                                Ok(Ok(changes)) => {
                                                    dh_in.set_text(&match loc {
                                                        UiLocale::ZhCn => format!(
                                                            "快照 #{snap_id} 差异：共 {} 项变更（最多显示前 30 项）",
                                                            changes.len()
                                                        ),
                                                        UiLocale::EnUs => format!(
                                                            "Snapshot #{snap_id} diff: {} changed files (showing up to 30)",
                                                            changes.len()
                                                        ),
                                                    });
                                                    if changes.is_empty() {
                                                        dl_in.append(&build_empty_state(
                                                            "object-select-symbolic",
                                                            tr(loc, "无文件差异", "No file differences"),
                                                            tr(loc, "该快照与当前系统一致。", "Matches the live filesystem."),
                                                        ));
                                                    } else {
                                                        for ch in changes.iter().take(30) {
                                                            let r = build_list_row(
                                                                Some("text-x-generic-symbolic"),
                                                                &ch.path,
                                                                Some(&ch.flags),
                                                                false,
                                                            );
                                                            r.title.add_css_class("nd-user-content");
                                                            if let Some(sub) = &r.subtitle {
                                                                sub.add_css_class("nd-user-content");
                                                            }
                                                            let restore_btn = make_pill_button(
                                                                tr(loc, "单文件恢复", "Restore File"),
                                                                false,
                                                            );
                                                            restore_btn.set_sensitive(!ro);
                                                            let target = ch.path.clone();
                                                            let cfg_f = cfg_r.clone();
                                                            let rt_f = rt_r.clone();
                                                            let cd_f = cd_r.clone();
                                                            restore_btn.connect_clicked(move |btn| {
                                                                let body_txt = match loc {
                                                                    UiLocale::ZhCn => format!(
                                                                        "将先备份当前文件，再从快照 #{snap_id} 恢复：{target}"
                                                                    ),
                                                                    UiLocale::EnUs => format!(
                                                                        "Back up the live file and restore from snapshot #{snap_id}: {target}"
                                                                    ),
                                                                };
                                                                let cfg_go = cfg_f.clone();
                                                                let t_go = target.clone();
                                                                let rt_go = rt_f.clone();
                                                                let cd_go = cd_f.clone();
                                                                confirm_destructive(
                                                                    Some(btn),
                                                                    tr(loc, "恢复单个系统文件", "Restore Single File"),
                                                                    &body_txt,
                                                                    tr(loc, "恢复", "Restore"),
                                                                    move || {
                                                                        let cd_end = cd_go.clone();
                                                                        cd_go.spawn_scoped(
                                                                            &rt_go,
                                                                            async move {
                                                                                tokio::task::spawn_blocking(move || {
                                                                                    restore_snapper_file_via_polkit(&cfg_go, snap_id, &t_go)
                                                                                })
                                                                                .await
                                                                            },
                                                                            move |r| match r {
                                                                                Ok(Ok(())) => cd_end.toast(tr(loc, "单文件恢复已完成。", "File restored from snapshot.")),
                                                                                Ok(Err(e)) => cd_end.toast(&e.to_string()),
                                                                                Err(e) => cd_end.toast(&e.to_string()),
                                                                            },
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                            r.trailing.append(&restore_btn);
                                                            dl_in.append(&r.root);
                                                        }
                                                    }
                                                }
                                                Ok(Err(e)) => {
                                                    dh_in.set_text(&e.to_string());
                                                }
                                                Err(e) => {
                                                    dh_in.set_text(&e.to_string());
                                                }
                                            }
                                        },
                                    );
                                });
                                row.trailing.append(&diff_btn);
                                sl_d.append(&row.root);
                            }
                        }
                    }

                    let cores = &snap.coredumps;
                    let sz = format_bytes_compact(cores.total_bytes);
                    cv_d.set_text(&match loc {
                        UiLocale::ZhCn => format!("{} 个 · {sz}", cores.entries.len()),
                        UiLocale::EnUs => format!("{} dumps · {sz}", cores.entries.len()),
                    });
                    if cores.entries.is_empty() {
                        cl_d.append(&build_empty_state(
                            "security-high-symbolic",
                            tr(loc, "暂无崩溃转储记录", "No coredump records"),
                            tr(loc, "系统运行稳定，未发现存储的崩溃文件。", "No stored crash dumps found."),
                        ));
                    } else {
                        for entry in cores.entries.iter().take(15) {
                            let sub = format!(
                                "PID {} · UID {} · {}",
                                entry.pid,
                                entry.uid,
                                format_bytes_compact(entry.size_bytes)
                            );
                            let row = build_list_row(
                                Some("dialog-warning-symbolic"),
                                &entry.comm,
                                Some(&sub),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(sub) = &row.subtitle {
                                sub.add_css_class("nd-user-content");
                            }
                            let copy_btn = make_pill_button(
                                tr(loc, "复制脱敏摘要", "Copy Sanitized Info"),
                                false,
                            );
                            let pid = entry.pid;
                            let rt_i = rt_bg.clone();
                            let cd_i = cd_done.clone();
                            copy_btn.connect_clicked(move |btn| {
                                let btn_c = btn.clone();
                                let cd_end = cd_i.clone();
                                cd_i.spawn_scoped(
                                    &rt_i,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            query_sanitized_coredump_info(pid)
                                        })
                                        .await
                                    },
                                    move |r| match r {
                                        Ok(Ok(info)) => {
                                            btn_c.clipboard().set_text(&info);
                                            cd_end.toast(tr(loc, "已复制脱敏崩溃摘要。", "Copied sanitized crash summary."));
                                        }
                                        Ok(Err(e)) => cd_end.toast(&e.to_string()),
                                        Err(e) => cd_end.toast(&e.to_string()),
                                    },
                                );
                            });
                            row.trailing.append(&copy_btn);
                            cl_d.append(&row.root);
                        }
                    }
                },
            );
        })
    };

    {
        let ac = Rc::clone(&active_cfg);
        let sup = Rc::clone(&suppress_cfg_cb);
        let rf = Rc::clone(&do_refresh);
        cfg_dropdown.connect_selected_item_notify(move |dd| {
            if *sup.borrow() {
                return;
            }
            if let Some(obj) = dd.selected_item().and_downcast::<gtk4::StringObject>() {
                *ac.borrow_mut() = obj.string().to_string();
                rf();
            }
        });
    }
    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ac = Rc::clone(&active_cfg);
        let rf = Rc::clone(&do_refresh);
        cleanup_btn.connect_clicked(move |btn| {
            let cfg = ac.borrow().clone();
            if cfg.is_empty() {
                cd.toast(tr(loc, "当前无可用 Snapper 配置。", "No Snapper config available."));
                return;
            }
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            confirm_action(
                Some(btn),
                tr(loc, "执行 Snapper 策略清理", "Run Snapper Cleanup"),
                tr(
                    loc,
                    "将通过 Polkit 按配置规则清理过期快照。",
                    "Run Snapper number cleanup policy via Polkit.",
                ),
                tr(loc, "执行清理", "Cleanup"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = Rc::clone(&rf_c);
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                run_snapper_cleanup_via_polkit(&cfg, "number")
                            })
                            .await
                        },
                        move |r| match r {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(loc, "Snapper 清理已完成。", "Snapper cleanup completed."));
                                rf_end();
                            }
                            Ok(Err(e)) => cd_end.toast(&e.to_string()),
                            Err(e) => cd_end.toast(&e.to_string()),
                        },
                    );
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let rf = Rc::clone(&do_refresh);
        vacuum_btn.connect_clicked(move |btn| {
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            confirm_destructive(
                Some(btn),
                tr(loc, "清空全部崩溃转储", "Vacuum All Coredumps"),
                tr(
                    loc,
                    "将通过 Polkit 删除全部存储的 coredump 转储文件以释放磁盘空间。",
                    "Delete all stored coredump files via Polkit to reclaim disk space.",
                ),
                tr(loc, "清空", "Vacuum"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = Rc::clone(&rf_c);
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(vacuum_coredumps_via_polkit).await
                        },
                        move |r| match r {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(loc, "已清空崩溃转储文件。", "Coredumps vacuumed."));
                                rf_end();
                            }
                            Ok(Err(e)) => cd_end.toast(&e.to_string()),
                            Err(e) => cd_end.toast(&e.to_string()),
                        },
                    );
                },
            );
        });
    }

    do_refresh();
    card
}
