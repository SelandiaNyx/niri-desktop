//! Confirm the exact current and proposed host zone. Undo is a separately
//! authorized reverse request. Detached cards and stale confirmations are
//! never allowed to initiate a system change.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::TimezoneError;
use std::rc::Rc;

use super::super::sanitize::{
    format_sys_tz_error_msg, format_sys_tz_updated_msg, safe_localized_timezone_label,
};
use super::Controller;
use crate::domains::confirm_action;

fn reason(loc: UiLocale, error: TimezoneError) -> &'static str {
    use TimezoneError::*;
    match error {
        Busy => tr(
            loc,
            "已有变更正在等待确认，请稍后刷新。",
            "A change is already pending. Refresh after it finishes.",
        ),
        Invalid => tr(
            loc,
            "目标或原时区不可用，请刷新列表。",
            "The selected or previous zone is unavailable. Refresh the list.",
        ),
        Protected => tr(
            loc,
            "已保护自定义时区文件。",
            "The custom time zone file was preserved.",
        ),
        Conflict => tr(
            loc,
            "时区已在其他位置更改，请重新核对。",
            "The time zone changed elsewhere. Review it again.",
        ),
        Cancelled => tr(loc, "已取消授权。", "Authorization was canceled."),
        Unauthorized => tr(loc, "未获得授权。", "Authorization was not granted."),
        AuthenticationFailed => tr(loc, "身份验证失败。", "Authentication failed."),
        Unavailable => tr(
            loc,
            "系统时间服务不可用。",
            "The system time service is unavailable.",
        ),
        Failed => tr(
            loc,
            "系统时间服务未能完成变更。",
            "The system time service could not complete the change.",
        ),
        Timeout => tr(
            loc,
            "服务响应超时。请先核对当前时区，避免重复提交。",
            "The service timed out. Check the current zone before retrying.",
        ),
        Unconfirmed => tr(
            loc,
            "服务回执与实际状态不一致。请核对当前时区。",
            "The reply and actual state differ. Check the current time zone.",
        ),
    }
}

impl Controller {
    pub(super) fn wire_system(self: &Rc<Self>) {
        for &(name, ref weak) in self.sys.sys_pill_buttons.iter() {
            if let Some(button) = weak.upgrade() {
                let controller = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(view) = controller.upgrade() {
                        view.select_system(name.into());
                    }
                });
            }
        }
        let weak = Rc::downgrade(self);
        self.sys
            .sys_dropdown
            .connect_selected_notify(move |dropdown| {
                let Some(view) = weak.upgrade() else { return };
                if view.state.updating_ui.get() {
                    return;
                }
                let selected = view
                    .zones
                    .borrow()
                    .get(dropdown.selected() as usize)
                    .cloned();
                if let Some(name) = selected {
                    view.select_system(name);
                }
            });
        for (button, undo) in [(&self.sys.apply_sys_btn, false), (&self.sys.undo, true)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade() {
                    view.confirm_system(button, undo);
                }
            });
        }
    }

    fn select_system(&self, name: String) {
        if self.busy.get() || self.rt.read_only_mode || !self.zones.borrow().contains(&name) {
            return;
        }
        self.state.selected_sys_tz.replace(name);
        self.render();
    }

    fn confirm_system(self: &Rc<Self>, button: &gtk4::Button, undo: bool) {
        if self.busy.get() || self.rt.read_only_mode || !button.is_mapped() {
            return;
        }
        let Some(current) = self.host.borrow().clone().filter(|zone| zone.can_change()) else {
            return;
        };
        let Some(name) = current.name() else {
            return;
        };
        let target = if undo {
            let Some((_, old)) = self
                .rt
                .timezone_undo
                .borrow()
                .clone()
                .filter(|(expected, _)| *expected == current)
            else {
                return;
            };
            old
        } else {
            self.state.selected_sys_tz.borrow().clone()
        };
        if name == target || (!undo && !self.zones.borrow().contains(&target)) {
            return;
        }
        let loc = self.state.loc;
        let from = safe_localized_timezone_label(name, loc);
        let to = safe_localized_timezone_label(&target, loc);
        let explanation = tr(
            loc,
            "所有用户、应用和定时任务都可能受影响。独立时钟保持不变。恢复原时区也需要授权。",
            "This can affect all users, applications and scheduled tasks. Independent clocks stay unchanged. Restoring the previous zone also requires authorization.",
        );
        let body = format!("{from} → {to}\n\n{explanation}");
        let title = if undo {
            tr(loc, "恢复系统时区", "Restore system time zone")
        } else {
            tr(loc, "更改系统时区", "Change system time zone")
        };
        let weak = Rc::downgrade(self);
        let anchor = button.downgrade();
        let ticket = self.revision.get();
        confirm_action(
            Some(button),
            title,
            &body,
            tr(loc, "授权并应用", "Authorize and apply"),
            move || {
                let Some(view) = weak.upgrade() else { return };
                if view.busy.get()
                    || view.revision.get() != ticket
                    || !anchor.upgrade().is_some_and(|button| button.is_mapped())
                    || (!undo && target != *view.state.selected_sys_tz.borrow())
                {
                    return;
                }
                let revision = view.begin();
                view.message(
                    tr(
                        loc,
                        "正在等待授权并核对系统时区…",
                        "Waiting for authorization and checking the system time zone…",
                    ),
                    false,
                );
                view.rt
                    .change_system_timezone(current, target, undo, move |result| {
                        let Some(view) = weak.upgrade().filter(|v| v.revision.get() == revision)
                        else {
                            return;
                        };
                        let feedback = match result {
                            Ok((saved, online)) => {
                                let name = saved.name().unwrap_or_default();
                                let mut message = format_sys_tz_updated_msg(name, loc);
                                if !online {
                                    message.push_str(tr(
                                        loc,
                                        " 桌面时钟尚未同步。",
                                        " The desktop clock has not refreshed yet.",
                                    ));
                                }
                                (message, false)
                            }
                            Err(error) => (format_sys_tz_error_msg(reason(loc, error), loc), true),
                        };
                        view.load(Some(feedback));
                    });
            },
        );
    }
}
