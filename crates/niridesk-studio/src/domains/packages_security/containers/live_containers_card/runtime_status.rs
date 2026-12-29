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
use niridesk_sys::{ContainerState, LiveContainerInfo, LiveContainersReport};

use crate::domains::BadgeKind;
use crate::runtime::StudioInitialData;

/// Build the seed `LiveContainersReport` from synchronous initial probe metadata.
pub(super) fn initial_containers_report(initial: &StudioInitialData) -> LiveContainersReport {
    LiveContainersReport {
        docker_installed: initial.containers_virt.docker_installed,
        // A running systemd unit does not prove that this user can reach its socket.
        docker_daemon_reachable: false,
        docker_error: None,
        podman_installed: initial.containers_virt.podman_installed,
        podman_reachable: false,
        podman_error: None,
        containers: Vec::new(),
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
            tr(loc, "Docker：未连接", "Docker: Unavailable"),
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
    if !probed && read_only_mode {
        tr(
            loc,
            "只读预览中未查询本机容器。",
            "Local containers were not queried in this preview.",
        )
    } else if !probed {
        tr(
            loc,
            "点击“查询容器”连接本机引擎，可能启动服务或初始化存储。",
            "Use “Load containers” to connect locally. This may start services or initialize storage.",
        )
    } else if !rep.docker_installed && !rep.podman_installed {
        tr(
            loc,
            "当前系统未安装 Docker 或 Podman 容器运行时。",
            "Neither Docker nor Podman container runtime is installed.",
        )
    } else if rep.podman_reachable || rep.docker_daemon_reachable {
        tr(
            loc,
            "已连接的引擎中没有容器。",
            "No containers were found on the connected engines.",
        )
    } else if is_docker_permission_denied(rep) {
        tr(
            loc,
            "当前用户无权访问本机 Docker 服务。",
            "Your account cannot access the local Docker service.",
        )
    } else if rep.docker_installed && !rep.docker_daemon_reachable {
        tr(
            loc,
            "暂时无法查询本机 Docker 容器。",
            "Local Docker containers could not be queried.",
        )
    } else if rep.podman_installed && !rep.podman_reachable {
        tr(
            loc,
            "暂时无法查询当前用户的 Podman 容器。",
            "Podman containers for this account could not be queried.",
        )
    } else {
        tr(
            loc,
            "已连接的引擎中没有容器。",
            "No containers were found on the connected engines.",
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
