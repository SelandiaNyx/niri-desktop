//! File review, authorization and verified undo for net-hosts. Historic
//! .bak files use a separate read-only preview with no mutation callback.
//! Every write consumes the exact immutable review shown in the dialog.

use crate::domains::{config_write_cancelled, config_write_error_text};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{HostsError, HostsReview, list_all_config_backups, read_stored_config_backup};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::rc::Rc;

use super::Editor;

impl Editor {
    pub(super) fn save(self: &Rc<Self>) {
        self.prepare(false);
    }
    pub(super) fn undo(self: &Rc<Self>) {
        self.prepare(true);
    }

    fn prepare(self: &Rc<Self>, undo: bool) {
        if !self.ready()
            || self.has_input()
            || undo == self.dirty()
            || self.ui.apply.upgrade().is_none_or(|b| !b.is_mapped())
        {
            return;
        }
        let Some(snapshot) = self.source.borrow().clone() else {
            return;
        };
        if undo && !snapshot.can_undo() {
            return;
        }
        let rows = self.draft.borrow().clone();
        let epoch = self.begin();
        self.message(
            tr(
                self.loc,
                "正在检查映射和文件差异…",
                "Checking entries and file changes…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    if undo {
                        snapshot.review_undo()
                    } else {
                        snapshot.review(&rows)
                    }
                })
                .await
                .unwrap_or(Err(HostsError::ReadFailed))
            },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                match result {
                    Ok(review) => state.confirm(review, epoch),
                    Err(err) => {
                        state.finish();
                        state.message(error_text(state.loc, err), true);
                    }
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, review: HostsReview, epoch: u64) {
        let Some(anchor) = self.ui.apply.upgrade().filter(|b| b.is_mapped()) else {
            self.finish();
            self.explain();
            return;
        };
        let loc = self.loc;
        let heading = if review.is_undo() {
            tr(loc, "撤销上次保存的映射？", "Undo the last hosts save?")
        } else {
            tr(loc, "保存这些映射？", "Save these host entries?")
        };
        let extra = text_view(loc, review.diff());
        let dialog=libadwaita::AlertDialog::builder().heading(heading)
            .body(tr(loc,"授权后将修改 /etc/hosts 中的专用区块。名称解析可能随即变化，应用缓存可能延迟更新。","Authorization updates the dedicated block in /etc/hosts. Name resolution may change immediately. Some apps cache old results."))
            .extra_child(&extra).build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "confirm",
            if review.is_undo() {
                tr(loc, "授权撤销", "Authorize undo")
            } else {
                tr(loc, "授权保存", "Authorize save")
            },
        );
        dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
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
                && !state.runtime.read_only_mode
                && state.coord.generation() == generation
                && state.ui.apply.upgrade().is_some_and(|b| b.is_mapped())
            {
                state.commit(review);
            } else {
                state.finish();
                state.explain();
            }
        });
        dialog.present(Some(&anchor));
    }

    fn commit(self: &Rc<Self>, review: HostsReview) {
        let epoch = self.begin();
        let undo = review.is_undo();
        let weak = Rc::downgrade(self);
        self.message(
            tr(
                self.loc,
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
                match result {
                    Ok(config) => {
                        state.loaded(Ok(config));
                        let msg = if undo {
                            tr(
                                state.loc,
                                "已撤销并核对映射。",
                                "Undo verified against the hosts file.",
                            )
                        } else {
                            tr(
                                state.loc,
                                "已保存并核对映射。",
                                "Saved and verified against the hosts file.",
                            )
                        };
                        state.message(msg, false);
                    }
                    Err(error) => {
                        // Only a cancelled authorization can reuse its base.
                        // Keep the draft available to inspect until the
                        // user explicitly discards it to reload.
                        if !config_write_cancelled(&error) {
                            state.stale.set(true);
                        }
                        state.finish();
                        state.render();
                        let text = config_write_error_text(state.loc, &error);
                        if state.stale.get() && state.dirty() {
                            let hint = tr(
                                state.loc,
                                "草稿已保留。放弃修改后可重新加载。",
                                "Draft kept. Discard edits to reload.",
                            );
                            state.message(&format!("{text} {hint}"), true);
                        } else {
                            state.message(text, true);
                        }
                    }
                }
            });
    }

    pub(super) fn legacy(self: &Rc<Self>) {
        if self.runtime.read_only_mode || self.busy.get() {
            return;
        }
        let Some(anchor) = self.ui.legacy.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        let anchor = anchor.downgrade();
        let epoch = self.begin();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async {
                tokio::task::spawn_blocking(read_latest_archive)
                    .await
                    .ok()
                    .flatten()
            },
            move |text| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {
                    return;
                };
                state.finish();
                let Some(anchor) = anchor.upgrade().filter(|b| b.is_mapped()) else {
                    return;
                };
                let loc = state.loc;
                let Some(text) = text else {
                    state.message(
                        tr(
                            loc,
                            "未找到可安全查看的旧备份。",
                            "No readable older backup was found.",
                        ),
                        false,
                    );
                    return;
                };
                let extra = text_view(loc, &text);
                let dialog = libadwaita::AlertDialog::builder()
                    .heading(tr(loc, "最近的旧备份", "Most recent old backup"))
                    .body(tr(
                        loc,
                        "仅供查看。此副本不属于可验证的撤销记录。",
                        "Read-only copy. This archive has no verified undo record.",
                    ))
                    .extra_child(&extra)
                    .build();
                dialog.add_response("close", tr(loc, "关闭", "Close"));
                dialog.set_close_response("close");
                dialog.present(Some(&anchor));
            },
        );
    }
}

