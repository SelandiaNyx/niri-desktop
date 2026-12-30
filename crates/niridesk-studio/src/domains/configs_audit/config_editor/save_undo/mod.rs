//! One reviewed save/undo path. The capability is the selected ConfigDocument,
//! not a filename, a dropdown index, or an untrusted legacy backup record.
//! Only a confirmed change reaches commit and its scoped reload hooks.

mod commit;
mod niri;
pub(super) mod review;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_sys::niri::raw_editor;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory, ConfigDocument, SystemOpsError};
use std::rc::Rc;
use std::sync::Arc;

use super::diff_validate::{comparison, is_conflict, worker_error};
use super::session::{Editor, Phase};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ConfigMutationTargets {
    pub(super) is_niri: bool,
    pub(super) is_fcitx: bool,
    pub(super) is_shell_state: bool,
    pub(super) needs_tunable_sync: bool,
}

impl ConfigMutationTargets {
    pub(super) fn from_entry(entry: &ConfigCatalogEntry) -> Self {
        let id = entry.id.as_str();
        Self {
            is_niri: entry.category == ConfigCategory::NiriModules,
            is_fcitx: id.contains("fcitx"),
            is_shell_state: id.starts_with("state.")
                || id.contains("appearance")
                || id.contains("language")
                || id.contains("night_light")
                || id.contains("power")
                || id.contains("performance"),
            needs_tunable_sync: matches!(
                id,
                "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
            ),
        }
    }
}

enum Change {
    Save(String),
    Undo,
}

impl Change {
    fn target<'a>(&'a self, doc: &'a ConfigDocument) -> Option<Option<&'a str>> {
        match self {
            Self::Save(text) => Some(Some(text.as_str())),
            Self::Undo => doc.undo_text(),
        }
    }
}

struct Review {
    document: Arc<ConfigDocument>,
    change: Change,
    diff: String,
    niri: Option<raw_editor::Review>,
}

impl Editor {
    pub(super) fn wire_changes(self: &Rc<Self>) {
        if let Some(card) = self.ui.card.upgrade() {
            let weak = Rc::downgrade(self);
            card.connect_unmap(move |_| {
                let Some(editor) = weak.upgrade() else { return };
                // A remapped card must not resurrect an older approval.
                // Once a confirmed write starts, let its receipt settle.
                let dialog = editor.review_prompt.upgrade();
                if editor.gate.phase() == Phase::Inspecting || dialog.is_some() {
                    editor.finish();
                    if let Some(dialog) = dialog {
                        dialog.force_close();
                    }
                }
            });
        }
        if let Some(button) = self.ui.save.upgrade() {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ed) = weak.upgrade()
                    && let Some(draft) = ed.draft()
                {
                    ed.review(Change::Save(draft));
                }
            });
        }
        if let Some(button) = self.ui.undo.upgrade() {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ed) = weak.upgrade() {
                    ed.review(Change::Undo);
                }
            });
        }
    }

    fn allows(&self, doc: &ConfigDocument, change: &Change) -> bool {
        !self.runtime.read_only_mode
            && self.ui.card.upgrade().is_some_and(|card| card.is_mapped())
            && !doc.entry().read_only
            && !self.conflict.get()
            && match change {
                Change::Save(_) => true,
                Change::Undo => !self.dirty() && doc.can_undo() && doc.undo_text().is_some(),
            }
    }

    fn review(self: &Rc<Self>, change: Change) {
        let Some(doc) = self
            .document()
            .filter(|d| self.gate.idle() && self.allows(d, &change))
        else {
            return;
        };
        let loc = self.loc;
        let ticket = self.start(Phase::Inspecting);
        self.status(
            tr(loc, "正在准备变更预览…", "Preparing changes for review…"),
            false,
        );
        let document = doc.clone();
        let niri_undo =
            matches!(change, Change::Undo) && doc.entry().category == ConfigCategory::NiriModules;
        let mgr = self.runtime.config_mgr.clone();
        let weak = Rc::downgrade(self);
        // Validation may involve a syntax-specific checker. No authorization,
        // write or live reload is performed until the user confirms the diff.
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                // Keep identity, permissions and undo checks in the manager.
                // A text comparison misses a byte-identical replacement.
                let niri = if document.entry().category == ConfigCategory::NiriModules {
                    let proposed = match &change {
                        Change::Save(draft) => Some(draft.clone()),
                        Change::Undo => None,
                    };
                    Some(raw_editor::Review::prepare(&mgr, &document, proposed).await?)
                } else {
                    match &change {
                        Change::Save(proposed) => mgr.validate_document(&document, proposed).await?,
                        Change::Undo => mgr.validate_undo_document(&document).await?,
                    }
                    None
                };
                if matches!(&change, Change::Save(draft) if document.exists() && document.text() == draft) {
                    return Ok::<_, SystemOpsError>(None);
                }
                tokio::task::spawn_blocking(move || {
                    let after = change
                        .target(&document)
                        .ok_or_else(|| SystemOpsError::Validation("no saved backup".into()))?;
                    let before = document.exists().then(|| document.text());
                    let diff = if matches!(change, Change::Undo) && before == after {
                        tr(
                            loc,
                            "文件内容相同。撤销还会恢复之前的文件权限。",
                            "Contents match. Undo also restores the previous permissions.",
                        )
                        .to_owned()
                    } else {
                        comparison(before, after, &document.entry().id, loc)
                    };
                    Ok(Some(Review {
                        document,
                        change,
                        diff,
                        niri,
                    }))
                })
                .await
                .map_err(|_| worker_error())?
            },
            move |result| {
                let Some(ed) = weak.upgrade().filter(|ed| ed.accepts(ticket, &doc)) else {
                    return;
                };
                match result {
                    Ok(Some(preview)) => ed.confirm_review(preview),
                    Ok(None) => {
                        ed.coord.editor_dirty.set(false);
                        ed.output(None);
                        ed.status(
                            tr(
                                loc,
                                "内容没有变化，文件未写入。",
                                "No changes. The file was left untouched.",
                            ),
                            false,
                        );
                        ed.finish();
                    }
                    Err(err) => {
                        if raw_editor::requires_display_trial(&err) {
                            ed.offer_display_panel();
                            return;
                        }
                        if niri_undo && matches!(err, SystemOpsError::Validation(_)) {
                            let message = tr(
                                loc,
                                "旧版本未通过当前配置校验，文件未改动。可在历史备份中查看原文。",
                                "The previous version did not pass validation. The file is unchanged. Check the backup history for the original text.",
                            );
                            ed.status(message, true);
                            ed.coord.toast(message);
                            ed.finish();
                            return;
                        }
                        ed.show_error(&err);
                        ed.finish();
                        if is_conflict(&err) {
                            ed.compare_disk();
                        }
                    }
                }
            },
        );
    }
}
