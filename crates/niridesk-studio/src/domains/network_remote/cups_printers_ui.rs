//! Card `"net-cups-printers"` — Pure-Rust CUPS / IPP 2.0 printer and print-queue control.
//!
//! - **What this file owns**:
//!   - Live printer inventory over `/run/cups/cups.sock` (`Idle`/`Processing`/`Stopped` badge,
//!     optional marker level, default switcher, pause/resume toggle).
//!   - Active print queue list with per-job cancel action.
//! - **Explicitly does NOT own**: Printing dialogs, PPD drivers, or remote SSH/Tailscale toggles
//!   (`remote_services.rs`).
//! - **Degradation invariants**: When CUPS is absent or stopped, renders a calm empty state with
//!   zero errors; all IPP calls run asynchronously via `coord.spawn_scoped`.

use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    CupsSnapshot, DEFAULT_CUPS_SOCKET_PATH, PrinterState, cups_cancel_job,
    cups_set_default_printer, cups_set_printer_paused, probe_cups_snapshot,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_empty_state, build_list, build_list_row,
    build_section_card, clear_box_children, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

/// Build Domain 5 card `"net-cups-printers"`.
pub(in crate::domains::network_remote) fn build_cups_printers_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "CUPS 打印机与队列", "CUPS Printers & Queue"),
        Some(tr(
            loc,
            "通过原生 IPP 协议直连本机 CUPS 服务，管理默认打印机、暂停状态与待打印任务。",
            "Manage local CUPS printers, default destination, pause/resume, and print jobs over native IPP 2.0.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let printers_list = build_list();
    let jobs_label = gtk4::Label::new(Some(tr(loc, "活跃打印队列", "Active Print Queue")));
    jobs_label.add_css_class("nd-caption");
    jobs_label.set_xalign(0.0);
    let jobs_list = build_list();

    body.append(&printers_list);
    body.append(&jobs_label);
    body.append(&jobs_list);

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let pl = printers_list;
        let jl = jobs_list;
        let jlbl = jobs_label;
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let pl_d = pl.clone();
            let jl_d = jl.clone();
            let jlbl_d = jlbl.clone();
            cd.spawn_scoped(&rt, probe_cups_snapshot(), move |snap: CupsSnapshot| {
                clear_box_children(&pl_d);
                clear_box_children(&jl_d);

                if !snap.cups_available {
                    jlbl_d.set_visible(false);
                    pl_d.append(&build_empty_state(
                        "printer-symbolic",
                        tr(loc, "CUPS 打印服务未运行", "CUPS service unavailable"),
                        tr(
                            loc,
                            "安装并启动 CUPS 后即可在此管理无驱 IPP 打印机与任务队列。",
                            "Install and start CUPS to manage IPP printers and queued jobs.",
                        ),
                    ));
                    return;
                }

                jlbl_d.set_visible(true);
                if snap.printers.is_empty() {
                    pl_d.append(&build_empty_state(
                        "printer-symbolic",
                        tr(loc, "暂无已配置打印机", "No printers configured"),
                        tr(loc, "添加 IPP 打印机后刷新即可管理。", "Add an IPP printer and refresh to manage it."),
                    ));
                } else {
                    for p in &snap.printers {
                        let sub = if p.make_model.is_empty() {
                            p.info.clone()
                        } else {
                            p.make_model.clone()
                        };
                        let row = build_list_row(
                            Some("printer-symbolic"),
                            &p.name,
                            if sub.is_empty() { None } else { Some(&sub) },
                            false,
                        );
                        row.title.add_css_class("nd-user-content");
                        if let Some(sub) = &row.subtitle {
                            sub.add_css_class("nd-user-content");
                        }

                        let state_badge = gtk4::Label::new(None);
                        state_badge.add_css_class("nd-badge");
                        let (kind, lbl) = match p.state {
                            PrinterState::Idle => (BadgeKind::Ok, tr(loc, "空闲", "Idle")),
                            PrinterState::Processing => (BadgeKind::Warn, tr(loc, "打印中", "Printing")),
                            PrinterState::Stopped => (BadgeKind::Err, tr(loc, "已暂停", "Stopped")),
                            PrinterState::Unknown => (BadgeKind::Neutral, tr(loc, "未知", "Unknown")),
                        };
                        set_badge_state(&state_badge, kind, lbl);
                        row.trailing.append(&state_badge);

                        if let Some(pct) = p.marker_level_pct {
                            let ink = gtk4::Label::new(Some(&format!("{pct}%")));
                            ink.add_css_class("nd-badge");
                            row.trailing.append(&ink);
                        }

                        if p.is_default {
                            let def_b = gtk4::Label::new(None);
                            def_b.add_css_class("nd-badge");
                            set_badge_state(&def_b, BadgeKind::Ok, tr(loc, "默认", "Default"));
                            row.trailing.append(&def_b);
                        } else {
                            let def_btn = make_pill_button(tr(loc, "设为默认", "Set Default"), false);
                            def_btn.set_sensitive(!ro);
                            let name = p.name.clone();
                            let rt_c = rt_bg.clone();
                            let cd_c = cd_done.clone();
                            def_btn.connect_clicked(move |_| {
                                let n = name.clone();
                                let cd_end = cd_c.clone();
                                cd_c.spawn_scoped(
                                    &rt_c,
                                    async move {
                                        cups_set_default_printer(
                                            Path::new(DEFAULT_CUPS_SOCKET_PATH),
                                            &n,
                                        )
                                        .await
                                    },
                                    move |r| match r {
                                        Ok(()) => cd_end.toast(tr(loc, "已设为默认打印机。", "Default printer updated.")),
                                        Err(e) => cd_end.toast(&e.to_string()),
                                    },
                                );
                            });
                            row.trailing.append(&def_btn);
                        }

                        let will_pause = p.state != PrinterState::Stopped;
                        let pr_btn = make_pill_button(
                            if will_pause {
                                tr(loc, "暂停", "Pause")
                            } else {
                                tr(loc, "恢复", "Resume")
                            },
                            false,
                        );
                        pr_btn.set_sensitive(!ro);
                        let pname = p.name.clone();
                        let rt_p = rt_bg.clone();
                        let cd_p = cd_done.clone();
                        pr_btn.connect_clicked(move |_| {
                            let n = pname.clone();
                            let cd_end = cd_p.clone();
                            cd_p.spawn_scoped(
                                &rt_p,
                                async move {
                                    cups_set_printer_paused(
                                        Path::new(DEFAULT_CUPS_SOCKET_PATH),
                                        &n,
                                        will_pause,
                                    )
                                    .await
                                },
                                move |r| match r {
                                    Ok(()) => cd_end.toast(if will_pause {
                                        tr(loc, "打印机已暂停。", "Printer paused.")
                                    } else {
                                        tr(loc, "打印机已恢复。", "Printer resumed.")
                                    }),
                                    Err(e) => cd_end.toast(&e.to_string()),
                                },
                            );
                        });
                        row.trailing.append(&pr_btn);
                        pl_d.append(&row.root);
                    }
                }

                if snap.jobs.is_empty() {
                    let idle = gtk4::Label::new(Some(tr(loc, "当前没有待处理打印任务。", "No active print jobs.")));
                    idle.add_css_class("nd-caption");
                    idle.set_xalign(0.0);
                    idle.set_margin_top(4);
                    jl_d.append(&idle);
                } else {
                    for j in &snap.jobs {
                        let title = if j.title.is_empty() {
                            format!("#{}", j.id)
                        } else {
                            format!("#{} · {}", j.id, j.title)
                        };
                        let sub = format!("{} · {}", j.printer_name, j.state);
                        let row = build_list_row(
                            Some("document-print-symbolic"),
                            &title,
                            Some(&sub),
                            false,
                        );
                        row.title.add_css_class("nd-user-content");
                        if let Some(sub) = &row.subtitle {
                            sub.add_css_class("nd-user-content");
                        }
                        let cancel_btn = make_pill_button(tr(loc, "取消", "Cancel"), false);
                        cancel_btn.set_sensitive(!ro);
                        let jid = j.id;
                        let rt_j = rt_bg.clone();
                        let cd_j = cd_done.clone();
                        cancel_btn.connect_clicked(move |_| {
                            let cd_end = cd_j.clone();
                            cd_j.spawn_scoped(
                                &rt_j,
                                async move {
                                    cups_cancel_job(Path::new(DEFAULT_CUPS_SOCKET_PATH), jid).await
                                },
                                move |r| match r {
                                    Ok(()) => cd_end.toast(tr(loc, "已取消打印任务。", "Print job canceled.")),
                                    Err(e) => cd_end.toast(&e.to_string()),
                                },
                            );
                        });
                        row.trailing.append(&cancel_btn);
                        jl_d.append(&row.root);
                    }
                }
            });
        })
    };

    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    do_refresh();
    card
}
