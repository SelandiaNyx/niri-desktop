//! Sub-tab 5 (`"containers"`) — Containers, Virtualization Engines (`"pkg-containers"`), and
//! Live Docker/Podman Container Runtime + Waydroid Android Apps Launcher (`"pkg-live-containers"`).
//!
//! - **Owns**:
//!   1. `build_containers_card`: Live inspection and Polkit-authenticated start/stop controls for
//!      `Docker`, `Podman` (`podman.socket`), `Waydroid` (`waydroid-container.service`), and
//!      `Libvirt / KVM` (`libvirtd.service`).
//!   2. `build_live_containers_card`: Live Docker & Podman container inventory (running & stopped)
//!      with `Start` / `Stop` / `Restart` buttons, bounded 80-line **Logs Popover**, plus the
//!      Waydroid Android Apps Launcher list when Waydroid is installed.
//! - **Does NOT own**: App store (`app_store.rs`), Arch repos (`repo_upgrade.rs`), desktop apps
//!   (`installed_autostart.rs`), Flatpak sandbox (`flatpak_sandbox.rs`), or host firewall/ports
//!   (`firewall_ports.rs`).
//! - **Degradation**: Missing runtimes, stopped daemons, and stopped Waydroid sessions degrade
//!   calmly with informative status badges and zero errors; Polkit cancellation leaves unit state
//!   unchanged; all mutating actions honor `runtime.read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ContainerAction, ContainerState, ContainerVirtReport, LiveContainerInfo, LiveContainersReport,
    SystemOpsError, WaydroidAppInfo, WaydroidAppsReport, WaydroidSessionStatus, control_container,
    control_container_runtime_via_polkit, launch_waydroid_app, probe_containers_and_virt,
    probe_live_containers, probe_podman_socket_active, probe_waydroid_apps, read_container_logs,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, set_flow_children_unfocusable,
};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button,
    score_search_match, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const CONTAINER_LOG_TAIL_LINES: usize = 80;

type RefreshContainersSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;
type WeakRefreshContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn(bool)>>>>;
type RenderContainersSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type WeakRenderContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) fn short_container_id(id: &str) -> &str {
    if id.len() > 12 && id.is_char_boundary(12) {
        &id[..12]
    } else {
        id
    }
}

pub(super) fn format_container_state_label(
    state: ContainerState,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    match state {
        ContainerState::Running => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
        ContainerState::Paused => (BadgeKind::Warn, tr(loc, "已暂停", "Paused")),
        ContainerState::Exited | ContainerState::Other => {
            (BadgeKind::Neutral, tr(loc, "已停止", "Exited"))
        }
    }
}

pub(super) fn format_live_containers_badge(
    containers: &[LiveContainerInfo],
    loc: UiLocale,
) -> String {
    if containers.is_empty() {
        return tr(loc, "暂无容器", "No Containers").to_string();
    }
    let running = containers
        .iter()
        .filter(|c| c.state == ContainerState::Running)
        .count();
    let total = containers.len();
    match loc {
        UiLocale::ZhCn => format!("{running} 运行中 · 共 {total} 个"),
        UiLocale::EnUs => format!("{running} Running · {total} Total"),
    }
}

pub(super) fn format_waydroid_count_badge(count: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 款应用"),
        UiLocale::EnUs => format!("{count} Apps"),
    }
}

pub(super) fn filter_waydroid_apps<'a>(
    apps: &'a [WaydroidAppInfo],
    query: &str,
) -> Vec<&'a WaydroidAppInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return apps.iter().collect();
    }
    let mut scored: Vec<(u32, usize, &'a WaydroidAppInfo)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let score = score_search_match(trimmed, &[&app.name, &app.package_name], &[])?;
            Some((score, idx, app))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, app)| app).collect()
}

