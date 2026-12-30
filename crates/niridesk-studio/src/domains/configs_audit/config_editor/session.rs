//! Lifetime and state of one configs-editor card. Stale async results and
//! dialogs must match both the current revision and the selected document.
//! User input dirties in O(1), never reading the entire GtkTextBuffer per key.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigBackupMeta, ConfigCatalogEntry, ConfigCategory, ConfigDocument};

use super::super::ConfigsAuditHooks;
use super::editor_ui::EditorUi;
use super::helpers::{
    can_edit_editor_buffer, can_save_editor_buffer, can_undo_editor_buffer,
    can_validate_editor_buffer, should_apply_async_editor_result,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Ready,
    Opening,
    Inspecting,
    Confirming,
    Writing,
    Closed,
}

#[derive(Default)]
pub(super) struct Gate {
    revision: Cell<u64>,
    phase: Cell<Phase>,
}

impl Gate {
    pub fn phase(&self) -> Phase {
        self.phase.get()
    }
    pub fn idle(&self) -> bool {
        self.phase() == Phase::Ready
    }
    pub fn begin(&self, phase: Phase) -> u64 {
        let next = self.revision.get().wrapping_add(1);
        self.revision.set(next);
        self.phase.set(phase);
        next
    }
    pub fn current(&self, revision: u64) -> bool {
        self.phase() != Phase::Closed && self.revision.get() == revision
    }
    pub fn accepts(&self, revision: u64, active: Option<&str>, expected: &str) -> bool {
        self.current(revision)
            && should_apply_async_editor_result(self.revision.get(), revision, active, expected)
    }
    /// A new keystroke cancels a pending validation or diff, even if the
    /// document did not change identity. An ongoing commit locks the view.
    pub fn edit(&self) -> bool {
        if !matches!(self.phase(), Phase::Ready | Phase::Inspecting) {
            return false;
        }
        self.begin(Phase::Ready);
        true
    }
}

pub(super) struct Editor {
    pub ui: EditorUi,
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
    pub gate: Gate,
    pub review_prompt: glib::WeakRef<libadwaita::AlertDialog>,
    pub doc: RefCell<Option<Arc<ConfigDocument>>>,
    pub backups: RefCell<Vec<ConfigBackupMeta>>,
    pub catalog: RefCell<Vec<ConfigCatalogEntry>>,
    pub visible: RefCell<Vec<String>>,
    pub category: Cell<ConfigCategory>,
    pub suppress: Cell<bool>,
    pub conflict: Cell<bool>,
    pub retry: RefCell<Option<String>>,
    pub refresh_pending: Cell<bool>,
    pub filter_pending: Cell<bool>,
    pub pending_entry: RefCell<Option<String>>,
    pub hooks: std::rc::Weak<ConfigsAuditHooks>,
}

impl Editor {
    pub fn new(
        ui: EditorUi,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        hooks: &Rc<ConfigsAuditHooks>,
        loc: UiLocale,
    ) -> Rc<Self> {
        Rc::new(Self {
            ui,
            runtime: runtime.clone(),
            coord: coord.clone(),
            loc,
            gate: Gate::default(),
            review_prompt: glib::WeakRef::new(),
            doc: RefCell::default(),
            backups: RefCell::default(),
            catalog: RefCell::default(),
            visible: RefCell::default(),
            category: Cell::new(ConfigCategory::NiriModules),
            suppress: Cell::default(),
            conflict: Cell::default(),
            retry: RefCell::default(),
            refresh_pending: Cell::default(),
            filter_pending: Cell::default(),
            pending_entry: RefCell::default(),
            hooks: Rc::downgrade(hooks),
        })
    }

    pub fn close(&self) {
        self.gate.begin(Phase::Closed);
        self.doc.borrow_mut().take();
        self.backups.borrow_mut().clear();
    }

    pub fn document(&self) -> Option<Arc<ConfigDocument>> {
        self.doc.borrow().clone()
    }

    pub fn accepts(&self, revision: u64, doc: &ConfigDocument) -> bool {
        let active = self.doc.borrow();
        self.gate.accepts(
            revision,
            active.as_ref().map(|d| d.entry().id.as_str()),
            &doc.entry().id,
        )
    }

    pub fn start(&self, phase: Phase) -> u64 {
        let revision = self.gate.begin(phase);
        self.controls();
        revision
    }

    pub fn finish(self: &Rc<Self>) {
        self.review_prompt.set(None);
        self.start(Phase::Ready);
        if self.refresh_pending.replace(false) {
            self.refresh_catalog();
        } else if !self.open_pending_entry() && self.filter_pending.replace(false) {
            self.filter(false);
        }
    }

