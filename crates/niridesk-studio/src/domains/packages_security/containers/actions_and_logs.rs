//! Container lifecycle action buttons and bounded 80-line logs popover.
//!
//! - **What this file owns**: `wire_container_action_button` (Start/Stop/Restart with destructive
//!   confirmations) and `build_container_logs_popover` (weak widget refs avoiding reference cycles).
//! - **Explicitly does NOT touch**: Container list layout (`live_containers_card.rs`) or daemon
//!   unit controls (`virt_overview_card.rs`).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerAction, LiveContainerInfo, control_container, read_container_logs};

use crate::domains::{
    BadgeKind, DomainCoordinator, confirm_destructive, configure_ellipsize, make_pill_button,
    set_badge_state,
};
use crate::runtime::StudioRuntime;

use super::helpers::{
    CONTAINER_LOG_TAIL_LINES, WeakRefreshContainersSlot, WeakRenderContainersSlot,
    short_container_id,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn wire_container_action_button(
    btn: &gtk4::Button,
    cont: &LiveContainerInfo,
    action: ContainerAction,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    busy_flag: &Rc<Cell<bool>>,
    refresh_slot: &WeakRefreshContainersSlot,
    render_slot: &WeakRenderContainersSlot,
    refresh_btn_weak: &glib::WeakRef<gtk4::Button>,
    loc: UiLocale,
) {
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let busy_c = Rc::clone(busy_flag);
    let refresh_c = refresh_slot.clone();
    let render_c = render_slot.clone();
    let ref_btn_c = refresh_btn_weak.clone();
    let runtime_kind = cont.runtime;
    let id_or_name = cont.id.clone();
    let cont_name = cont.name.clone();

    btn.connect_clicked(move |clicked_btn| {
        if rt_c.read_only_mode || busy_c.get() {
            return;
        }
        let execute = {
            let rt_go = rt_c.clone();
            let coord_go = coord_c.clone();
            let busy_go = Rc::clone(&busy_c);
            let refresh_go = refresh_c.clone();
            let render_go = render_c.clone();
            let ref_btn_go = ref_btn_c.clone();
            let id_bg = id_or_name.clone();
            let name_toast = cont_name.clone();
            move || {
                if busy_go.replace(true) {
                    return;
                }
                if let Some(b) = ref_btn_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(slot) = render_go.upgrade()
                    && let Some(ref rf) = *slot.borrow()
                {
                    rf();
                }
                let busy_done = Rc::clone(&busy_go);
                let coord_done = coord_go.clone();
                let refresh_done = refresh_go.clone();
                let render_done = render_go.clone();
                let ref_btn_done = ref_btn_go.clone();
                let name_done = name_toast.clone();
                coord_go.spawn_scoped(
                    &rt_go,
                    async move { control_container(runtime_kind, &id_bg, action).await },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = ref_btn_done.upgrade() {
                            b.set_sensitive(true);
                        }
                        if let Some(slot) = render_done.upgrade()
                            && let Some(ref rf) = *slot.borrow()
                        {
                            rf();
                        }
                        match res {
                            Ok(()) => {
                                let msg = match (action, loc) {
                                    (ContainerAction::Start, UiLocale::ZhCn) => {
                                        format!("已启动容器：{name_done}")
                                    }
                                    (ContainerAction::Stop, UiLocale::ZhCn) => {
                                        format!("已停止容器：{name_done}")
                                    }
                                    (ContainerAction::Restart, UiLocale::ZhCn) => {
                                        format!("已重启容器：{name_done}")
                                    }
                                    (ContainerAction::Start, UiLocale::EnUs) => {
                                        format!("Started container {name_done}")
                                    }
                                    (ContainerAction::Stop, UiLocale::EnUs) => {
                                        format!("Stopped container {name_done}")
                                    }
                                    (ContainerAction::Restart, UiLocale::EnUs) => {
                                        format!("Restarted container {name_done}")
                                    }
                                };
                                coord_done.toast(&msg);
                                if let Some(slot) = refresh_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf(false);
                                }
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("操作容器失败：{err}"),
                                    UiLocale::EnUs => format!("Container action failed: {err}"),
                                };
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            }
        };

        match action {
            ContainerAction::Start => execute(),
            ContainerAction::Stop => {
                let heading = match loc {
                    UiLocale::ZhCn => format!("停止容器 {cont_name}？"),
                    UiLocale::EnUs => format!("Stop container {cont_name}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => {
                        "将向该容器发送停止信号，容器内正在运行的进程将会中止。"
                    }
                    UiLocale::EnUs => {
                        "Sends a stop signal to this container, interrupting running workloads inside it."
                    }
                };
                confirm_destructive(
                    Some(clicked_btn),
                    &heading,
                    body,
                    tr(loc, "停止容器", "Stop"),
                    execute,
                );
            }
            ContainerAction::Restart => {
                let heading = match loc {
                    UiLocale::ZhCn => format!("重启容器 {cont_name}？"),
                    UiLocale::EnUs => format!("Restart container {cont_name}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => {
                        "将重启该容器实例，短暂中断其中正在运行的服务。"
                    }
                    UiLocale::EnUs => {
                        "Restarts this container instance, briefly interrupting services inside it."
                    }
                };
                confirm_destructive(
                    Some(clicked_btn),
                    &heading,
                    body,
                    tr(loc, "重启容器", "Restart"),
                    execute,
                );
            }
        }
    });
}

pub(super) fn build_container_logs_popover(
    cont: &LiveContainerInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(420, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(&cont.name));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 34);

    let sub_lbl = gtk4::Label::new(Some(&format!(
        "{} · {}",
        cont.runtime.label(),
        short_container_id(&cont.id)
    )));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let status_badge = gtk4::Label::new(None);
    set_badge_state(
        &status_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    head.append(&status_badge);

    let reload_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    head.append(&reload_btn);
    root.append(&head);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(260)
        .max_content_height(360)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-code-scroll");

    let tv = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    tv.add_css_class("nd-code-editor");
    tv.add_css_class("nd-user-content");
    scroll.set_child(Some(&tv));
    root.append(&scroll);

    // Weak widget refs eliminate the per-popover `reload_btn -> closure -> reload_btn` cycle.
    let fetch_logs: Rc<dyn Fn()> = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let runtime_kind = cont.runtime;
        let cid = cont.id.clone();
        let buf = tv.buffer().downgrade();
        let badge_w = status_badge.downgrade();
        let btn_w = reload_btn.downgrade();

        Rc::new(move || {
            let (Some(buf), Some(badge_w), Some(btn_w)) =
                (buf.upgrade(), badge_w.upgrade(), btn_w.upgrade())
            else {
                return;
            };
            if rt_c.read_only_mode {
                set_badge_state(
                    &badge_w,
                    BadgeKind::Neutral,
                    tr(loc, "只读预览", "Read-only"),
                );
                buf.set_text(tr(
                    loc,
                    "只读预览模式：跳过实时容器日志查询。",
                    "Read-only preview: live container logs skipped.",
                ));
                btn_w.set_sensitive(false);
                return;
            }
            btn_w.set_sensitive(false);
            set_badge_state(
                &badge_w,
                BadgeKind::Neutral,
                tr(loc, "读取中…", "Loading..."),
            );
            let id_bg = cid.clone();
            let buf_done = buf.downgrade();
            let badge_done = badge_w.downgrade();
            let btn_done = btn_w.downgrade();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    read_container_logs(runtime_kind, &id_bg, CONTAINER_LOG_TAIL_LINES).await
                },
                move |res| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(buf_done), Some(badge_done)) =
                        (buf_done.upgrade(), badge_done.upgrade())
                    else {
                        return;
                    };
                    match res {
                        Ok(text) => {
                            let line_cnt = text.lines().count();
                            let badge_txt = match loc {
                                UiLocale::ZhCn => format!("最近 {line_cnt} 行"),
                                UiLocale::EnUs => format!("Last {line_cnt} Lines"),
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, &badge_txt);
                            if text.trim().is_empty() {
                                buf_done.set_text(tr(
                                    loc,
                                    "该容器暂无日志输出。",
                                    "No log output available for this container.",
                                ));
                            } else {
                                buf_done.set_text(&text);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "读取失败", "Failed"),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取容器日志失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading container logs: {err}"),
                            };
                            buf_done.set_text(&msg);
                        }
                    }
                },
            );
        })
    };

    fetch_logs();
    {
        let fl = Rc::clone(&fetch_logs);
        reload_btn.connect_clicked(move |_| fl());
    }

    popover.set_child(Some(&root));
    popover
}
