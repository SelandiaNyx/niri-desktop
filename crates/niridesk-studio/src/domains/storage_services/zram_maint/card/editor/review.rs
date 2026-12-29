//! Off-thread diff and immutable confirmation for ZRAM saves and undo.
//! Closing a modal is always cancellation. No request is submitted after
//! the page is hidden, the editor is replaced or the snapshot is obsolete.

use crate::domains::{config_write_cancelled, config_write_error_text};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ZRAM_GENERATOR_DROPIN_PATH, ZramError, ZramReview};
use std::cell::RefCell;
use std::rc::Rc;

use super::Editor;

impl Editor {
    pub(super) fn review(self: &Rc<Self>, undo: bool) {
        if !self.editable() {
            return;
        }
        let Some(config) = self.document.borrow().clone() else {
            return;
        };
        let (size, algorithm) = {
            let draft = self.draft.borrow();
            if undo && (draft.dirty() || !config.can_undo()) {
                return;
            }
            if !undo && (!draft.dirty() || !draft.valid()) {
                return;
            }
            (draft.size.clone(), draft.algorithm.clone())
        };
        let epoch = self.begin();
        self.message(tr(self.loc, "正在检查修改…", "Checking changes…"), false);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    if undo {
                        config.review_undo()
                    } else {
                        config.review(size.as_deref(), algorithm.as_deref())
                    }
                })
                .await
                .unwrap_or(Err(ZramError::Unreadable))
            },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                match result {
                    Ok(review) => state.confirm(review, epoch),
                    Err(error) => {
                        state.busy.set(false);
                        state.sync(false);
                        state.message(error_text(state.loc, error), true);
                    }
                }
            },
        );
    }

    fn cancel(&self) {
        self.busy.set(false);
        self.sync(false);
        self.explain();
    }

    fn confirm(self: &Rc<Self>, review: ZramReview, epoch: u64) {
        let Some(anchor) = self.save.upgrade().filter(|b| b.is_mapped()) else {
            self.cancel();
            return;
        };
        let loc = self.loc;
        let heading = if review.removes_file() {
            tr(
                loc,
                "撤销首次保存并移除专用配置？",
                "Remove the file created by the first save?",
            )
        } else if review.is_undo() {
            tr(
                loc,
                "恢复上次保存前的配置？",
                "Restore the previous settings?",
            )
        } else {
            tr(loc, "保存启动配置？", "Save boot settings?")
        };
        let extra = diff_view(loc, review.diff());
        let dialog=libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(tr(loc,"当前交换区将继续运行。下次启动时，系统会按届时安装的生成器和配置加载设置。","Active swap will stay in use. The generator and system settings at the next boot determine what takes effect."))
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
            if review.removes_file() {
                libadwaita::ResponseAppearance::Destructive
            } else {
                libadwaita::ResponseAppearance::Suggested
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        let slot = RefCell::new(Some(review));
        dialog.connect_response(None, move |_, response| {
            let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                return;
            };
            let Some(review) = slot.take() else { return };
            if response == "confirm"
                && state.coord.generation() == generation
                && !state.runtime.read_only_mode
                && state.save.upgrade().is_some_and(|b| b.is_mapped())
            {
                state.commit(review);
            } else {
                state.cancel();
            }
        });
        dialog.present(Some(&anchor));
    }

    fn commit(self: &Rc<Self>, review: ZramReview) {
        let epoch = self.begin();
        self.message(
            tr(
                self.loc,
                "等待管理员授权并核对文件…",
                "Waiting for authorization and verifying the file…",
            ),
            false,
        );
        let undo = review.is_undo();
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.runtime, review.apply(), move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                match result {
                    Ok(snapshot) => {
                        state.loaded(Ok(snapshot));
                        let msg = if undo {
                            tr(
                                state.loc,
                                "已撤销并核对文件。当前交换区未变。",
                                "Undo verified. Active swap is unchanged.",
                            )
                        } else {
                            tr(
                                state.loc,
                                "已保存并核对文件。下次启动时加载，当前交换区未变。",
                                "Saved and verified for the next boot. Active swap is unchanged.",
                            )
                        };
                        state.message(msg, false);
                    }
                    Err(error) => {
                        if !config_write_cancelled(&error) {
                            // The snapshot may be stale. Keep the user's
                            // choices visible but require reset and reload
                            // before another write.
                            state.document.replace(None);
                            if let Some(saved) = state.saved.upgrade() {
                                saved.set_text("");
                            }
                        }
                        state.cancel();
                        state.message(config_write_error_text(state.loc, &error), true);
                    }
                }
            });
    }
}

pub(super) fn diff_view(loc: UiLocale, diff: &str) -> gtk4::Box {
    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let path = gtk4::Label::builder()
        .label(ZRAM_GENERATOR_DROPIN_PATH)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::Char)
        .max_width_chars(42)
        .selectable(true)
        .build();
    path.set_css_classes(&["nd-caption", "nd-user-content"]);
    extra.append(&path);
    let text = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::Char)
        .build();
    text.set_css_classes(&["nd-inset", "nd-user-content"]);
    text.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置差异",
        "Configuration changes",
    ))]);
    text.buffer().set_text(diff);
    let scroller = gtk4::ScrolledWindow::builder()
        .min_content_height(116)
        .max_content_height(224)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&text)
        .build();
    extra.append(&scroller);
    extra
}

pub(super) fn error_text(loc: UiLocale, error: ZramError) -> &'static str {
    match error {
        ZramError::Unreadable => tr(
            loc,
            "无法安全读取启动配置。请刷新后重试。",
            "Could not safely read boot settings. Refresh to retry.",
        ),
        ZramError::Unsupported => tr(
            loc,
            "配置含有不支持的格式、选项或设备。已保留原文件。",
            "Unsupported settings, formatting or devices. The file has been left intact.",
        ),
        ZramError::InvalidSize => tr(
            loc,
            "容量或公式无效。请选择预设，或输入 256 到 262144 之间的整数。",
            "Invalid capacity or formula. Choose a preset or enter 256 to 262144 MiB.",
        ),
        ZramError::InvalidAlgorithm => tr(
            loc,
            "请选择支持的压缩算法。",
            "Choose a supported compression algorithm.",
        ),
        ZramError::NoChange => tr(loc, "配置没有变化。", "No settings changed."),
        ZramError::ReadOnly => tr(
            loc,
            "此文件只可查看。为保留其权限和归属，已停用修改。",
            "This file is read-only to preserve its permissions and ownership.",
        ),
        ZramError::NoUndo => tr(
            loc,
            "没有可安全恢复的备份。请刷新配置。",
            "No safe backup is available. Refresh the settings.",
        ),
    }
}
