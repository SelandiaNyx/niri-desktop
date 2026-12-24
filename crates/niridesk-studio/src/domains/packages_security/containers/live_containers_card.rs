//! Live Docker/Podman container inventory card (`"pkg-live-containers"`).
//!
//! - **What this file owns**: `build_live_containers_card` — runtime status chips, bounded
//!   container rows wired to `actions_and_logs`, embedded `waydroid_section`, and coordinated
//!   background refresh hooked into `DomainSyncHooks`.
//! - **Explicitly does NOT touch**: Daemon Polkit controls (`virt_overview_card.rs`), container
//!   logs popover internals (`actions_and_logs.rs`), or Waydroid tile rendering (`waydroid_section.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ContainerAction, ContainerState, LiveContainersReport, WaydroidAppsReport,
    WaydroidSessionStatus, probe_live_containers, probe_waydroid_apps,
};

use super::super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::actions_and_logs::{build_container_logs_popover, wire_container_action_button};
use super::helpers::{
    RefreshContainersSlot, RenderContainersSlot, format_container_state_label,
    format_live_containers_badge, short_container_id,
};
use super::waydroid_section::build_render_waydroid_ui;

/// Build `"pkg-live-containers"` card: live Docker/Podman containers + Logs popover + Waydroid apps launcher.
pub(in crate::domains::packages_security) fn build_live_containers_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "实时容器管理与 Waydroid 应用启动器",
            "Live Containers & Waydroid Apps",
        ),
        Some(tr(
            loc,
            "启停或重启 Docker 与 Podman 容器、查看最近运行日志，并快速启动 Waydroid Android 应用。",
            "Start, stop, restart, and inspect logs for Docker/Podman containers, and launch Waydroid Android apps.",
        )),
    );

    let summary_badge = gtk4::Label::new(None);
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新查询运行中及已停止的容器和 Waydroid 应用列表",
        "Refresh Docker/Podman containers and Waydroid Android apps",
    )));

    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    let init_containers = LiveContainersReport {
        docker_installed: initial.containers_virt.docker_installed,
        docker_daemon_reachable: initial.containers_virt.docker_active,
        docker_error: None,
        podman_installed: initial.containers_virt.podman_installed,
        podman_reachable: false,
        podman_error: None,
        containers: Vec::new(),
    };
    let init_waydroid = WaydroidAppsReport {
        waydroid_installed: initial.containers_virt.waydroid_installed,
        session_status: WaydroidSessionStatus {
            waydroid_installed: initial.containers_virt.waydroid_installed,
            container_running: initial.containers_virt.waydroid_active,
            ..WaydroidSessionStatus::default()
        },
        apps: Vec::new(),
        error: None,
    };

    let containers_state = Rc::new(RefCell::new(init_containers));
    let waydroid_state = Rc::new(RefCell::new(init_waydroid));
    let waydroid_query = Rc::new(RefCell::new(String::new()));
    let probed_once = Rc::new(Cell::new(false));
    let busy_flag = Rc::new(Cell::new(false));

    // Runtime pills bar
    let runtime_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let docker_chip = gtk4::Label::new(None);
    let podman_chip = gtk4::Label::new(None);
    runtime_bar.append(&docker_chip);
    runtime_bar.append(&podman_chip);
    body.append(&runtime_bar);

    // Live Docker/Podman container rows (bounded height so many containers never push Waydroid offscreen)
    let containers_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let containers_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(60)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&containers_list_box)
        .build();
    body.append(&containers_scroller);

    // Waydroid launcher section
    let waydroid_section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&waydroid_section);

    let refresh_all_fn: RefreshContainersSlot = Rc::new(RefCell::new(None));
    let render_containers_slot: RenderContainersSlot = Rc::new(RefCell::new(None));
    let refresh_btn_weak = refresh_btn.downgrade();

    let render_containers_ui: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = Rc::clone(&containers_state);
        let probed_ref = Rc::clone(&probed_once);
        let busy_ref = Rc::clone(&busy_flag);
        let badge_w = summary_badge.downgrade();
        let d_chip = docker_chip.downgrade();
        let p_chip = podman_chip.downgrade();
        let list_w = containers_list_box.downgrade();
        let refresh_slot = Rc::downgrade(&refresh_all_fn);
        let render_slot = Rc::downgrade(&render_containers_slot);
        let ref_btn_w = refresh_btn_weak.clone();

        Rc::new(move || {
            let (Some(badge_w), Some(d_chip), Some(p_chip), Some(list_w)) = (
                badge_w.upgrade(),
                d_chip.upgrade(),
                p_chip.upgrade(),
                list_w.upgrade(),
            ) else {
                return;
            };
            let rep = state_ref.borrow().clone();
            let probed = probed_ref.get();
            badge_w.set_text(&format_live_containers_badge(&rep.containers, loc));
            if rep
                .containers
                .iter()
                .any(|c| c.state == ContainerState::Running)
            {
                badge_w.add_css_class("nd-badge-accent");
            } else {
                badge_w.remove_css_class("nd-badge-accent");
            }

            if !rep.docker_installed {
                set_badge_state(
                    &d_chip,
                    BadgeKind::Neutral,
                    tr(loc, "Docker：未安装", "Docker: Not Installed"),
                );
            } else if rep.docker_daemon_reachable {
                set_badge_state(
                    &d_chip,
                    BadgeKind::Ok,
                    tr(loc, "Docker：已连接", "Docker: Connected"),
                );
            } else {
                set_badge_state(
                    &d_chip,
                    BadgeKind::Warn,
                    tr(loc, "Docker：守护未启动", "Docker: Daemon Stopped"),
                );
            }

            if !rep.podman_installed {
                set_badge_state(
                    &p_chip,
                    BadgeKind::Neutral,
                    tr(loc, "Podman：未安装", "Podman: Not Installed"),
                );
            } else if !probed {
                set_badge_state(
                    &p_chip,
                    BadgeKind::Neutral,
                    tr(loc, "Podman：探测中…", "Podman: Probing…"),
                );
            } else if rep.podman_reachable {
                set_badge_state(
                    &p_chip,
                    BadgeKind::Ok,
                    tr(loc, "Podman：已就绪", "Podman: Ready"),
                );
            } else {
                set_badge_state(
                    &p_chip,
                    BadgeKind::Neutral,
                    tr(loc, "Podman：未连接", "Podman: Unavailable"),
                );
            }

            clear_box_children(&list_w);

            if rep.containers.is_empty() {
                let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                empty_box.add_css_class("nd-inset");
                let docker_perm_denied = rep.docker_error.as_deref().is_some_and(|e| {
                    let lower = e.to_ascii_lowercase();
                    lower.contains("permission denied") || lower.contains("docker.sock")
                });
                let msg = if !probed && !rt_c.read_only_mode {
                    tr(
                        loc,
                        "正在后台探测 Docker / Podman 容器列表…",
                        "Probing Docker/Podman containers in the background...",
                    )
                } else if docker_perm_denied {
                    tr(
                        loc,
                        "当前用户无权访问 Docker 套接字 (/var/run/docker.sock)；可将用户加入 docker 组后重新登录，或改用免 root 的 Podman。",
                        "Permission denied accessing /var/run/docker.sock; add your user to the docker group and re-login, or use rootless Podman.",
                    )
                } else if !rep.docker_installed && !rep.podman_installed {
                    tr(
                        loc,
                        "当前系统未安装 Docker 或 Podman 容器运行时。",
                        "Neither Docker nor Podman container runtime is installed.",
                    )
                } else if rep.docker_installed
                    && !rep.docker_daemon_reachable
                    && !rep.podman_reachable
                {
                    tr(
                        loc,
                        "Docker 守护服务当前未运行，可在上方容器与虚拟化引擎卡片启动后刷新。",
                        "Docker daemon is currently stopped; start it in the card above and refresh.",
                    )
                } else {
                    tr(
                        loc,
                        "当前未检测到任何运行中或已停止的 Docker / Podman 容器。",
                        "No running or stopped Docker/Podman containers found.",
                    )
                };
                let lbl = gtk4::Label::new(Some(msg));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_wrap(true);
                lbl.set_xalign(0.0);
                empty_box.append(&lbl);
                list_w.append(&empty_box);
                return;
            }

            let ro = rt_c.read_only_mode;
            let is_busy = busy_ref.get();
            let cont_list = build_list();
            for cont in &rep.containers {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");

                let rt_badge = gtk4::Label::new(Some(cont.runtime.label()));
                rt_badge.add_css_class("nd-badge");
                rt_badge.add_css_class("nd-badge-accent");
                rt_badge.set_valign(gtk4::Align::Center);
                row.append(&rt_badge);

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                info_col.add_css_class("nd-user-content");
                info_col.set_hexpand(true);

                let name_lbl = gtk4::Label::new(Some(&cont.name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&name_lbl, 28);

                let mut meta_parts = vec![
                    short_container_id(&cont.id).to_string(),
                    cont.image.clone(),
                    cont.status.clone(),
                ];
                if !cont.ports.is_empty() {
                    meta_parts.push(cont.ports.clone());
                }
                let meta_lbl = gtk4::Label::new(Some(&meta_parts.join(" · ")));
                meta_lbl.add_css_class("nd-caption");
                meta_lbl.add_css_class("nd-user-content");
                meta_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&meta_lbl, 56);

                info_col.append(&name_lbl);
                info_col.append(&meta_lbl);
                row.append(&info_col);

                let (state_kind, state_txt) = format_container_state_label(cont.state, loc);
                let state_badge = gtk4::Label::new(None);
                set_badge_state(&state_badge, state_kind, state_txt);
                state_badge.set_valign(gtk4::Align::Center);
                row.append(&state_badge);

                // Action buttons: Start or Stop + Restart
                if cont.state == ContainerState::Running {
                    let restart_btn = make_pill_button(tr(loc, "重启", "Restart"), false);
                    let stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
                    stop_btn.add_css_class("nd-action-danger");
                    set_pointer(&stop_btn);

                    if ro || is_busy {
                        restart_btn.set_sensitive(false);
                        stop_btn.set_sensitive(false);
                        if ro {
                            restart_btn.set_tooltip_text(Some(tr(
                                loc,
                                "只读预览模式",
                                "Read-only preview",
                            )));
                            stop_btn.set_tooltip_text(Some(tr(
                                loc,
                                "只读预览模式",
                                "Read-only preview",
                            )));
                        }
                    }

                    wire_container_action_button(
                        &restart_btn,
                        cont,
                        ContainerAction::Restart,
                        &rt_c,
                        &coord_c,
                        &busy_ref,
                        &refresh_slot,
                        &render_slot,
                        &ref_btn_w,
                        loc,
                    );
                    wire_container_action_button(
                        &stop_btn,
                        cont,
                        ContainerAction::Stop,
                        &rt_c,
                        &coord_c,
                        &busy_ref,
                        &refresh_slot,
                        &render_slot,
                        &ref_btn_w,
                        loc,
                    );
                    row.append(&restart_btn);
                    row.append(&stop_btn);
                } else {
                    let start_btn = make_pill_button(tr(loc, "启动", "Start"), false);
                    if ro || is_busy {
                        start_btn.set_sensitive(false);
                        if ro {
                            start_btn.set_tooltip_text(Some(tr(
                                loc,
                                "只读预览模式",
                                "Read-only preview",
                            )));
                        }
                    }
                    wire_container_action_button(
                        &start_btn,
                        cont,
                        ContainerAction::Start,
                        &rt_c,
                        &coord_c,
                        &busy_ref,
                        &refresh_slot,
                        &render_slot,
                        &ref_btn_w,
                        loc,
                    );
                    row.append(&start_btn);
                }

                // Logs Popover button
                let logs_btn = gtk4::MenuButton::builder()
                    .label(tr(loc, "日志", "Logs"))
                    .valign(gtk4::Align::Center)
                    .build();
                logs_btn.add_css_class("nd-cpu-menu");
                set_pointer(&logs_btn);
                logs_btn.set_tooltip_text(Some(tr(
                    loc,
                    "查看该容器最近 80 行运行日志",
                    "Inspect the last 80 lines of container logs",
                )));
                {
                    let cont_owned = cont.clone();
                    let rt_log = rt_c.clone();
                    let coord_log = coord_c.clone();
                    logs_btn.set_create_popup_func(move |mb| {
                        let pop = build_container_logs_popover(&cont_owned, &rt_log, &coord_log, loc);
                        mb.set_popover(Some(&pop));
                    });
                    logs_btn.connect_destroy(|mb| {
                        mb.set_popover(gtk4::Popover::NONE);
                    });
                }
                row.append(&logs_btn);

                cont_list.append(&row);
            }
            list_w.append(&cont_list);
        })
    };
    *render_containers_slot.borrow_mut() = Some(Rc::clone(&render_containers_ui));

    let render_waydroid_ui = build_render_waydroid_ui(
        runtime,
        coord,
        shared,
        &waydroid_state,
        &probed_once,
        &waydroid_query,
        &waydroid_section,
        loc,
    );

    let refresh_all: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let cont_ref = Rc::clone(&containers_state);
        let wd_ref = Rc::clone(&waydroid_state);
        let probed_ref = Rc::clone(&probed_once);
        let busy_ref = Rc::clone(&busy_flag);
        let r_cont = Rc::clone(&render_containers_ui);
        let r_wd = Rc::clone(&render_waydroid_ui);
        let ref_btn = refresh_btn.downgrade();

        Rc::new(move |show_toast: bool| {
            // Read-only probes stay functional in `read_only_mode` (only mutating actions are blocked).
            if busy_ref.get() {
                return;
            }
            if let Some(b) = ref_btn.upgrade() {
                b.set_sensitive(false);
            }
            let btn_done = ref_btn.clone();
            let cont_done = Rc::clone(&cont_ref);
            let wd_done = Rc::clone(&wd_ref);
            let probed_done = Rc::clone(&probed_ref);
            let rc_done = Rc::clone(&r_cont);
            let rw_done = Rc::clone(&r_wd);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { tokio::join!(probe_live_containers(), probe_waydroid_apps()) },
                move |(cont_rep, wd_rep)| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    *cont_done.borrow_mut() = cont_rep;
                    *wd_done.borrow_mut() = wd_rep;
                    probed_done.set(true);
                    rc_done();
                    rw_done();
                    if show_toast {
                        coord_done.toast(tr(
                            loc,
                            "已刷新实时容器与 Waydroid 应用列表。",
                            "Refreshed live containers and Waydroid apps.",
                        ));
                    }
                },
            );
        })
    };
    *refresh_all_fn.borrow_mut() = Some(Rc::clone(&refresh_all));

    {
        let ra = Rc::clone(&refresh_all);
        *hooks.refresh_live_containers_ui.borrow_mut() = Some(Rc::new(move || {
            ra(false);
        }));
    }
    {
        let ra_clear = Rc::clone(&refresh_all_fn);
        let rc_clear = Rc::clone(&render_containers_slot);
        let hook_clear = Rc::clone(&hooks.refresh_live_containers_ui);
        card.connect_destroy(move |_| {
            ra_clear.borrow_mut().take();
            rc_clear.borrow_mut().take();
            hook_clear.borrow_mut().take();
        });
    }

    render_containers_ui();
    render_waydroid_ui();

    if !runtime.read_only_mode {
        refresh_all(false);
    }

    {
        let ra = Rc::clone(&refresh_all);
        refresh_btn.connect_clicked(move |_| {
            ra(true);
        });
    }

    card
}