pub(super) fn build_containers_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (virt_card, virt_actions, virt_body) = build_section_card(
        tr(loc, "容器与虚拟化引擎", "Containers & Virtualization"),
        Some(tr(
            loc,
            "检测并通过 Polkit 启停容器运行时、移动应用沙盒与硬件加速虚拟化守护服务。",
            "Inspect and start/stop container runtimes, mobile sandboxes, and KVM virtualization daemons via Polkit.",
        )),
    );

    let virt_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    virt_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新检测容器与虚拟化引擎运行状态",
        "Re-check container and virtualization daemon status",
    )));
    virt_actions.append(&virt_refresh_btn);

    let virt_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    let containers_virt_rc = Rc::new(RefCell::new(initial.containers_virt.clone()));
    let podman_active_rc = Rc::new(Cell::new(false));
    let virt_busy = Rc::new(Cell::new(false));

    let refresh_virt_grid: Rc<dyn Fn()> = {
        let vg = virt_grid.downgrade();
        let cv_ref = Rc::clone(&containers_virt_rc);
        let pod_ref = Rc::clone(&podman_active_rc);
        let busy_ref = Rc::clone(&virt_busy);
        let idx_ref = Rc::clone(&shared.app_index);
        let hooks_c = hooks.clone();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move || {
            let Some(vg) = vg.upgrade() else {
                return;
            };
            let cv = cv_ref.borrow().clone();
            let pod_active = pod_ref.get();
            let idx = idx_ref.borrow().clone();
            populate_virt_grid(
                &vg,
                &cv,
                pod_active,
                &idx,
                &busy_ref,
                &rt_c,
                &coord_c,
                &cv_ref,
                &pod_ref,
                &hooks_c,
                loc,
            );
        })
    };

    refresh_virt_grid();

    if initial.containers_virt.podman_installed && !runtime.read_only_mode {
        let pod_ref = Rc::clone(&podman_active_rc);
        let reb = Rc::clone(&refresh_virt_grid);
        coord.spawn_scoped(runtime, probe_podman_socket_active(), move |active| {
            if active != pod_ref.get() {
                pod_ref.set(active);
                reb();
            }
        });
    }

    {
        let rt = runtime.clone();
        let cv_ref = Rc::clone(&containers_virt_rc);
        let pod_ref = Rc::clone(&podman_active_rc);
        let reb = Rc::clone(&refresh_virt_grid);
        let hooks_c = hooks.clone();
        let coord_c = coord.clone();
        virt_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let cv_done = Rc::clone(&cv_ref);
            let pod_done = Rc::clone(&pod_ref);
            let reb_done = Rc::clone(&reb);
            let hooks_done = hooks_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::join!(probe_containers_and_virt(), probe_podman_socket_active())
                },
                move |(cv, pod_active)| {
                    btn_done.set_sensitive(true);
                    *cv_done.borrow_mut() = cv;
                    pod_done.set(pod_active);
                    reb_done();
                    hooks_done.trigger_live_containers();
                    coord_done.toast(tr(
                        loc,
                        "已刷新容器与虚拟化引擎状态。",
                        "Refreshed container and virtualization status.",
                    ));
                },
            );
        });
    }

    virt_body.append(&virt_grid);
    virt_card
}

