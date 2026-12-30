//! Launch requires an explicit confirmation of the exact Android package
//! and any session start/thaw. A launcher PID is submission only. Refreshes
//! invalidate pending dialogs but never cancel an already accepted request.

use super::super::helpers::sanitize_single_line;
use super::{Mode, Pane};
use crate::domains::{app_controls::Controls, confirm_action};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppEntry, WaydroidAppInfo, WaydroidLaunch, WaydroidLaunchError, WaydroidSessionStatus,
    launch_waydroid_app, probe_waydroid_session_status,
};
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub(super) fn consequence(mode: Mode, loc: UiLocale) -> Option<&'static str> {
    Some(match mode {
        Mode::Idle => tr(
            loc,
            "将为当前用户开启安卓会话并请求启动此应用。关闭应用后会话可能继续运行。",
            "This will start an Android session for your account and request the app. The session may continue after the app closes.",
        ),
        Mode::Frozen => tr(
            loc,
            "将解冻当前安卓会话并请求启动此应用，其他安卓应用也会恢复运行。",
            "This will thaw your Android session and request the app. Other Android apps will resume too.",
        ),
        Mode::Running => tr(
            loc,
            "将通过当前用户的安卓会话请求启动此应用。会话变化时将取消操作。",
            "This will request the app in your Android session. If the session changes, the request will be canceled.",
        ),
        _ => return None,
    })
}

pub(super) fn launch_scope(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "显卡和核心设置仅应用于启动器，跳过游戏包装程序与自定义环境。安卓应用的核心分配可在容器页单独调整。",
        "GPU and CPU settings apply to the launcher only. Game wrappers and custom environment settings are skipped. You can adjust Android app CPU affinity on the Containers page.",
    )
}

fn issue(error: WaydroidLaunchError, loc: UiLocale) -> &'static str {
    match error {
        WaydroidLaunchError::Changed => tr(
            loc,
            "启动器或安卓会话已经变化，请刷新后重新选择。",
            "The launcher or Android session changed. Refresh and choose again.",
        ),
        WaydroidLaunchError::OtherSession => tr(
            loc,
            "安卓属于另一会话，已取消启动。",
            "Android belongs to another session. Launch canceled.",
        ),
        WaydroidLaunchError::Unavailable => tr(
            loc,
            "当前无法核实安卓会话。",
            "The Android session could not be verified.",
        ),
        WaydroidLaunchError::Failed => tr(
            loc,
            "无法提交安卓启动请求。",
            "Could not submit the Android launch request.",
        ),
    }
}

/// Route both the dedicated card and the shared application panel through
/// this entrypoint. A misleading ID or direct nonstandard Waydroid invocation
/// must not bypass a failed review and fall back to ordinary desktop launch.
pub(in crate::domains) fn wire_waydroid_launch(
    button: &gtk4::Button,
    controls: &Rc<Controls>,
) -> bool {
    if !WaydroidLaunch::requires_review(&controls.app) {
        return false;
    }
    wire(button, controls.clone(), None);
    true
}

impl Pane {
    pub(super) fn wire_launch(self: &Rc<Self>, button: &gtk4::Button, entry: &DesktopAppEntry) {
        let controls = Controls::new(entry, &self.rt, &self.coord, self.loc);
        controls.enable_when_idle(button);
        wire(
            button,
            controls,
            Some((Rc::downgrade(self), self.revision.get())),
        );
    }
}

type Origin = Option<(Weak<Pane>, u64)>;

fn current(origin: &Origin, controls: &Controls) -> bool {
    !controls.rt.read_only_mode
        && controls.feedback.current()
        && origin.as_ref().is_none_or(|(weak, revision)| {
            weak.upgrade().is_some_and(|pane| {
                pane.revision.get() == *revision
                    && !pane.launching.get()
                    && pane
                        .search
                        .upgrade()
                        .is_some_and(|entry| entry.is_mapped() && pane.rows.matches(&entry))
            })
        })
}

