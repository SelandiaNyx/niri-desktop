//! Confirm and commit the exact immutable diff prepared by the backend.
//! Explicit cancellation, unmapping and stale generations cannot authorize
//! work. After writing, both policy panels are read back independently.

use super::{Editor, ModulePolicy, copy};
use crate::domains::{config_write_cancelled, config_write_error_text};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ModuleError, ModuleReview};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) enum Change {
    Edit {
        name: String,
        add: bool,
        typed: bool,
    },
    Undo,
}

impl Editor {
    pub(super) fn prepare(self: &Rc<Self>, policy: ModulePolicy, change: Change) {
        if self.busy.get() || self.runtime.read_only_mode || !self.ui.refresh_btn.is_mapped() {
            return;
        }
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let epoch = self.begin();
        self.message(
            tr(self.loc, "正在检查启动规则…", "Checking boot rules…"),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    let review = match &change {
                        Change::Undo => snapshot.review_undo(policy),
                        Change::Edit { name, add, .. } => snapshot.review(policy, name, *add),
                    };
                    review.map(|review| (change, review))
                })
                .await
                .unwrap_or(Err(ModuleError::Unreadable))
            },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                match result {
                    Ok((change, review)) => state.confirm(change, review, epoch),
                    Err(e) => {
                        state.finish();
                        state.message(copy::error_text(state.loc, e), true);
                    }
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, change: Change, review: ModuleReview, epoch: u64) {
        if !self.ui.refresh_btn.is_mapped() {
            self.finish();
            self.message(copy::protected_module_hint_msg(self.loc), false);
            return;
        }
        let loc = self.loc;
        let policy = review.policy();
        let title = match (policy, review.is_undo()) {
            (ModulePolicy::Load, false) => tr(loc, "更改开机加载项？", "Change boot loading?"),
            (ModulePolicy::Blacklist, false) => tr(
                loc,
                "更改自动加载限制？",
                "Change automatic loading limits?",
            ),
            (ModulePolicy::Load, true) => {
                tr(loc, "撤销开机加载变更？", "Undo boot loading changes?")
            }
            (ModulePolicy::Blacklist, true) => {
                tr(loc, "撤销黑名单变更？", "Undo blacklist changes?")
            }
        };
        let body = match &change {
            Change::Edit {
                name, add: true, ..
            } => match policy {
                ModulePolicy::Load => copy::format_autoload_confirm_body(name, loc),
                ModulePolicy::Blacklist => copy::format_blacklist_confirm_body(name, loc),
            },
            _ if review.removes_file() => format!(
                "{}\n{}",
                tr(
                    loc,
                    "将移除首次保存时新建的文件。当前已加载的模块保持不变。",
                    "This removes the file created by the first save. Loaded modules are unaffected."
                ),
                policy.path()
            ),
            _ => format!(
                "{}\n{}",
                tr(
                    loc,
                    "仅按预览修改启动配置。当前已加载的模块保持不变。",
                    "Only the previewed boot settings will change. Loaded modules are unaffected."
                ),
                policy.path()
            ),
        };
        let extra = diff_view(loc, review.diff());
        let dialog = libadwaita::AlertDialog::builder()
            .heading(title)
            .body(body)
            .extra_child(&extra)
            .build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "confirm",
            if review.is_undo() {
                tr(loc, "授权撤销", "Authorize undo")
            } else {
                tr(loc, "授权保存", "Authorize save")
            },
        );
        dialog.set_response_appearance(
            "confirm",
            if policy == ModulePolicy::Blacklist {
                libadwaita::ResponseAppearance::Destructive
            } else {
                libadwaita::ResponseAppearance::Suggested
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        let pending = RefCell::new(Some((change, review)));
        dialog.connect_response(None, move |_, response| {
            let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                return;
            };
            let Some((change, review)) = pending.take() else {
                return;
            };
            if response == "confirm"
                && !state.runtime.read_only_mode
                && state.coord.generation() == generation
                && state.ui.refresh_btn.is_mapped()
            {
                state.commit(change, review);
            } else {
                state.finish();
                state.message(copy::protected_module_hint_msg(loc), false);
            }
        });
        dialog.present(Some(&self.ui.refresh_btn));
    }

    fn commit(self: &Rc<Self>, change: Change, review: ModuleReview) {
        let loc = self.loc;
        let policy = review.policy();
        let epoch = self.begin();
        let weak = Rc::downgrade(self);
        self.message(
            tr(
                loc,
                "等待管理员授权并核对文件…",
                "Waiting for authorization and verifying the file…",
            ),
            false,
        );
        self.coord
            .spawn_scoped(&self.runtime, review.apply(), move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                state.finish();
                let note = match result {
                    Ok(()) => {
                        if let Change::Edit {
                            name, typed: true, ..
                        } = &change
                        {
                            let entry = &state.ui.panel(policy).entry;
                            if entry.text().trim_matches([' ', '\t']) == name {
                                entry.set_text("");
                            }
                        }
                        state.hooks.trigger_refresh_editor_catalog();
                        state.hooks.trigger_refresh_backup_archive();
                        let message = if matches!(change, Change::Undo) {
                            tr(
                                loc,
                                "已撤销并核对启动配置。当前模块未变。",
                                "Undo verified. Running modules were left unchanged.",
                            )
                        } else {
                            tr(
                                loc,
                                "已保存并核对启动配置。当前模块未变。",
                                "Boot settings verified. Running modules were left unchanged.",
                            )
                        };
                        state.coord.toast(message);
                        (message, false)
                    }
                    Err(error) => {
                        let message = config_write_error_text(loc, &error);
                        if config_write_cancelled(&error) {
                            state.message(message, true);
                            return;
                        }
                        if crate::domains::config_write_error::outcome_uncertain(&error) {
                            state.hooks.trigger_refresh_editor_catalog();
                        }
                        (message, true)
                    }
                };
                state.refresh(Some(note));
            });
    }
}

pub(super) fn diff_view(loc: UiLocale, text: &str) -> gtk4::ScrolledWindow {
    let view = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::Char)
        .build();
    view.set_css_classes(&["nd-inset", "nd-user-content"]);
    view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "启动规则差异",
        "Boot settings diff",
    ))]);
    view.buffer().set_text(text);
    gtk4::ScrolledWindow::builder()
        .min_content_height(128)
        .max_content_height(290)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&view)
        .build()
}