#[allow(clippy::too_many_arguments)]
fn populate_virt_grid(
    grid: &gtk4::Grid,
    cv: &ContainerVirtReport,
    podman_active: bool,
    app_index: &DesktopAppIndex,
    virt_busy: &Rc<Cell<bool>>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    cv_ref: &Rc<RefCell<ContainerVirtReport>>,
    pod_ref: &Rc<Cell<bool>>,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let waydroid_icon = app_index.resolve_icon_for_package("waydroid");
    let virt_items = [
        (
            "Docker",
            "docker.service",
            "drive-multidisk-symbolic",
            cv.docker_installed,
            cv.docker_active,
            tr(loc, "容器编排与镜像构建守护服务", "Container runtime and image builder"),
        ),
        (
            "Podman",
            "podman.socket",
            "drive-multidisk-symbolic",
            cv.podman_installed,
            podman_active,
            tr(loc, "无守护进程根隔离容器引擎", "Daemonless rootless container engine"),
        ),
        (
            "Waydroid",
            "waydroid-container.service",
            waydroid_icon.as_str(),
            cv.waydroid_installed,
            cv.waydroid_active,
            tr(loc, "Wayland 原生移动应用容器环境", "Wayland native mobile container"),
        ),
        (
            "Libvirt / KVM",
            "libvirtd.service",
            "computer-symbolic",
            cv.libvirt_installed,
            cv.libvirt_active,
            tr(loc, "QEMU/KVM 硬件虚拟化管理器", "QEMU/KVM hardware virtualization"),
        ),
    ];

    for (idx, (name, unit, icon_name, installed, active, desc)) in
        virt_items.into_iter().enumerate()
    {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cell.add_css_class("nd-tile");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon_w = app_icon_widget(Some(icon_name), "computer-symbolic", 20);
        let t_lbl = gtk4::Label::new(Some(name));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let badge_txt = if active {
            tr(loc, "运行中", "Active")
        } else if installed {
            tr(loc, "已停止", "Stopped")
        } else {
            tr(loc, "未安装", "Not Installed")
        };
        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nd-badge");
        if active {
            badge.add_css_class("nd-badge-ok");
        }
        top.append(&icon_w);
        top.append(&t_lbl);
        top.append(&badge);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nd-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_wrap(true);
        d_lbl.set_xalign(0.0);

        cell.append(&top);
        cell.append(&d_lbl);

        if installed {
            let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let unit_lbl = gtk4::Label::new(Some(unit));
            unit_lbl.add_css_class("nd-caption");
            unit_lbl.add_css_class("nd-user-content");
            unit_lbl.set_halign(gtk4::Align::Start);
            unit_lbl.set_hexpand(true);

            let want_start = !active;
            let action_btn = make_pill_button(
                if want_start {
                    tr(loc, "启动", "Start")
                } else {
                    tr(loc, "停止", "Stop")
                },
                false,
            );
            if rt.read_only_mode {
                action_btn.set_sensitive(false);
                action_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else if virt_busy.get() {
                action_btn.set_sensitive(false);
            } else {
                action_btn.set_tooltip_text(Some(if want_start {
                    tr(
                        loc,
                        "通过 Polkit 授权启动此容器或虚拟化守护服务",
                        "Start this container or virtualization unit via Polkit",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 授权停止此容器或虚拟化守护服务",
                        "Stop this container or virtualization unit via Polkit",
                    )
                }));
            }

            let grid_c = grid.downgrade();
            let idx_c = app_index.clone();
            let busy_c = Rc::clone(virt_busy);
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let cv_c = Rc::clone(cv_ref);
            let pod_c = Rc::clone(pod_ref);
            let hooks_c = hooks.clone();
            action_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode || busy_c.get() {
                    return;
                }
                let heading = match (want_start, loc) {
                    (true, UiLocale::ZhCn) => format!("启动 {name} 服务？"),
                    (false, UiLocale::ZhCn) => format!("停止 {name} 服务？"),
                    (true, UiLocale::EnUs) => format!("Start {name} service?"),
                    (false, UiLocale::EnUs) => format!("Stop {name} service?"),
                };
                let body = match (want_start, loc) {
                    (true, UiLocale::ZhCn) => format!(
                        "将通过 Polkit 弹窗请求管理员权限启动系统服务单元 {unit}。"
                    ),
                    (false, UiLocale::ZhCn) => format!(
                        "将通过 Polkit 弹窗请求管理员权限停止系统服务单元 {unit}，运行中的容器会话将会中断。"
                    ),
                    (true, UiLocale::EnUs) => format!(
                        "Requests Polkit authorization to start systemd unit {unit}."
                    ),
                    (false, UiLocale::EnUs) => format!(
                        "Requests Polkit authorization to stop systemd unit {unit}, interrupting active sessions."
                    ),
                };
                let accept = if want_start {
                    tr(loc, "授权启动", "Start Service")
                } else {
                    tr(loc, "授权停止", "Stop Service")
                };
                let btn_run = btn.downgrade();
                let grid_run = grid_c.clone();
                let idx_run = idx_c.clone();
                let busy_run = Rc::clone(&busy_c);
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let cv_run = Rc::clone(&cv_c);
                let pod_run = Rc::clone(&pod_c);
                let hooks_run = hooks_c.clone();

                let go = move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    let btn_done = btn_run.clone();
                    let grid_done = grid_run.clone();
                    let idx_done = idx_run.clone();
                    let busy_done = Rc::clone(&busy_run);
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let cv_done = Rc::clone(&cv_run);
                    let pod_done = Rc::clone(&pod_run);
                    let hooks_done = hooks_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = tokio::task::spawn_blocking(move || {
                                control_container_runtime_via_polkit(unit, want_start)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
                            res?;
                            Ok::<(ContainerVirtReport, bool), SystemOpsError>(tokio::join!(
                                probe_containers_and_virt(),
                                probe_podman_socket_active()
                            ))
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok((new_cv, new_pod)) => {
                                    *cv_done.borrow_mut() = new_cv.clone();
                                    pod_done.set(new_pod);
                                    if let Some(g) = grid_done.upgrade() {
                                        populate_virt_grid(
                                            &g,
                                            &new_cv,
                                            new_pod,
                                            &idx_done,
                                            &busy_done,
                                            &rt_done,
                                            &coord_done,
                                            &cv_done,
                                            &pod_done,
                                            &hooks_done,
                                            loc,
                                        );
                                    }
                                    hooks_done.trigger_live_containers();
                                    let msg = match (want_start, loc) {
                                        (true, UiLocale::ZhCn) => format!("已启动 {name}"),
                                        (false, UiLocale::ZhCn) => format!("已停止 {name}"),
                                        (true, UiLocale::EnUs) => format!("Started {name}"),
                                        (false, UiLocale::EnUs) => format!("Stopped {name}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Polkit 授权，服务状态未变更。",
                                        "Polkit authentication cancelled; service unchanged.",
                                    ));
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("控制 {name} 失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed controlling {name}: {err}")
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                };

                if want_start {
                    confirm_suggested_action(Some(btn), &heading, &body, accept, go);
                } else {
                    confirm_destructive(Some(btn), &heading, &body, accept, go);
                }
            });

            footer.append(&unit_lbl);
            footer.append(&action_btn);
            cell.append(&footer);
        }

        grid.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
}

/// Build `"pkg-live-containers"` card: live Docker/Podman containers + Logs popover + Waydroid apps launcher.
pub(super) fn build_live_containers_card(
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

    let render_waydroid_ui: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let idx_ref = Rc::clone(&shared.app_index);
        let wd_ref = Rc::clone(&waydroid_state);
        let probed_ref = Rc::clone(&probed_once);
        let q_ref = Rc::clone(&waydroid_query);
        let host = waydroid_section.downgrade();

        Rc::new(move || {
            let Some(host) = host.upgrade() else {
                return;
            };
            clear_box_children(&host);
            let wd = wd_ref.borrow().clone();
            if !wd.waydroid_installed {
                return;
            }
            let probed = probed_ref.get();

            let waydroid_fallback_icon = idx_ref.borrow().resolve_icon_for_package("waydroid");

            let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let title_lbl = gtk4::Label::new(Some(tr(
                loc,
                "Waydroid Android 应用启动器",
                "Waydroid Android Apps Launcher",
            )));
            title_lbl.add_css_class("nd-section-title");
            title_lbl.set_halign(gtk4::Align::Start);
            title_lbl.set_hexpand(true);
            hdr_row.append(&title_lbl);

            let sess_badge = gtk4::Label::new(None);
            if !probed {
                set_badge_state(
                    &sess_badge,
                    BadgeKind::Neutral,
                    tr(loc, "探测中…", "Probing…"),
                );
            } else if wd.session_status.session_running {
                set_badge_state(
                    &sess_badge,
                    BadgeKind::Ok,
                    tr(loc, "会话运行中", "Session Running"),
                );
            } else {
                set_badge_state(
                    &sess_badge,
                    BadgeKind::Neutral,
                    tr(loc, "会话已停止", "Session Stopped"),
                );
            }
            hdr_row.append(&sess_badge);

            let app_count_badge = gtk4::Label::new(Some(&format_waydroid_count_badge(
                wd.apps.len(),
                loc,
            )));
            app_count_badge.add_css_class("nd-badge");
            app_count_badge.add_css_class("nd-tabular");
            hdr_row.append(&app_count_badge);
            host.append(&hdr_row);

            if !probed && !rt_c.read_only_mode {
                let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                note.add_css_class("nd-inset");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台探测 Waydroid 会话与已安装 Android 应用…",
                    "Probing Waydroid session and Android apps in the background...",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                note.append(&lbl);
                host.append(&note);
                return;
            }

            if !wd.session_status.session_running {
                let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                note.add_css_class("nd-inset");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "Waydroid Android 会话当前未运行；启动会话并点击刷新即可浏览与启动已安装安卓应用。",
                    "Waydroid session is stopped; start a Waydroid session and refresh to browse and launch Android apps.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_wrap(true);
                lbl.set_xalign(0.0);
                note.append(&lbl);
                host.append(&note);
                return;
            }

            if wd.apps.is_empty() {
                let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                note.add_css_class("nd-inset");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "Waydroid 会话已运行，暂未检测到已安装的 Android 应用。",
                    "Waydroid session is running with no installed Android apps found.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_wrap(true);
                note.append(&lbl);
                host.append(&note);
                return;
            }

            let search_entry = gtk4::SearchEntry::builder()
                .placeholder_text(tr(
                    loc,
                    "搜索 Waydroid 应用名称或包名…",
                    "Filter Waydroid apps by name or package...",
                ))
                .text(q_ref.borrow().as_str())
                .hexpand(true)
                .build();
            host.append(&search_entry);

            let flow = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .min_children_per_line(2)
                .max_children_per_line(2)
                .column_spacing(8)
                .row_spacing(8)
                .homogeneous(true)
                .hexpand(true)
                .valign(gtk4::Align::Start)
                .build();

            let scroller = gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vscrollbar_policy(gtk4::PolicyType::Automatic)
                .min_content_height(200)
                .max_content_height(360)
                .propagate_natural_height(true)
                .hexpand(true)
                .child(&flow)
                .build();
            host.append(&scroller);

            let populate_wd_flow: Rc<dyn Fn()> = {
                let wd_inner = Rc::clone(&wd_ref);
                let q_inner = Rc::clone(&q_ref);
                let flow_w = flow.clone();
                let rt_w = rt_c.clone();
                let coord_w = coord_c.clone();
                let fb_icon = waydroid_fallback_icon.clone();

                Rc::new(move || {
                    while let Some(c) = flow_w.first_child() {
                        flow_w.remove(&c);
                    }
                    let report = wd_inner.borrow();
                    let q = q_inner.borrow();
                    let matches = filter_waydroid_apps(&report.apps, &q);
                    if matches.is_empty() {
                        let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                        empty_box.add_css_class("nd-inset");
                        let lbl = gtk4::Label::new(Some(tr(
                            loc,
                            "未找到匹配的 Waydroid 应用。",
                            "No matching Waydroid apps found.",
                        )));
                        lbl.add_css_class("nd-caption");
                        lbl.set_halign(gtk4::Align::Start);
                        empty_box.append(&lbl);
                        flow_w.insert(&empty_box, -1);
                        set_flow_children_unfocusable(&flow_w);
                        return;
                    }

                    for app in matches {
                        let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        tile.add_css_class("nd-tile");

                        let icon_path_str = app.icon_path.as_deref().and_then(|p| p.to_str());
                        let ic = app_icon_widget(icon_path_str, &fb_icon, 24);
                        tile.append(&ic);

                        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                        col.add_css_class("nd-user-content");
                        col.set_hexpand(true);

                        let n_lbl = gtk4::Label::new(Some(&app.name));
                        n_lbl.add_css_class("nd-row-title");
                        n_lbl.add_css_class("nd-user-content");
                        n_lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&n_lbl, 24);

                        let p_lbl = gtk4::Label::new(Some(&app.package_name));
                        p_lbl.add_css_class("nd-caption");
                        p_lbl.add_css_class("nd-user-content");
                        p_lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&p_lbl, 30);

                        col.append(&n_lbl);
                        col.append(&p_lbl);
                        tile.append(&col);

                        let launch_btn = make_pill_button(tr(loc, "启动", "Launch"), false);
                        if rt_w.read_only_mode {
                            launch_btn.set_sensitive(false);
                            launch_btn.set_tooltip_text(Some(tr(
                                loc,
                                "只读预览模式",
                                "Read-only preview",
                            )));
                        } else {
                            let pkg = app.package_name.clone();
                            let name_done = app.name.clone();
                            let rt_l = rt_w.clone();
                            let coord_l = coord_w.clone();
                            launch_btn.connect_clicked(move |btn| {
                                if rt_l.read_only_mode {
                                    return;
                                }
                                btn.set_sensitive(false);
                                let btn_done = btn.clone();
                                let pkg_bg = pkg.clone();
                                let name_toast = name_done.clone();
                                let coord_done = coord_l.clone();
                                coord_l.spawn_scoped(
                                    &rt_l,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            launch_waydroid_app(&pkg_bg)
                                        })
                                        .await
                                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                                    },
                                    move |res| {
                                        btn_done.set_sensitive(true);
                                        match res {
                                            Ok(_) => {
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("已启动 Waydroid 应用：{name_toast}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Launched {name_toast}")
                                                    }
                                                };
                                                coord_done.toast(&msg);
                                            }
                                            Err(err) => {
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("启动失败：{err}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Launch failed: {err}")
                                                    }
                                                };
                                                coord_done.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            });
                        }

                        tile.append(&launch_btn);
                        flow_w.insert(&tile, -1);
                    }
                    set_flow_children_unfocusable(&flow_w);
                })
            };

            populate_wd_flow();

            {
                let q_s = Rc::clone(&q_ref);
                let pop_fn = Rc::clone(&populate_wd_flow);
                search_entry.connect_search_changed(move |entry| {
                    *q_s.borrow_mut() = entry.text().to_string();
                    pop_fn();
                });
            }
        })
    };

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

#[allow(clippy::too_many_arguments)]
fn wire_container_action_button(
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

fn build_container_logs_popover(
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
