//! Load the managed catalog and a selected document on background workers.
//! File identity is always its catalog id. Dropdown indexes can change after
//! filtering. Failed loads never replace the draft or discard its revision.

mod catalog_nav;
#[cfg(test)]
mod tests;
mod weak_and_load;

use super::helpers::confirm_discard_unsaved;
use super::session::{Editor, Phase};
use crate::domains::{BadgeKind, set_badge_state};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{ConfigBackupMeta, ConfigDocument, SystemOpsError};
use std::rc::Rc;
use std::sync::Arc;

impl Editor {
    pub(super) fn refresh_catalog(self: &Rc<Self>) {
        if !self.gate.idle() {
            self.refresh_pending.set(true);
            return;
        }
        self.open_notice(tr(self.loc, "正在读取…", "Opening…"), false);
        let ticket = self.start(Phase::Opening);
        let mgr = self.runtime.config_mgr.clone();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { tokio::task::spawn_blocking(move || mgr.catalog()).await },
            move |result| {
                let Some(editor) = weak.upgrade().filter(|e| e.gate.current(ticket)) else {
                    return;
                };
                // Health results take priority, including when a new report
                // arrives while this background directory scan is running.
                if let Some(hooks) = editor.hooks.upgrade()
                    && hooks.hero_badge.text() == super::super::catalog_pending(editor.loc)
                {
                    let caption = match &result {
                        Ok(entries) => {
                            format!("{} {}", entries.len(), tr(editor.loc, "份配置", "files"))
                        }
                        Err(_) => {
                            tr(editor.loc, "无法读取配置列表", "File list unavailable").to_owned()
                        }
                    };
                    hooks.hero_badge.set_text(&caption);
                }
                if let Ok(entries) = result {
                    *editor.catalog.borrow_mut() = entries;
                    editor.start(Phase::Ready);
                    if !editor.open_pending_entry() {
                        editor.filter(true);
                    }
                } else {
                    editor.status(
                        tr(
                            editor.loc,
                            "无法读取配置列表，请重新载入。",
                            "Could not read the configuration list. Reload to retry.",
                        ),
                        true,
                    );
                    editor.finish();
                }
            },
        );
    }

    pub(super) fn reload(self: &Rc<Self>) {
        if !self.gate.idle() {
            return;
        }
        let id = self
            .document()
            .map(|d| d.entry().id.clone())
            .or_else(|| self.retry.borrow().clone());
        if let Some(id) = id {
            self.request_open(id);
        } else {
            self.refresh_catalog();
        }
    }

    fn request_open(self: &Rc<Self>, id: String) {
        if !self.gate.idle() {
            return;
        }
        self.restore_selection();
        if !self.dirty() {
            self.open(id);
            return;
        }
        let Some(card) = self.ui.card.upgrade() else {
            return;
        };
        let revision = self.start(Phase::Confirming);
        let accept = Rc::downgrade(self);
        let cancel = accept.clone();
        confirm_discard_unsaved(
            card.upcast_ref(),
            self.loc,
            move || {
                if let Some(editor) = accept.upgrade().filter(|e| e.gate.current(revision)) {
                    // Keep the old draft until the replacement has actually loaded.
                    editor.open(id);
                }
            },
            move || {
                if let Some(editor) = cancel.upgrade().filter(|e| e.gate.current(revision)) {
                    editor.restore_selection();
                    editor.finish();
                }
            },
        );
    }

    fn open(self: &Rc<Self>, id: String) {
        let ticket = self.start(Phase::Opening);
        let mgr = self.runtime.config_mgr.clone();
        let weak = Rc::downgrade(self);
        let target = id.clone();
        self.status(
            tr(self.loc, "正在读取配置…", "Reading configuration…"),
            false,
        );
        let load = async move {
            tokio::task::spawn_blocking(move || -> Result<_, SystemOpsError> {
                let doc = mgr.open_document(&target)?;
                if doc.entry().id != target
                    || doc.text().contains('\0')
                    || !doc.entry().path.is_absolute()
                {
                    return Err(SystemOpsError::Validation(
                        "invalid configuration document".into(),
                    ));
                }
                let backups = mgr.list_backups(&target);
                Ok((doc, backups))
            })
            .await
        };
        self.coord.spawn_scoped(&self.runtime, load, move |result| {
            let Some(editor) = weak.upgrade().filter(|e| e.gate.current(ticket)) else {
                return;
            };
            match result {
                Ok(Ok((doc, backups))) => editor.install(doc, backups),
                _ => editor.load_error(id),
            }
            editor.finish();
        });
    }

    fn load_error(&self, id: String) {
        if let Some(doc) = self.document() {
            if doc.entry().id == id {
                // A failed reload invalidates the original write capability.
                // Keep the previous text visible and editable as a draft.
                self.conflict.set(true);
            }
        } else {
            *self.retry.borrow_mut() = Some(id);
            if let Some(badge) = self.ui.access.upgrade() {
                set_badge_state(
                    &badge,
                    BadgeKind::Warn,
                    tr(self.loc, "读取失败", "Unavailable"),
                );
            }
        }
        self.restore_selection();
        let reason = if self.dirty() {
            tr(
                self.loc,
                "未能读取所选配置，原草稿已保留。",
                "Could not open the selected file. Your draft was kept.",
            )
        } else if self.document().is_some() {
            tr(
                self.loc,
                "读取失败。下方仍显示之前打开的文件。",
                "Could not open the file. The previous file is still displayed.",
            )
        } else {
            tr(
                self.loc,
                "无法读取所选配置。请核对权限和格式后重试。",
                "Could not open the selected file. Check permissions and format, then retry.",
            )
        };
        self.open_notice(reason, true);
        self.status(reason, true);
    }

    /// Only a verified open, save or undo may cross this boundary. Clear GTK's
    /// local text-undo history to prevent Ctrl+Z from bringing back another file.
    pub(super) fn install(&self, doc: ConfigDocument, mut backups: Vec<ConfigBackupMeta>) {
        let Some(view) = self.ui.view.upgrade() else {
            return;
        };
        self.suppress.set(true);
        install_text(&view.buffer(), doc.text());
        self.suppress.set(false);
        backups.retain(|b| b.spec_id == doc.entry().id);
        *self.backups.borrow_mut() = backups;
        self.retry.borrow_mut().take();
        self.coord.editor_dirty.set(false);
        self.conflict.set(false);
        self.output(None);
        self.metadata(&doc);
        *self.doc.borrow_mut() = Some(Arc::new(doc));
        self.after_install();
    }
}

pub(super) fn install_text(buf: &gtk4::TextBuffer, text: &str) {
    buf.begin_irreversible_action();
    buf.set_text(text);
    buf.place_cursor(&buf.start_iter());
    buf.end_irreversible_action();
    buf.set_modified(false);
}