fn wire(button: &gtk4::Button, controls: Rc<Controls>, origin: Origin) {
    let loc = controls.loc;
    controls.describe(
        button,
        if controls.rt.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            tr(
                loc,
                "先核实当前会话，确认后可启动或唤醒安卓。",
                "Review the current session before starting or waking Android.",
            )
        },
    );
    // Mapping the same tile again does not revive a lease that was
    // started before the user left the view. No accepted work is cancelled.
    let lifetime = Rc::new(Cell::new(0u64));
    let epoch = lifetime.clone();
    button.connect_unmap(move |_| epoch.set(epoch.get().wrapping_add(1)));
    button.connect_clicked(move |button| {
        if !button.is_mapped() || !button.is_sensitive() || !current(&origin, &controls) {
            return;
        }
        // The record serializes the library, performance panel and Android
        // grid. Canceling the dialog drops the lease without any command.
        let Some(lease) = controls.record.begin() else {
            return;
        };
        let review = Review {
            opened: lifetime.get(),
            lifetime: lifetime.clone(),
            anchor: button.downgrade(),
            controls: controls.clone(),
            origin: origin.clone(),
        };
        controls
            .rt
            .spawn_on_main(probe_waydroid_session_status(), move |status| {
                review.present(status, move || drop(lease));
            });
    });
}

struct Review {
    lifetime: Rc<Cell<u64>>,
    opened: u64,
    anchor: glib::WeakRef<gtk4::Button>,
    controls: Rc<Controls>,
    origin: Origin,
}

impl Review {
    /// Check both before showing and after accepting the dialog. An old
    /// anchor might still exist in a detached page after a catalog refresh.
    fn button(&self) -> Option<gtk4::Button> {
        if self.lifetime.get() != self.opened {
            return None;
        }
        self.anchor
            .upgrade()
            .filter(|button| button.is_mapped() && current(&self.origin, &self.controls))
    }

    fn present(self, status: WaydroidSessionStatus, release: impl FnOnce() + 'static) {
        let Some(button) = self.button() else {
            return;
        };
        let ctx = &self.controls;
        let loc = ctx.loc;
        let selection = match status.review(&ctx.app) {
            Ok(selection) => selection,
            Err(error) => {
                ctx.feedback.toast(issue(error, loc));
                return;
            }
        };
        let Some(warning) = consequence(selection.mode(), loc) else {
            return;
        };
        let name = sanitize_single_line(ctx.app.localized_name(loc.as_code()), 128);
        let identity = WaydroidAppInfo::from_desktop(&ctx.app, loc.as_code())
            .map_or_else(|| "Waydroid".to_string(), |app| app.package_name);
        let body = format!("{name}\n{identity}\n\n{warning}\n\n{}", launch_scope(loc));
        confirm_action(
            Some(&button),
            tr(loc, "启动安卓应用？", "Launch Android app?"),
            &body,
            tr(loc, "启动", "Launch"),
            move || self.submit(selection, release),
        );
    }

    fn submit(self, selection: WaydroidLaunch, release: impl FnOnce() + 'static) {
        let loc = self.controls.loc;
        let feedback = self.controls.feedback.clone();
        if self.button().is_none() {
            feedback.toast(issue(WaydroidLaunchError::Changed, loc));
            return;
        }
        if let Some((weak, _)) = &self.origin
            && let Some(pane) = weak.upgrade()
        {
            pane.launching.set(true);
            if let Some(grid) = pane.grid.upgrade() {
                grid.set_sensitive(false);
            }
        }
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        self.controls
            .rt
            .spawn_on_main(launch_waydroid_app(selection), move |result| {
                let _hold = hold;
                release();
                feedback.toast(match result {
                    Ok(report) if report.adjustments.is_empty() => tr(
                        loc,
                        "已提交安卓应用启动请求。",
                        "Android app launch requested.",
                    ),
                    Ok(_) => tr(
                        loc,
                        "已提交启动请求，部分启动设置不可用。",
                        "Launch requested. Some launcher settings were unavailable.",
                    ),
                    Err(error) => issue(error, loc),
                });
                if let Some((weak, _)) = self.origin
                    && let Some(pane) = weak.upgrade()
                {
                    pane.launching.set(false);
                    if feedback.current() {
                        pane.refresh(super::RefreshRequest::Synchronize);
                    }
                }
            });
    }
}
