//! Draft editor for the existing net-hosts card. Keep the validated file
//! snapshot distinct from the staged rows and from the three input fields.
//! Weak widget handles, generations and busy guards fence stale callbacks.
//! Privileged writes and undo are only reachable from the review dialog.

mod review;
mod rows;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomHostEntry, HostsConfig, HostsError};

use crate::domains::{DomainCoordinator, set_disclosure_expanded};
use crate::runtime::StudioRuntime;

pub(super) struct Controls {
    pub list: glib::WeakRef<gtk4::Box>,
    pub custom: glib::WeakRef<gtk4::Label>,
    pub preserved: glib::WeakRef<gtk4::Label>,
    pub dirty: glib::WeakRef<gtk4::Label>,
    pub refresh: glib::WeakRef<gtk4::Button>,
    pub builder: glib::WeakRef<gtk4::Box>,
    pub address: glib::WeakRef<gtk4::Entry>,
    pub names: glib::WeakRef<gtk4::Entry>,
    pub comment: glib::WeakRef<gtk4::Entry>,
    pub add: glib::WeakRef<gtk4::Button>,
    pub cancel: glib::WeakRef<gtk4::Button>,
    pub feedback: glib::WeakRef<gtk4::Label>,
    pub legacy: glib::WeakRef<gtk4::Button>,
    pub undo: glib::WeakRef<gtk4::Button>,
    pub discard: glib::WeakRef<gtk4::Button>,
    pub apply: glib::WeakRef<gtk4::Button>,
}

pub(super) struct Editor {
    ui: Controls,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    source: RefCell<Option<HostsConfig>>,
    draft: RefCell<Vec<CustomHostEntry>>,
    editing: Cell<Option<usize>>,
    page: Cell<usize>,
    epoch: Cell<u64>,
    rows_epoch: Cell<u64>,
    busy: Cell<bool>,
    stale: Cell<bool>,
    pushing: Cell<bool>,
}

// Preserve dual-stack and multi-address mappings. Only another row with
// exactly the same IP and ordered list of names is redundant.
fn duplicate(a: &CustomHostEntry, b: &CustomHostEntry) -> bool {
    a.ip == b.ip
        && a.hostnames.len() == b.hostnames.len()
        && a.hostnames.iter().zip(&b.hostnames).all(|(a, b)| {
            a.trim_end_matches('.')
                .eq_ignore_ascii_case(b.trim_end_matches('.'))
        })
}

impl Editor {
    pub(super) fn bind(
        ui: Controls,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
    ) {
        let state = Rc::new(Self {
            ui,
            runtime: runtime.clone(),
            coord: coord.clone(),
            loc,
            source: RefCell::default(),
            draft: RefCell::default(),
            editing: Cell::new(None),
            page: Cell::new(0),
            epoch: Cell::new(0),
            rows_epoch: Cell::new(0),
            busy: Cell::new(false),
            stale: Cell::new(false),
            pushing: Cell::new(false),
        });
        let ui = &state.ui;
        for (button, action) in [
            (&ui.refresh, Self::refresh as fn(&Rc<Self>)),
            (&ui.add, Self::stage),
            (&ui.cancel, Self::cancel_input),
            (&ui.discard, Self::discard),
            (&ui.legacy, Self::legacy),
            (&ui.undo, Self::undo),
            (&ui.apply, Self::save),
        ] {
            if let Some(button) = button.upgrade() {
                let state = Rc::clone(&state);
                button.connect_clicked(move |btn| {
                    if btn.is_sensitive() {
                        action(&state);
                    }
                });
            }
        }
        for field in [&ui.address, &ui.names, &ui.comment] {
            if let Some(field) = field.upgrade() {
                let state = Rc::clone(&state);
                field.connect_changed(move |_| {
                    if !state.pushing.get() {
                        state.sync_actions();
                    }
                });
            }
        }
        if runtime.read_only_mode {
            state.render();
            state.message(tr(loc, "只读预览模式", "Read-only preview"), false);
        } else {
            state.refresh();
        }
    }

    fn ready(&self) -> bool {
        !self.busy.get()
            && !self.stale.get()
            && !self.runtime.read_only_mode
            && self
                .source
                .borrow()
                .as_ref()
                .is_some_and(|doc| !doc.read_only())
    }

