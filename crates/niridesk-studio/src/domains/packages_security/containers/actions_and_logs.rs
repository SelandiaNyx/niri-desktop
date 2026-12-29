//! Lifecycle actions bind each button to a verified container instance and
//! the inventory revision that displayed it. Closing the Studio window keeps
//! only a temporary application hold during readback. The logs child module
//! is read-only and owns its own generation and byte limits.

mod logs;
pub(super) use logs::build_container_logs_popover;

use crate::domains::{DomainCoordinator, confirm_action, confirm_destructive};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::flatpak_containers::{ContainerIssue, ContainerTarget};
use niridesk_sys::{ContainerAction, LiveContainerInfo, control_container};
use std::rc::Rc;

use super::helpers::{
    MAX_CONTAINER_NAME_CHARS, RefreshRequest, Revision, WeakRefreshContainersSlot,
    format_short_container_id, issue_message, local_scope, sanitize_single_line,
};

fn format_container_display_label(cont: &LiveContainerInfo) -> String {
    let name = sanitize_single_line(&cont.name, MAX_CONTAINER_NAME_CHARS);
    if !name.is_empty() {
        name
    } else {
        format_short_container_id(&cont.id)
    }
}

/// Weak UI handles break the ownership chain from a button back to its
/// containing list. The revision belongs to the *rendered* inventory, never
/// to a name or row index that may later identify a different workload.
pub(super) struct RowActions {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub revision: Rc<Revision>,
    pub generation: u64,
    pub refresh: WeakRefreshContainersSlot,
    pub list: glib::WeakRef<gtk4::Box>,
    pub refresh_btn: glib::WeakRef<gtk4::Button>,
    pub loc: UiLocale,
}

impl RowActions {
    pub fn active(&self) -> bool {
        !self.runtime.read_only_mode
            && self.revision.valid(self.generation)
            && self.list.upgrade().is_some()
    }

    fn submit(&self, target: ContainerTarget, action: ContainerAction) {
        let loc = self.loc;
        let feedback = self.coord.feedback();
        if !feedback.current() || !self.active() || !target.permits(action) {
            feedback.toast(issue_message(ContainerIssue::Changed, loc));
            return;
        }
        let Some(job) = self.revision.begin(self.generation) else {
            return;
        };
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(false);
        }
        if let Some(button) = self.refresh_btn.upgrade() {
            button.set_sensitive(false);
        }
        let revision = self.revision.clone();
        let refresh = self.refresh.clone();
        // Closing the window must not abort an already authorized action mid-readback.
        // Keep only the application alive. Never retain the page via widget pointers.
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        let progress =
            self.coord
                .progress_notice(tr(loc, "正在核实容器状态…", "Checking container state…"));
        self.runtime.spawn_on_main(
            async move { control_container(&target, action).await },
            move |result| {
                drop(progress);
                let _hold = hold;
                if !revision.finish(job) || !feedback.current() {
                    return;
                }
                let message = match result {
                    Ok(()) => match action {
                        ContainerAction::Start => {
                            tr(loc, "已确认容器启动。", "Container start verified.")
                        }
                        ContainerAction::Stop => {
                            tr(loc, "已确认容器停止。", "Container stop verified.")
                        }
                        ContainerAction::Restart => {
                            tr(loc, "已确认容器重启。", "Container restart verified.")
                        }
                    },
                    Err(issue) => issue_message(issue, loc),
                };
                feedback.toast(message);
                // A timeout or failed readback cannot prove that the daemon
                // ignored the request. Keep stale controls inert until re-probed.
                if let Some(callback) = refresh.upgrade().and_then(|slot| slot.borrow().clone()) {
                    callback(RefreshRequest::AfterAction);
                }
            },
        );
    }
}

pub(super) fn wire_container_action_button(
    btn: &gtk4::Button,
    cont: &LiveContainerInfo,
    target: &ContainerTarget,
    action: ContainerAction,
    context: &Rc<RowActions>,
) {
    let ctx = context.clone();
    let loc = ctx.loc;
    let target = target.clone();
    let name = format_container_display_label(cont);
    let scope = local_scope(target.scope(), loc);
    let short_id = format_short_container_id(&cont.id);
    let identity = format!("{scope} · {short_id}\n{name}");
    btn.set_sensitive(ctx.active() && target.permits(action));
    btn.connect_clicked(move |button| {
        if !ctx.active() {
            return;
        }
        let feedback = ctx.coord.feedback();
        let context = ctx.clone();
        let checked = target.clone();
        let execute = move || {
            if feedback.current() {
                context.submit(checked, action);
            }
        };
        let (heading, warning, accept) = match action {
            ContainerAction::Start => (
                tr(loc, "启动容器？", "Start container?"),
                tr(
                    loc,
                    "将按容器的现有配置启动服务。",
                    "The container will start with its existing configuration.",
                ),
                tr(loc, "启动", "Start"),
            ),
            ContainerAction::Stop => (
                tr(loc, "停止容器？", "Stop container?"),
                tr(
                    loc,
                    "运行中的服务将中断，未保存的数据可能丢失。",
                    "Running services will stop. Unsaved data may be lost.",
                ),
                tr(loc, "停止", "Stop"),
            ),
            ContainerAction::Restart => (
                tr(loc, "重启容器？", "Restart container?"),
                tr(
                    loc,
                    "服务将暂时中断，未保存的数据可能丢失。",
                    "Services will be interrupted. Unsaved data may be lost.",
                ),
                tr(loc, "重启", "Restart"),
            ),
        };
        let body = format!("{identity}\n\n{warning}");
        if action == ContainerAction::Start {
            confirm_action(Some(button), heading, &body, accept, execute);
        } else {
            confirm_destructive(Some(button), heading, &body, accept, execute);
        }
    });
}
