//! Initial container/Waydroid reports and pure runtime status & empty-state copy helpers.
//!
//! - **What this file owns**: Seed report construction from `StudioInitialData`, pure classifiers
//!   for Docker/Podman runtime pills and empty-state guidance messages, and the empty-state widget.
//! - **Explicitly does NOT touch**: Async container probing, row action buttons, or Waydroid tiles.
//! - **Safety & degradation boundaries**: Pure classifiers handle missing runtimes, stopped
//!   daemons, and `/var/run/docker.sock` permission errors without panicking or assuming hardware.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ContainerState, LiveContainerInfo, LiveContainersReport, WaydroidAppsReport,
    WaydroidSessionStatus,
};

use crate::domains::BadgeKind;
use crate::runtime::StudioInitialData;

/// Build the seed `LiveContainersReport` from synchronous initial probe metadata.
pub(super) fn initial_containers_report(initial: &StudioInitialData) -> LiveContainersReport {
    LiveContainersReport {
        docker_installed: initial.containers_virt.docker_installed,
        docker_daemon_reachable: initial.containers_virt.docker_active,
        docker_error: None,
        podman_installed: initial.containers_virt.podman_installed,
        podman_reachable: false,
        podman_error: None,
        containers: Vec::new(),
    }
}

/// Build the seed `WaydroidAppsReport` from synchronous initial probe metadata.
pub(super) fn initial_waydroid_report(initial: &StudioInitialData) -> WaydroidAppsReport {
    WaydroidAppsReport {
        waydroid_installed: initial.containers_virt.waydroid_installed,
        session_status: WaydroidSessionStatus {
            waydroid_installed: initial.containers_virt.waydroid_installed,
            container_running: initial.containers_virt.waydroid_active,
            ..WaydroidSessionStatus::default()
        },
        apps: Vec::new(),
        error: None,
    }
}

/// Return `true` when at least one listed container is currently running.
pub(super) fn has_running_container(containers: &[LiveContainerInfo]) -> bool {
    containers
        .iter()
        .any(|c| c.state == ContainerState::Running)
}

/// Compute the semantic badge tone and localized label for the Docker runtime pill.
pub(super) fn docker_chip_state(
    rep: &LiveContainersReport,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !rep.docker_installed {
        (
            BadgeKind::Neutral,
            tr(loc, "Docker：未安装", "Docker: Not Installed"),
        )
    } else if rep.docker_daemon_reachable {
        (
            BadgeKind::Ok,
            tr(loc, "Docker：已连接", "Docker: Connected"),
        )
    } else {
        (
            BadgeKind::Warn,
            tr(loc, "Docker：守护未启动", "Docker: Daemon Stopped"),
        )
    }
}

/// Compute the semantic badge tone and localized label for the Podman runtime pill.
pub(super) fn podman_chip_state(
    rep: &LiveContainersReport,
    probed: bool,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !rep.podman_installed {
        (
            BadgeKind::Neutral,
            tr(loc, "Podman：未安装", "Podman: Not Installed"),
        )
    } else if !probed {
        (
            BadgeKind::Neutral,
            tr(loc, "Podman：探测中…", "Podman: Probing…"),
        )
    } else if rep.podman_reachable {
        (BadgeKind::Ok, tr(loc, "Podman：已就绪", "Podman: Ready"))
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "Podman：未连接", "Podman: Unavailable"),
        )
    }
}

/// Detect whether the Docker probe failed due to socket access permissions (not a missing socket
/// or stopped daemon).
pub(super) fn is_docker_permission_denied(rep: &LiveContainersReport) -> bool {
    rep.docker_installed
        && !rep.docker_daemon_reachable
        && rep.docker_error.as_deref().is_some_and(|e| {
            let lower = e.to_ascii_lowercase();
            let has_perm = lower.contains("permission denied")
                || lower.contains("operation not permitted")
                || lower.contains("eacces")
                || lower.contains("eperm");
            if !has_perm {
                return false;
            }
            !(lower.contains("no such file or directory") || lower.contains("not found"))
        })
}

/// Choose localized guidance copy when no Docker/Podman containers are displayed.
pub(super) fn empty_containers_message(
    rep: &LiveContainersReport,
    probed: bool,
    read_only_mode: bool,
    loc: UiLocale,
) -> &'static str {
    if !probed && !read_only_mode {
        tr(
            loc,
            "正在后台探测 Docker / Podman 容器列表…",
            "Probing Docker/Podman containers in the background...",
        )
    } else if !rep.docker_installed && !rep.podman_installed {
        tr(
            loc,
            "当前系统未安装 Docker 或 Podman 容器运行时。",
            "Neither Docker nor Podman container runtime is installed.",
        )
    } else if rep.podman_reachable {
        tr(
            loc,
            "当前未检测到任何运行中或已停止的 Docker / Podman 容器。",
            "No running or stopped Docker/Podman containers found.",
        )
    } else if is_docker_permission_denied(rep) {
        tr(
            loc,
            "当前用户无权访问 Docker 套接字 (/var/run/docker.sock)；可将用户加入 docker 组后重新登录，或改用免 root 的 Podman。",
            "Permission denied accessing /var/run/docker.sock; add your user to the docker group and re-login, or use rootless Podman.",
        )
    } else if rep.docker_installed && !rep.docker_daemon_reachable {
        tr(
            loc,
            "Docker 守护服务当前未运行，可在上方容器与虚拟化引擎卡片启动后刷新。",
            "Docker daemon is currently stopped; start it in the card above and refresh.",
        )
    } else if rep.podman_installed && !rep.podman_reachable {
        tr(
            loc,
            "Podman 当前未连接或无可用会话，请确认用户级 Podman 环境正常后刷新。",
            "Podman is currently unavailable; verify your rootless Podman session and refresh.",
        )
    } else {
        tr(
            loc,
            "当前未检测到任何运行中或已停止的 Docker / Podman 容器。",
            "No running or stopped Docker/Podman containers found.",
        )
    }
}

/// Build the inset placeholder box rendered when the container list is empty.
pub(super) fn build_empty_containers_box(
    rep: &LiveContainersReport,
    probed: bool,
    read_only_mode: bool,
    loc: UiLocale,
) -> gtk4::Box {
    let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    empty_box.add_css_class("nd-inset");
    let lbl = gtk4::Label::new(Some(empty_containers_message(
        rep,
        probed,
        read_only_mode,
        loc,
    )));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_wrap(true);
    lbl.set_xalign(0.0);
    empty_box.append(&lbl);
    empty_box
}