    fn has_input(&self) -> bool {
        self.editing.get().is_some()
            || [&self.ui.address, &self.ui.names, &self.ui.comment]
                .iter()
                .any(|weak| weak.upgrade().is_some_and(|e| !e.text().is_empty()))
    }

    fn dirty(&self) -> bool {
        self.source
            .borrow()
            .as_ref()
            .is_some_and(|cfg| cfg.entries() != self.draft.borrow().as_slice())
    }

    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.ui.feedback.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }

    fn explain(&self) {
        let loc = self.loc;
        let text = if self
            .source
            .borrow()
            .as_ref()
            .is_some_and(HostsConfig::read_only)
        {
            review::error_text(loc, HostsError::ReadOnly)
        } else if self.dirty() {
            tr(
                loc,
                "修改尚未保存。可继续编辑，或预览全部修改。",
                "Edits are pending. Continue editing or review all changes.",
            )
        } else if self.source.borrow().as_ref().is_some_and(|c| c.can_undo()) {
            tr(
                loc,
                "可撤销最近一次已核对的保存。旧备份仅供查看。",
                "You can undo the last verified save. Old backups are read-only.",
            )
        } else {
            tr(
                loc,
                "仅修改专用区块。没有可撤销的保存记录。",
                "Only the dedicated block can change. No verified save is available to undo.",
            )
        };
        self.message(text, false);
    }

    fn sync_actions(&self) {
        let ready = self.ready();
        let idle = !self.busy.get() && !self.runtime.read_only_mode;
        let dirty = self.dirty();
        let pending = self.has_input();
        let undoable = self
            .source
            .borrow()
            .as_ref()
            .is_some_and(HostsConfig::can_undo);
        for field in [&self.ui.address, &self.ui.names, &self.ui.comment] {
            if let Some(widget) = field.upgrade() {
                widget.set_sensitive(ready);
            }
        }
        for (button, enabled) in [
            (&self.ui.refresh, idle && !dirty && !pending),
            (&self.ui.legacy, idle),
            (&self.ui.add, ready && pending),
            (&self.ui.cancel, ready && pending),
            (&self.ui.discard, idle && dirty && !pending),
            (&self.ui.apply, ready && dirty && !pending),
            (&self.ui.undo, ready && undoable && !dirty && !pending),
        ] {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(enabled);
            }
        }
        if let Some(label) = self.ui.dirty.upgrade() {
            label.set_visible(dirty || pending);
        }
        if let Some(button) = self.ui.add.upgrade() {
            button.set_label(if self.editing.get().is_some() {
                tr(self.loc, "更新映射", "Update entry")
            } else {
                tr(self.loc, "添加映射", "Add entry")
            });
        }
    }

    fn begin(&self) -> u64 {
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.busy.set(true);
        self.sync_actions();
        if let Some(list) = self.ui.list.upgrade() {
            list.set_sensitive(false);
        }
        epoch
    }

    fn finish(&self) {
        self.busy.set(false);
        if let Some(list) = self.ui.list.upgrade() {
            list.set_sensitive(true);
        }
        self.sync_actions();
    }

    fn refresh(self: &Rc<Self>) {
        if self.runtime.read_only_mode || self.busy.get() || self.dirty() || self.has_input() {
            return;
        }
        let epoch = self.begin();
        self.message(
            tr(
                self.loc,
                "正在读取映射和撤销记录…",
                "Reading entries and undo history…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async {
                tokio::task::spawn_blocking(HostsConfig::open)
                    .await
                    .unwrap_or(Err(HostsError::ReadFailed))
            },
            move |result| {
                if let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) {
                    state.loaded(result);
                }
            },
        );
    }

    fn loaded(self: &Rc<Self>, result: Result<HostsConfig, HostsError>) {
        self.stale.set(false);
        let error = result.as_ref().err().copied();
        self.source.replace(result.ok());
        self.draft.replace(
            self.source
                .borrow()
                .as_ref()
                .map(|c| c.entries().to_vec())
                .unwrap_or_default(),
        );
        self.page.set(0);
        self.finish();
        self.render();
        if let Some(err) = error {
            self.message(review::error_text(self.loc, err), true);
        } else {
            self.explain();
        }
    }

    fn fill(&self, entry: Option<&CustomHostEntry>) {
        self.pushing.set(true);
        if let Some(input) = self.ui.address.upgrade() {
            input.set_text(entry.map_or("", |e| &e.ip));
        }
        if let Some(input) = self.ui.names.upgrade() {
            input.set_text(&entry.map(|e| e.hostnames.join(" ")).unwrap_or_default());
        }
        if let Some(input) = self.ui.comment.upgrade() {
            input.set_text(entry.and_then(|e| e.comment.as_deref()).unwrap_or_default());
        }
        self.pushing.set(false);
        self.sync_actions();
    }

    fn stage(self: &Rc<Self>) {
        if !self.ready() {
            return;
        }
        let (Some(ip), Some(names), Some(comment)) = (
            self.ui.address.upgrade(),
            self.ui.names.upgrade(),
            self.ui.comment.upgrade(),
        ) else {
            return;
        };
        let result = self
            .source
            .borrow()
            .as_ref()
            .ok_or(HostsError::ReadFailed)
            .and_then(|config| config.entry(&ip.text(), &names.text(), &comment.text()));
        let entry = match result {
            Ok(row) => row,
            Err(err) => {
                self.message(review::error_text(self.loc, err), true);
                return;
            }
        };
        let mut rows = self.draft.borrow_mut();
        let index = self.editing.get();
        if rows
            .iter()
            .enumerate()
            .any(|(i, row)| Some(i) != index && duplicate(row, &entry))
        {
            self.message(review::error_text(self.loc, HostsError::Duplicate), true);
            return;
        }
        if let Some(index) = index {
            let Some(row) = rows.get_mut(index) else {
                return;
            };
            if self
                .source
                .borrow()
                .as_ref()
                .is_none_or(|cfg| cfg.protected(row))
            {
                return;
            }
            *row = entry;
        } else {
            if rows.len() >= HostsConfig::MAX_ENTRIES {
                self.message(review::error_text(self.loc, HostsError::TooMany), true);
                return;
            }
            self.page.set(rows.len() / rows::PAGE_SIZE);
            rows.push(entry);
        }
        drop(rows);
        self.editing.set(None);
        self.fill(None);
        self.render();
        self.explain();
    }

    fn cancel_input(self: &Rc<Self>) {
        if !self.ready() {
            return;
        }
        self.editing.set(None);
        self.fill(None);
        self.explain();
    }

    fn discard(self: &Rc<Self>) {
        if self.busy.get() || self.runtime.read_only_mode || self.has_input() {
            return;
        }
        if let Some(config) = self.source.borrow().as_ref() {
            self.draft.replace(config.entries().to_vec());
        }
        self.page.set(0);
        if self.stale.get() {
            self.refresh();
            return;
        }
        self.render();
        self.explain();
    }

    fn edit_row(self: &Rc<Self>, index: usize, remove: bool) {
        if !self.ready() {
            return;
        }
        if self.has_input() {
            self.message(
                tr(
                    self.loc,
                    "请先添加、更新或清空当前输入。",
                    "Add, update or clear the current input first.",
                ),
                false,
            );
            return;
        }
        let Some(entry) = self.draft.borrow().get(index).cloned() else {
            return;
        };
        if self
            .source
            .borrow()
            .as_ref()
            .is_none_or(|c| c.protected(&entry))
        {
            return;
        }
        if remove {
            self.draft.borrow_mut().remove(index);
            self.render();
            self.explain();
        } else {
            self.editing.set(Some(index));
            self.fill(Some(&entry));
            if let Some(builder) = self.ui.builder.upgrade() {
                set_disclosure_expanded(&builder, true);
            }
            if let Some(ip) = self.ui.address.upgrade() {
                ip.grab_focus();
            }
            self.message(
                tr(
                    self.loc,
                    "更新映射可加入草稿，清空输入可取消本次编辑。",
                    "Update the draft or clear the input to cancel this edit.",
                ),
                false,
            );
        }
    }
}