fn read_latest_archive() -> Option<String> {
    let item = list_all_config_backups(1024).into_iter().find(|item| {
        item.spec_id == "etc.hosts"
            && item.backup_path.parent().and_then(|p| p.file_name())
                == Some(OsStr::new("etc.hosts"))
            && item.backup_path.extension() == Some(OsStr::new("bak"))
    })?;
    let text = read_stored_config_backup(&item.backup_path).ok()?;
    // Archives can predate current validation. Only safe, bounded plaintext
    // may be passed to GTK. This text never feeds the editable draft.
    if text.len() > 512 * 1024
        || text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
                || niridesk_sys::text_sanitize::is_bidi_or_invisible_format(c)
        })
    {
        return None;
    }
    Some(text)
}

pub(super) fn text_view(loc: UiLocale, text: &str) -> gtk4::ScrolledWindow {
    let view = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::Char)
        .build();
    view.set_css_classes(&["nd-inset", "nd-user-content"]);
    view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "映射文件预览",
        "Hosts file preview",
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

pub(super) fn error_text(loc: UiLocale, error: HostsError) -> &'static str {
    match error {
        HostsError::Missing => tr(
            loc,
            "未找到系统映射文件。已停用修改，避免误建主文件。",
            "The hosts file is missing. Editing is disabled to prevent accidental creation.",
        ),
        HostsError::ReadFailed => tr(
            loc,
            "无法安全读取系统映射。请刷新重试。",
            "Could not safely read the hosts file. Refresh to retry.",
        ),
        HostsError::InvalidBlock => tr(
            loc,
            "专用区块的标记、条目或大小无法安全处理。已保留原文件。",
            "The block markers, entries or file size cannot be handled safely. The file has been left intact.",
        ),
        HostsError::ProtectedName => tr(
            loc,
            "名称已由系统保留或在手写映射中使用。请换用其他主机名或别名。",
            "A system name or an existing external alias conflicts. Choose another hostname or alias.",
        ),
        HostsError::InvalidAddress => tr(
            loc,
            "请输入有效的 IPv4 或 IPv6 地址。",
            "Enter a valid IPv4 or IPv6 address.",
        ),
        HostsError::InvalidName => tr(
            loc,
            "请用空格分隔 1 到 16 个主机名。名称可包含字母、数字、短横线和点。",
            "Enter 1 to 16 space-separated hostnames using letters, digits, hyphens and dots.",
        ),
        HostsError::InvalidComment => tr(
            loc,
            "备注不能包含控制字符，且不能超过 120 字节。",
            "Use at most 120 bytes for comments, without control characters.",
        ),
        HostsError::Duplicate => tr(
            loc,
            "相同地址和主机名已在草稿中。",
            "This address and name list are already in the draft.",
        ),
        HostsError::TooMany => tr(loc, "映射数量超出安全上限。", "Too many host entries."),
        HostsError::NothingChanged => tr(loc, "映射没有变化。", "No host entries changed."),
        HostsError::ReadOnly => tr(
            loc,
            "此文件只可查看。为保留其权限和归属，已停用修改。",
            "This file is read-only to preserve its permissions and ownership.",
        ),
        HostsError::NoUndo => tr(
            loc,
            "没有可安全撤销的保存记录。",
            "No verified save is available to undo.",
        ),
    }
}
