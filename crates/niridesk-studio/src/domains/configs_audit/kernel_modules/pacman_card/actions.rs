//! Background reads and preflight are independent of Polkit. The only write
//! consumes the exact review held when the mapped confirmation was accepted.
//! Generic errors are translated locally and never copied from helper output.

use super::{Issue, Review, View, Workspace};
use crate::domains::{config_write_error_text, confirm_destructive};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::SystemOpsError;
use std::{io::ErrorKind, rc::Rc, time::Duration};

impl View {
    fn begin(&self, text: &str) -> Option<u64> {
        let id = self.gate.start()?;
        self.tell(text);
        self.refresh();
        Some(id)
    }

    pub(super) fn request_reload(self: &Rc<Self>, button: &gtk4::Button) {
        if !self.gate.idle() || self.review.borrow().is_some() {
            return;
        }
        if !self.dirty() {
            self.load();
            return;
        }
        let token = self.gate.revoke();
        let weak = Rc::downgrade(self);
        let label = tr(self.loc, "放弃草稿并重新读取", "Discard draft and reload");
        confirm_destructive(
            Some(button),
            label,
            tr(
                self.loc,
                "尚未保存的下载与输出设置将被丢弃。",
                "Your unsaved download and output settings will be discarded.",
            ),
            label,
            move || {
                if let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.gate.allowed(token) && v.ui.form.is_mapped())
                {
                    view.load()
                }
            },
        );
    }

    pub(super) fn load(self: &Rc<Self>) {
        let loc = self.loc;
        let Some(id) = self.begin(tr(
            loc,
            "正在读取软件包管理配置…",
            "Reading package settings…",
        )) else {
            return;
        };
        self.baseline.replace(None);
        self.clear_panel();
        self.ui.source.set_visible(false);
        self.ui.preview.set_visible(false);
        self.ui.lines.set_text("");
        self.refresh();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(Workspace::open),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(Err(Issue::UnsafeFile))
            },
            move |result| {
                if let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) {
                    view.present(result)
                }
            },
        );
    }

    pub(super) fn prepare(self: &Rc<Self>, undo: bool) {
        if !self.can_edit() {
            return;
        }
        let Some(ws) = self.baseline.borrow().clone() else {
            return;
        };
        let Some(desired) = self.values() else { return };
        // Undo discards no draft. The draft must be reset explicitly first.
        if (undo && (!ws.can_undo() || self.dirty())) || (!undo && !self.dirty()) {
            return;
        }
        let loc = self.loc;
        let Some(id) = self.begin(tr(
            loc,
            "正在核对当前文件与更改…",
            "Checking the current files and changes…",
        )) else {
            return;
        };
        let token = self.gate.revoke();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                if undo {
                    ws.review_undo().await
                } else {
                    ws.review(desired).await
                }
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                if !view.gate.allowed(token) {
                    view.tell("");
                    view.refresh();
                    return;
                }
                match result {
                    Ok(review) => view.show_review(review),
                    Err(e) => view.failure(&e),
                }
            },
        );
    }

    fn may_confirm(&self) -> bool {
        !self.rt.read_only_mode
            && self.gate.idle()
            && self.ui.panel.is_mapped()
            && self.review.borrow().is_some()
    }

    pub(super) fn confirm(self: &Rc<Self>, button: &gtk4::Button) {
        if !self.may_confirm() {
            return;
        }
        let Some(exact) = self.review.borrow().clone() else {
            return;
        };
        let loc = self.loc;
        let title = if exact.is_undo() {
            tr(loc, "撤销上次更改", "Undo last change")
        } else {
            tr(loc, "保存软件包设置", "Save package settings")
        };
        let token = self.gate.revoke();
        let weak = Rc::downgrade(self);
        confirm_destructive(
            Some(button),
            title,
            tr(
                loc,
                "需要管理员授权。仅当配置与引用的镜像列表仍与审阅时一致，才会替换已核对的设置。软件源、签名和钩子保持不变。",
                "Administrator approval is required. The configuration and any referenced mirror list must still match the review. Repositories, signatures and hooks are left unchanged.",
            ),
            title,
            move || {
                if let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.gate.allowed(token) && v.may_confirm())
                {
                    view.submit(exact)
                }
            },
        );
    }

    fn submit(self: &Rc<Self>, review: Review) {
        let loc = self.loc;
        let undo = review.is_undo();
        self.clear_panel();
        let Some(id) = self.begin(tr(
            loc,
            "正在等待授权并核对写入结果…",
            "Waiting for authorization and verifying the result…",
        )) else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, review.apply(), move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                match result {
                    Ok(ws) => {
                        view.present(Ok(ws));
                        view.tell(if undo {
                            tr(
                                loc,
                                "已撤销并核对原设置。",
                                "Original settings restored and verified.",
                            )
                        } else {
                            tr(loc, "已保存并核对设置。", "Settings saved and verified.")
                        });
                        // Updating the active editor directly could discard an
                        // independent draft. Refresh only its catalog and history.
                        view.hooks.trigger_refresh_editor_catalog();
                        view.hooks.trigger_refresh_backup_archive();
                    }
                    Err(e) => view.failure(&e),
                }
            });
    }

    pub(super) fn failure(&self, error: &SystemOpsError) {
        // A conflict or an uncertain result invalidates the last baseline.
        // There is no automatic retry. Explicit cancellations keep the draft.
        if matches!(error, SystemOpsError::CommandFailed(_))
            || matches!(error,SystemOpsError::Io(e)if matches!(e.kind(),ErrorKind::AlreadyExists|ErrorKind::TimedOut))
        {
            self.present(Err(Issue::UnsafeFile))
        } else {
            self.clear_panel();
            self.refresh();
        }
        self.tell(config_write_error_text(self.loc, error));
    }
}
