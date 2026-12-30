//! Group controls use the same window lease as individual process actions.
//! Freeze the complete displayed selection before any filtering or paging.
//! Only the sys worker can revalidate its members and perform an operation.

use gtk4::{glib::WeakRef, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessGroup, UserSignal, process_tree::GroupSelection};
use std::rc::Rc;

use super::super::task_manager::{
    ProcRefreshWeakSlot, ProcessRowContext,
    action::{self, Action},
};
use super::formatters::{format_group_op_result, group_name, group_scope};
use crate::domains::{DomainCoordinator, process_actions::process_job};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) enum Operation {
    Signal(UserSignal),
    Pin(String, Vec<u32>),
}

impl Operation {
    fn label(&self, loc: UiLocale) -> String {
        match self {
            Self::Signal(UserSignal::Suspend) => tr(loc, "整组暂停", "Pause Group"),
            Self::Signal(UserSignal::Resume) => tr(loc, "整组恢复", "Resume Group"),
            Self::Signal(UserSignal::Terminate) => tr(loc, "结束整组", "End Group"),
            Self::Signal(UserSignal::Kill) => tr(loc, "整组强制终止", "Force Kill Group"),
            Self::Pin(name, _) => {
                return format!("{} ({name})", tr(loc, "整组绑核", "Group CPU affinity"));
            }
        }
        .to_owned()
    }

    fn warning(&self, loc: UiLocale) -> Option<&'static str> {
        Some(match self {
            Self::Signal(UserSignal::Suspend) => tr(
                loc,
                "窗口、声音或桌面可能暂时无响应。稍后可在这里恢复。",
                "Windows, sound or the desktop may freeze. You can resume the group here.",
            ),
            Self::Signal(UserSignal::Terminate) => tr(
                loc,
                "将请求这些进程退出。未保存的数据可能丢失。",
                "These processes will be asked to exit. Unsaved work may be lost.",
            ),
            Self::Signal(UserSignal::Kill) => tr(
                loc,
                "将立即强制终止这些进程。未保存的数据会丢失。",
                "These processes will be forced to quit immediately. Unsaved work will be lost.",
            ),
            Self::Signal(UserSignal::Resume) | Self::Pin(..) => return None,
        })
    }
}

pub(super) struct GroupActions {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    status: WeakRef<gtk4::Label>,
    refresh: ProcRefreshWeakSlot,
    selection: GroupSelection,
    title: String,
    leader: i32,
    loc: UiLocale,
}

impl GroupActions {
    pub(super) fn capture(ctx: &ProcessRowContext<'_>, group: &ProcessGroup) -> Option<Rc<Self>> {
        if ctx.rt.read_only_mode || ctx.rt.gallery {
            return None;
        }
        Some(Rc::new(Self {
            selection: group.control_selection()?,
            title: group_name(group),
            leader: group.leader_pid,
            rt: ctx.rt.clone(),
            coord: ctx.coord.clone(),
            generation: ctx.coord.generation(),
            status: ctx.status_lbl.downgrade(),
            refresh: ctx.refresh_slot.clone(),
            loc: ctx.locale,
        }))
    }

    pub(super) fn scope(&self) -> String {
        group_scope(self.leader, self.selection.count(), self.loc)
    }

    pub(super) fn wire_end(self: &Rc<Self>, ctx: &ProcessRowContext<'_>, button: &gtk4::Button) {
        let group = Rc::clone(self);
        action::bind_row(ctx, button, move |lease| {
            group.request(lease, Operation::Signal(UserSignal::Terminate), None, None);
        });
    }

