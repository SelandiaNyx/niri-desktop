//! One reviewed save/undo path. The capability is the selected ConfigDocument,
//! not a filename, a dropdown index, or an untrusted legacy backup record.
//! Only a confirmed change reaches commit and its scoped reload hooks.

mod commit;
pub(super) mod review;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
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
}

impl Editor {
    pub(super) fn wire_changes(self: &Rc<Self>) {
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
        let mgr = self.runtime.config_mgr.clone();
        let weak = Rc::downgrade(self);
        // Validation may involve a syntax-specific checker. No authorization,
        // write or live reload is performed until the user confirms the diff.
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                // Keep identity, permissions and undo checks in the manager.
                // A text comparison misses a byte-identical replacement.
                match &change {
                    Change::Save(proposed) => {
                        mgr.validate_document(&document, proposed).await?;
                        if document.exists() && document.text() == proposed {
                            return Ok::<_, SystemOpsError>(None);
                        }
                    }
                    Change::Undo => mgr.validate_undo_document(&document).await?,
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