    pub fn draft(&self) -> Option<String> {
        let buf = self.ui.view.upgrade()?.buffer();
        // Match the manager's 512 KiB ceiling. Check the cheap character
        // count first, so a huge paste cannot cause an unbounded GTK copy.
        const MAX_BYTES: usize = 512 * 1024;
        if (buf.char_count() as usize) <= MAX_BYTES {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), true);
            if text.len() <= MAX_BYTES {
                return Some(text.into());
            }
        }
        self.status(
            tr(
                self.loc,
                "内容超过 512 千字节，草稿已保留。",
                "The draft exceeds 512 KiB. Your text was kept.",
            ),
            true,
        );
        None
    }

    pub fn dirty(&self) -> bool {
        self.coord.editor_dirty.get()
    }

    pub fn typed(&self) {
        let cancelled = self.gate.phase() == Phase::Inspecting;
        if self.suppress.get() || self.doc.borrow().is_none() || !self.gate.edit() {
            return;
        }
        let first = !self.coord.editor_dirty.replace(true);
        let preview = self
            .ui
            .output_scroll
            .upgrade()
            .is_some_and(|s| s.is_visible());
        if !first && !cancelled && !preview {
            return;
        }
        if preview {
            self.output(None);
        }
        if !self.conflict.get() {
            self.status(tr(self.loc, "有未保存的更改。", "Unsaved changes."), false);
        }
        self.controls();
    }

    pub fn status(&self, message: &str, error: bool) {
        if let Some(label) = self.ui.status.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(message);
        }
    }

    pub fn output(&self, contents: Option<&str>) {
        self.ui.show_output(contents);
    }

    pub fn controls(&self) {
        let active = self.document();
        self.ui.update_controls(Controls {
            phase: self.gate.phase(),
            loaded: active.is_some(),
            read_only: active.as_ref().is_none_or(|doc| doc.entry().read_only),
            preview: self.runtime.read_only_mode,
            dirty: self.dirty(),
            conflict: self.conflict.get(),
            inverse: active.as_ref().is_some_and(|doc| doc.can_undo()),
            archived: !self.backups.borrow().is_empty(),
            selectable: !self.visible.borrow().is_empty(),
        });
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Controls {
    pub phase: Phase,
    pub loaded: bool,
    pub read_only: bool,
    pub preview: bool,
    pub dirty: bool,
    pub conflict: bool,
    pub inverse: bool,
    pub archived: bool,
    pub selectable: bool,
}

impl EditorUi {
    pub fn show_output(&self, contents: Option<&str>) {
        if let Some(header) = self.output_header.upgrade() {
            header.set_visible(contents.is_some());
        }
        if let Some(editor) = self.editor_scroll.upgrade() {
            use super::editor_ui::{EDITOR_HEIGHT, SPLIT_HEIGHT};
            editor.set_min_content_height(if contents.is_some() {
                SPLIT_HEIGHT
            } else {
                EDITOR_HEIGHT
            });
        }
        if let Some(buffer) = self.output.upgrade() {
            buffer.set_text(contents.unwrap_or_default());
        }
        if let Some(scroll) = self.output_scroll.upgrade() {
            scroll.set_visible(contents.is_some());
            scroll.vadjustment().set_value(0.0);
            scroll.hadjustment().set_value(0.0);
        }
    }

    pub fn update_controls(&self, controls: Controls) {
        let ui = self;
        let idle = controls.phase == Phase::Ready;
        let inspect = controls.phase == Phase::Inspecting;
        let missing = !controls.loaded;
        let read_only = controls.read_only;
        let preview = controls.preview;
        let blocked = !idle || controls.conflict;
        if let Some(view) = ui.view.upgrade() {
            view.set_editable(can_edit_editor_buffer(
                read_only,
                preview,
                missing,
                !idle && !inspect,
            ));
        }
        let buttons = [
            (&ui.copy_path, !missing),
            (&ui.diff, idle && !missing),
            (
                &ui.validate,
                can_validate_editor_buffer(read_only, missing, !idle),
            ),
            (
                &ui.save,
                can_save_editor_buffer(read_only, preview, missing, blocked),
            ),
            // A .bak preview is never an undo capability. Drafts must first
            // be saved or explicitly discarded by reloading the same target.
            (
                &ui.undo,
                !controls.dirty
                    && can_undo_editor_buffer(
                        read_only,
                        preview,
                        missing,
                        blocked,
                        usize::from(controls.inverse),
                    ),
            ),
            (&ui.reload, idle),
            (&ui.preview, idle && !missing && controls.archived),
        ];
        for (weak, enabled) in buttons {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(enabled);
            }
        }
        if let Some(search) = ui.search.upgrade() {
            search.set_sensitive(idle || controls.phase == Phase::Opening);
        }
        if let Some(file) = ui.file.upgrade() {
            file.set_sensitive(idle && controls.selectable);
        }
        if let Some(backups) = ui.backups.upgrade() {
            backups.set_sensitive(idle);
        }
        for (_, weak) in &ui.categories {
            if let Some(btn) = weak.upgrade() {
                btn.set_sensitive(idle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revisions_reject_late_previews_and_double_confirmation() {
        let gate = Gate::default();
        let preview = gate.begin(Phase::Inspecting);
        assert!(gate.accepts(preview, Some("a"), "a"));
        assert!(!gate.accepts(preview, Some("b"), "a"));
        assert!(gate.edit());
        assert!(!gate.accepts(preview, Some("a"), "a"));
        let confirm = gate.begin(Phase::Confirming);
        assert!(!gate.edit());
        let commit = gate.begin(Phase::Writing);
        assert!(!gate.current(confirm));
        assert!(gate.current(commit));
        assert!(!gate.edit());
        gate.begin(Phase::Closed);
        assert!(!gate.current(commit));
    }
}