    pub(super) fn wire_menu(
        self: &Rc<Self>,
        button: &gtk4::Button,
        root: &gtk4::Box,
        host: &gtk4::Box,
        menu: &gtk4::Popover,
        op: Operation,
    ) {
        let group = Rc::clone(self);
        let controls = root.downgrade();
        let host = host.downgrade();
        let menu = menu.downgrade();
        button.connect_clicked(move |button| {
            let Some(lease) =
                Action::acquire(&group.rt, &group.coord, group.generation, button, group.loc)
            else {
                return;
            };
            let (Some(root), Some(host)) = (controls.upgrade(), host.upgrade()) else {
                return;
            };
            root.set_sensitive(false);
            let weak = controls.clone();
            let lease = lease.on_release(move || {
                if let Some(root) = weak.upgrade() {
                    root.set_sensitive(true);
                }
            });
            group.request(lease, op.clone(), Some(menu.clone()), Some(&host));
        });
    }

    fn request(
        self: &Rc<Self>,
        lease: Action,
        op: Operation,
        menu: Option<WeakRef<gtk4::Popover>>,
        inline: Option<&gtk4::Box>,
    ) {
        let label = op.label(self.loc);
        let warning = op.warning(self.loc);
        let group = Rc::clone(self);
        let execute = move |lease| group.dispatch(lease, op, menu);
        if let Some(warning) = warning {
            // Leader PID distinguishes otherwise identical application names.
            let heading = match self.loc {
                UiLocale::ZhCn => format!("{label}「{}」？", self.title),
                UiLocale::EnUs => format!("{label} “{}”?", self.title),
            };
            let body = format!("{warning}\n\n{}", self.scope());
            if let Some(host) = inline {
                lease.confirm_inline(host, &heading, &body, &label, execute);
            } else {
                lease.confirm(&heading, &body, &label, execute);
            }
        } else {
            execute(lease);
        }
    }

    fn dispatch(
        self: &Rc<Self>,
        lease: Action,
        op: Operation,
        menu: Option<WeakRef<gtk4::Popover>>,
    ) {
        let selection = self.selection.clone();
        let label = op.label(self.loc);
        let group = Rc::clone(self);
        self.coord.spawn_scoped(
            &self.rt,
            process_job(self.loc, move || match op {
                Operation::Signal(signal) => selection.signal(signal),
                Operation::Pin(_, cpus) => selection.set_affinity(&cpus),
            }),
            move |result| {
                drop(lease);
                let message = match result {
                    Ok(summary) => {
                        if let Some(popover) = menu.and_then(|weak| weak.upgrade()) {
                            popover.popdown();
                        }
                        format_group_op_result(&label, &summary, group.loc)
                    }
                    // process_job returns localized, bounded text, never the raw OS error.
                    Err(reason) => match group.loc {
                        UiLocale::ZhCn => format!("{label}失败。{reason}"),
                        UiLocale::EnUs => format!("{label} failed. {reason}"),
                    },
                };
                if let Some(status) = group.status.upgrade() {
                    status.set_text(&message);
                }
                group.coord.toast(&message);
                // A rejected selection may also contain exited or replaced members.
                if let Some(callback) = group.refresh.upgrade().and_then(|s| s.borrow().clone()) {
                    callback();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn confirm_pause_and_exit_but_allow_immediate_recovery() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let scope = group_scope(541, 19, loc);
            assert!(scope.contains("541") && scope.contains("19"));
            assert_eq!(validate_single_language_copy(loc, &scope), Ok(()));
            for (operation, review) in [
                (Operation::Signal(UserSignal::Suspend), true),
                (Operation::Signal(UserSignal::Terminate), true),
                (Operation::Signal(UserSignal::Kill), true),
                (Operation::Signal(UserSignal::Resume), false),
                (
                    Operation::Pin(tr(loc, "全部核心", "All Cores").into(), vec![3]),
                    false,
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, &operation.label(loc)),
                    Ok(())
                );
                let warning = operation.warning(loc);
                assert_eq!(warning.is_some(), review);
                if let Some(copy) = warning {
                    assert_eq!(validate_single_language_copy(loc, copy), Ok(()));
                }
            }
        }
    }
}
