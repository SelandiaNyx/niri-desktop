//! Shared application edits and launches. Serialize local writes on the
//! performance worker, compare the exact user-visible setting at commit time,
//! and update both pages even when the originating popover has closed.
//! The worker never sends raw environment variables or command errors to GTK.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::app_preferences::{
    AppPreference as Value, PreferenceError as Error, PreferenceKind as Kind,
    inspect_app_preference, save_app_preference, undo_app_preference,
};
use niridesk_sys::apps_and_store::{
    LaunchAdjustment, LaunchError, LaunchReport, launch_current_desktop_app,
};
use niridesk_sys::{GpuLaunchMode, state_root_dir};

use super::Controls;
use crate::domains::make_pill_button;

pub(super) const KINDS: [Kind; 3] = [Kind::Gpu, Kind::Cpu, Kind::Launch];

pub(super) fn issue(loc: UiLocale, e: &Error) -> &'static str {
    match e {
        Error::Busy => tr(
            loc,
            "正在保存其他设置，请稍后重试。",
            "Another setting is being saved. Try again shortly.",
        ),
        Error::Conflict => tr(
            loc,
            "此项设置已变化，已保留外部修改。请核对后再试。",
            "This setting changed elsewhere. Check the current value and try again.",
        ),
        Error::Invalid => tr(
            loc,
            "应用标识或设置值无效。",
            "Invalid application ID or setting.",
        ),
        Error::Malformed => tr(
            loc,
            "无法安全读取这项设置，原文件已保留。",
            "Cannot read this setting safely. The original file was preserved.",
        ),
        Error::TooLarge => tr(
            loc,
            "设置文件已达到容量限制。",
            "The preference file has reached its size limit.",
        ),
        Error::Storage => tr(
            loc,
            "无法安全访问设置或备份，请检查存储空间和权限。",
            "Cannot safely access settings or backups. Check storage and permissions.",
        ),
        Error::NoUndo => tr(
            loc,
            "未找到这项设置的备份。",
            "There is no backup for this setting.",
        ),
    }
}

impl Controls {
    /// Lazy and local. Only an opened inspector needs exact undo availability.
    pub(crate) fn refresh(&self) {
        let Some(ticket) = self.record.reading() else {
            return;
        };
        let record = self.record.clone();
        let id = self.app.desktop_id.clone();
        self.rt.spawn_on_main(
            async move {
                tokio::task::spawn_blocking(move || {
                    let state = state_root_dir();
                    KINDS.map(|k| (k, inspect_app_preference(&state, &id, k)))
                })
                .await
                .unwrap_or_else(|_| KINDS.map(|k| (k, Err(Error::Storage))))
            },
            move |result| record.apply_read(ticket, result),
        );
    }

    pub(crate) fn save(&self, desired: Value) {
        self.save_then(desired, || {});
    }

    pub(crate) fn save_then(&self, desired: Value, done: impl FnOnce() + 'static) {
        let expected = self.record.current(desired.kind());
        self.edit(expected, Some(desired), done);
    }

    pub(super) fn restore(&self, kind: Kind) {
        self.edit(self.record.current(kind), None, || {});
    }

    pub(crate) fn edit(
        &self,
        expected: Value,
        desired: Option<Value>,
        done: impl FnOnce() + 'static,
    ) {
        if !self.writable() {
            return;
        }
        let Some(lease) = self.record.begin() else {
            return;
        };
        let kind = expected.kind();
        let restore = desired.is_none();
        let lock = self.rt.perf_write_lock.clone();
        let id = self.app.desktop_id.clone();
        let feedback = self.feedback.clone();
        let loc = self.loc;
        // Retain the application for the duration of the file transaction.
        // Rebuilding a page only invalidates the old widget's feedback.
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        self.rt.spawn_on_main(
            async move {
                let _guard = lock.lock().await;
                tokio::task::spawn_blocking(move || {
                    let state = state_root_dir();
                    let result = if let Some(desired) = desired {
                        save_app_preference(&state, &id, Some(&expected), &desired)
                    } else {
                        undo_app_preference(&state, &id, &expected)
                    };
                    // A writer outside Studio may have won. Reread even if the UI
                    // still has the old value so a retry cannot overwrite it blindly.
                    match result {
                        Ok(committed) => (Ok(committed), None),
                        Err(reason) => (inspect_app_preference(&state, &id, kind), Some(reason)),
                    }
                })
                .await
                .unwrap_or((Err(Error::Storage), Some(Error::Storage)))
            },
            move |(state, error)| {
                let _hold = hold;
                let changed = state.as_ref().is_ok_and(|s| s.changed);
                lease.complete(kind, state);
                if !feedback.current() {
                    return;
                }
                if let Some(reason) = error {
                    feedback.toast(issue(loc, &reason));
                    return;
                }
                done();
                if changed {
                    feedback.toast(if restore {
                        tr(
                            loc,
                            "已恢复这项设置，下次启动时生效。",
                            "Setting restored for the next launch.",
                        )
                    } else {
                        tr(
                            loc,
                            "已保存，下次启动时生效。",
                            "Saved for the next launch.",
                        )
                    });
                }
            },
        );
    }

