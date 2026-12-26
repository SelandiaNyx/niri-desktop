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

use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};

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

const CUPS_LABEL_MAX_CHARS: usize = 96;
const CUPS_ERROR_MAX_CHARS: usize = 200;

/// Weak handle to the card refresh closure so row action callbacks cannot form a strong `Rc` cycle.
type RefreshSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

fn trigger_weak_refresh(slot: &RefreshSlot) {
    let rf = slot
        .try_borrow()
        .ok()
        .and_then(|g| g.as_ref().and_then(Weak::upgrade));
    if let Some(f) = rf {
        f();
    }
}

/// Canonical 17-char set of Unicode Bidi overrides/isolates/marks, ZWSP/ZWNJ/ZWJ, WJ, and BOM.
const fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Whitespace-first bounded sanitization for untrusted IPP printer/job strings and errors.
fn sanitize_cups_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if is_bidi_or_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

fn format_cups_error(raw: &str, loc: UiLocale) -> String {
    let cleaned = sanitize_cups_text(raw, CUPS_ERROR_MAX_CHARS);
    let body = if cleaned.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        cleaned
    };
    match loc {
        UiLocale::ZhCn => format!("打印操作失败：{body}"),
        UiLocale::EnUs => format!("Print action failed: {body}"),
    }
}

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

    let do_refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let pl_w = printers_list.downgrade();
        let jl_w = jobs_list.downgrade();
        let jlbl_w = jobs_label.downgrade();
        let rf_slot = Rc::clone(&do_refresh_slot);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let pl_dw = pl_w.clone();
            let jl_dw = jl_w.clone();
            let jlbl_dw = jlbl_w.clone();
            let rf_done = Rc::clone(&rf_slot);
            cd.spawn_scoped(&rt, probe_cups_snapshot(), move |snap: CupsSnapshot| {
                let (Some(pl_d), Some(jl_d), Some(jlbl_d)) =
                    (pl_dw.upgrade(), jl_dw.upgrade(), jlbl_dw.upgrade())
                else {
                    return;
                };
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
                        let safe_name = sanitize_cups_text(&p.name, CUPS_LABEL_MAX_CHARS);
                        let raw_sub = if p.make_model.is_empty() {
                            &p.info
                        } else {
                            &p.make_model
                        };
                        let safe_sub = sanitize_cups_text(raw_sub, CUPS_LABEL_MAX_CHARS);
                        let row = build_list_row(
                            Some("printer-symbolic"),
                            if safe_name.is_empty() { "—" } else { &safe_name },
                            if safe_sub.is_empty() { None } else { Some(&safe_sub) },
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
                            let rf_c = Rc::clone(&rf_done);
                            def_btn.connect_clicked(move |_| {
                                let n = name.clone();
                                let cd_end = cd_c.clone();
                                let rf_end = Rc::clone(&rf_c);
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
                                        Ok(()) => {
                                            cd_end.toast(tr(
                                                loc,
                                                "已设为默认打印机。",
                                                "Default printer updated.",
                                            ));
                                            trigger_weak_refresh(&rf_end);
                                        }
                                        Err(e) => {
                                            cd_end.toast(&format_cups_error(&e.to_string(), loc));
                                        }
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
                        let rf_p = Rc::clone(&rf_done);
                        pr_btn.connect_clicked(move |_| {
                            let n = pname.clone();
                            let cd_end = cd_p.clone();
                            let rf_end = Rc::clone(&rf_p);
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
                                    Ok(()) => {
                                        cd_end.toast(if will_pause {
                                            tr(loc, "打印机已暂停。", "Printer paused.")
                                        } else {
                                            tr(loc, "打印机已恢复。", "Printer resumed.")
                                        });
                                        trigger_weak_refresh(&rf_end);
                                    }
                                    Err(e) => cd_end.toast(&format_cups_error(&e.to_string(), loc)),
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
                        let safe_title = sanitize_cups_text(&j.title, CUPS_LABEL_MAX_CHARS);
                        let safe_printer =
                            sanitize_cups_text(&j.printer_name, CUPS_LABEL_MAX_CHARS);
                        let safe_state = sanitize_cups_text(&j.state, CUPS_LABEL_MAX_CHARS);
                        let title = if safe_title.is_empty() {
                            format!("#{}", j.id)
                        } else {
                            format!("#{} · {safe_title}", j.id)
                        };
                        let sub = format!("{safe_printer} · {safe_state}");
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
                        let rf_j = Rc::clone(&rf_done);
                        cancel_btn.connect_clicked(move |_| {
                            let cd_end = cd_j.clone();
                            let rf_end = Rc::clone(&rf_j);
                            cd_j.spawn_scoped(
                                &rt_j,
                                async move {
                                    cups_cancel_job(Path::new(DEFAULT_CUPS_SOCKET_PATH), jid).await
                                },
                                move |r| match r {
                                    Ok(()) => {
                                        cd_end.toast(tr(
                                            loc,
                                            "已取消打印任务。",
                                            "Print job canceled.",
                                        ));
                                        trigger_weak_refresh(&rf_end);
                                    }
                                    Err(e) => cd_end.toast(&format_cups_error(&e.to_string(), loc)),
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

    if let Ok(mut slot) = do_refresh_slot.try_borrow_mut() {
        *slot = Some(Rc::downgrade(&do_refresh));
    }

    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    do_refresh();
    card
}
