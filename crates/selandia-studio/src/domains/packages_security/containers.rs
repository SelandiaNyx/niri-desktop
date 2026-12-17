//! Sub-tab 5 (`"containers"`) — Containers & Virtualization Engines (`"pkg-containers"`).
//!
//! - **Owns**: Live inspection and Polkit-authenticated start/stop controls for `Docker`,
//!   `Podman` (`podman.socket`), `Waydroid` (`waydroid-container.service`), and `Libvirt / KVM`
//!   (`libvirtd.service`).
//! - **Does NOT own**: App store (`app_store.rs`), Arch repos (`repo_upgrade.rs`), desktop apps
//!   (`installed_autostart.rs`), or host firewall/ports (`firewall_ports.rs`).
//! - **Degradation**: Missing container runtimes render cleanly with a neutral `Not Installed`
//!   badge and no action button; Polkit authorization cancellation leaves unit state unchanged.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ContainerVirtReport, SystemOpsError, control_container_runtime_via_polkit,
    probe_containers_and_virt, probe_podman_socket_active,
};

use super::shared::AppControlShared;
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_section_card, confirm_destructive,
    make_pill_button,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) fn build_containers_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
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

    let refresh_virt_grid: Rc<dyn Fn()> = {
        let vg = virt_grid.clone();
        let cv_ref = Rc::clone(&containers_virt_rc);
        let pod_ref = Rc::clone(&podman_active_rc);
        let idx_ref = Rc::clone(&shared.app_index);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move || {
            let cv = cv_ref.borrow().clone();
            let pod_active = pod_ref.get();
            let idx = idx_ref.borrow().clone();
            populate_virt_grid(
                &vg,
                &cv,
                pod_active,
                &idx,
                &rt_c,
                &coord_c,
                &cv_ref,
                &pod_ref,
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
        let coord_c = coord.clone();
        virt_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let cv_done = Rc::clone(&cv_ref);
            let pod_done = Rc::clone(&pod_ref);
            let reb_done = Rc::clone(&reb);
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
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    cv_ref: &Rc<RefCell<ContainerVirtReport>>,
    pod_ref: &Rc<Cell<bool>>,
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
        cell.add_css_class("nyx-subcard");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon_w = app_icon_widget(Some(icon_name), "computer-symbolic", 20);
        let t_lbl = gtk4::Label::new(Some(name));
        t_lbl.add_css_class("nyx-nav-title");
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
        badge.add_css_class("nyx-badge");
        if active {
            badge.add_css_class("nyx-badge-ok");
        }
        top.append(&icon_w);
        top.append(&t_lbl);
        top.append(&badge);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_wrap(true);
        d_lbl.set_xalign(0.0);

        cell.append(&top);
        cell.append(&d_lbl);

        if installed {
            let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let unit_lbl = gtk4::Label::new(Some(unit));
            unit_lbl.add_css_class("nyx-caption");
            unit_lbl.add_css_class("nyx-user-content");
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

            let grid_c = grid.clone();
            let idx_c = app_index.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let cv_c = Rc::clone(cv_ref);
            let pod_c = Rc::clone(pod_ref);
            action_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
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
                let btn_run = btn.clone();
                let grid_run = grid_c.clone();
                let idx_run = idx_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let cv_run = Rc::clone(&cv_c);
                let pod_run = Rc::clone(&pod_c);

                confirm_destructive(Some(btn), &heading, &body, accept, move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let grid_done = grid_run.clone();
                    let idx_done = idx_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let cv_done = Rc::clone(&cv_run);
                    let pod_done = Rc::clone(&pod_run);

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
                            btn_done.set_sensitive(true);
                            match res {
                                Ok((new_cv, new_pod)) => {
                                    *cv_done.borrow_mut() = new_cv.clone();
                                    pod_done.set(new_pod);
                                    populate_virt_grid(
                                        &grid_done,
                                        &new_cv,
                                        new_pod,
                                        &idx_done,
                                        &rt_done,
                                        &coord_done,
                                        &cv_done,
                                        &pod_done,
                                        loc,
                                    );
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
                });
            });

            footer.append(&unit_lbl);
            footer.append(&action_btn);
            cell.append(&footer);
        }

        grid.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
}