    pub(crate) fn launch_button(self: &Rc<Self>) -> gtk4::Button {
        let loc = self.loc;
        let button = make_pill_button(tr(loc, "启动", "Launch"), false);
        self.enable_when_idle(&button);
        // Android launch may wake a frozen session. Both entry points must
        // review the same package and state before dispatching the command.
        if crate::domains::packages_security::wire_waydroid_launch(&button, self) {
            return button;
        }
        self.describe(
            &button,
            if self.rt.read_only_mode {
                tr(loc, "只读预览模式", "Read-only preview")
            } else {
                tr(
                    loc,
                    "使用已保存的显卡、核心和启动配方",
                    "Use saved GPU, CPU and launch settings",
                )
            },
        );
        let this = self.clone();
        button.connect_clicked(move |_| {
            if !this.writable() {
                return;
            }
            let Some(lease) = this.record.begin() else {
                return;
            };
            let app = this.app.clone();
            let feedback = this.feedback.clone();
            let hold = gtk4::gio::Application::default().map(|app| app.hold());
            this.rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        launch_current_desktop_app(&app, GpuLaunchMode::Auto)
                    })
                    .await
                    .unwrap_or(Err(LaunchError::Unavailable))
                },
                move |result| {
                    let _hold = hold;
                    drop(lease);
                    feedback.toast(&launch_message(loc, result));
                },
            );
        });
        button
    }
}

fn launch_message(loc: UiLocale, result: Result<LaunchReport, LaunchError>) -> String {
    let report = match result {
        Err(LaunchError::EntryChanged) => {
            return tr(
                loc,
                "应用入口已变化，请刷新应用列表。",
                "The application entry changed. Refresh the list.",
            )
            .into();
        }
        Err(LaunchError::Unavailable) => {
            return tr(
                loc,
                "启动失败，请检查应用是否仍可用。",
                "Launch failed. Check that the application is still available.",
            )
            .into();
        }
        Ok(report) if report.adjustments.is_empty() => {
            return tr(loc, "已发送启动请求。", "Launch requested.").into();
        }
        Ok(report) => report,
    };
    let skipped = report
        .adjustments
        .into_iter()
        .map(|fallback| match fallback {
            LaunchAdjustment::Cpu => tr(loc, "核心绑定", "CPU affinity"),
            LaunchAdjustment::Gpu => tr(loc, "显卡选择", "GPU selection"),
            LaunchAdjustment::GameMode => "GameMode",
            LaunchAdjustment::MangoHud => "MangoHud",
            LaunchAdjustment::Recipe => tr(loc, "部分启动设置", "some launch settings"),
        })
        .collect::<Vec<_>>()
        .join(tr(loc, "、", ", "));
    match loc {
        UiLocale::ZhCn => format!("已请求启动，未应用{skipped}。"),
        UiLocale::EnUs => format!("Launch requested without {skipped}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_adjustments_are_visible_without_echoing_commands_or_env() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let msg = launch_message(
                loc,
                Ok(LaunchReport {
                    pid: 1707,
                    adjustments: vec![
                        LaunchAdjustment::Cpu,
                        LaunchAdjustment::Gpu,
                        LaunchAdjustment::GameMode,
                        LaunchAdjustment::MangoHud,
                        LaunchAdjustment::Recipe,
                    ],
                }),
            );
            assert!(msg.contains("MangoHud") && msg.contains("GameMode"));
            assert!(!msg.contains("1707"));
            assert!(msg.contains(tr(loc, "核心绑定", "CPU affinity")));
        }
    }
}
