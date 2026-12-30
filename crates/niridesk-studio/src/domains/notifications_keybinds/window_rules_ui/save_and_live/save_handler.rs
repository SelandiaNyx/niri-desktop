//! One editor per custom-window-rules card. Rows and draft saves use the same
//! reviewed ConfigDocument and generation. No I/O on GTK, no forced reload,
//! and no automatic retry after a stale approval or uncertain write.

mod wiring;
pub(in super::super) use wiring::wire_rules_load_and_save;
#[cfg(test)]
mod tests;

use super::{
    super::{composer_ui::RulesComposerUi, rules_list::Rows},
    review,
    save_form::{WeakSaveFormHandles, build_validated_candidate},
};
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use libadwaita::{AlertDialog, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::window_rules::{Change, CustomWindowRule, Issue, Mutation, Snapshot};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Copy)]
struct Request {
    ticket: u64,
    draft: u64,
    submit_form: bool,
}

pub(in super::super) struct Editor {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    generation: u64,
    ticket: Cell<u64>,
    draft: Cell<u64>,
    busy: Rc<Cell<bool>>,
    loading: Rc<Cell<bool>>,
    editing: Rc<RefCell<Option<String>>>,
    /// The row that filled the form, independent of later refreshes. Never
    /// silently rebase a draft onto a different rule with the same id.
    original: RefCell<Option<CustomWindowRule>>,
    reset: Rc<dyn Fn()>,
    validate: Rc<dyn Fn()>,
    form: WeakSaveFormHandles,
    rows: Rows,
    source: RefCell<Option<Arc<Snapshot>>>,
    dialog: glib::WeakRef<AlertDialog>,
    builder: glib::WeakRef<gtk4::Box>,
    toolbar: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    undo: glib::WeakRef<gtk4::Button>,
}

impl Editor {
    pub(in super::super) fn loc(&self) -> UiLocale {
        self.loc
    }

    pub(in super::super) fn ticket(&self) -> u64 {
        self.ticket.get()
    }

    fn active(&self) -> bool {
        !self.runtime.read_only_mode
            && self.generation == self.coord.generation()
            && self.status.upgrade().is_some_and(|w| w.is_mapped())
    }

    pub(in super::super) fn ready(&self, ticket: u64) -> bool {
        self.ticket() == ticket
            && !self.busy.get()
            && self.active()
            && self.source.borrow().is_some()
    }

    pub(in super::super) fn edit(&self, rule: &CustomWindowRule) {
        self.editing.replace(Some(rule.id.clone()));
        self.original.replace(Some(rule.clone()));
    }

    fn matches_edit(&self, source: &Snapshot) -> bool {
        let editing = self.editing.borrow();
        let Some(id) = editing.as_ref() else {
            return true;
        };
        let original = self.original.borrow();
        original
            .as_ref()
            .is_some_and(|row| row.id == *id && source.rows().contains(row))
    }

    fn message(&self, message: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(message);
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
        }
    }

    fn sensitive(&self, enabled: bool) {
        self.busy.set(!enabled);
        for weak in [&self.builder, &self.toolbar] {
            if let Some(widget) = weak.upgrade() {
                widget.set_sensitive(enabled);
            }
        }
        self.rows.ready(enabled);
        (self.validate)();
    }

    fn start(&self, text: &str) -> Option<u64> {
        if self.busy.get() || !self.active() {
            return None;
        }
        let ticket = self.ticket().wrapping_add(1);
        self.ticket.set(ticket);
        self.sensitive(false);
        self.message(text, false);
        Some(ticket)
    }

    fn finish(self: &Rc<Self>, message: &str, error: bool) {
        // A cancelled switch request may have moved GTK's visual thumb.
        // Restore it from the authoritative rows, retiring the old buttons.
        let source = self.source.borrow().clone();
        self.loading.set(source.is_none());
        self.rows.render(self, source.as_deref());
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(source.as_ref().is_some_and(|s| s.can_undo()));
        }
        self.sensitive(true);
        self.message(message, error);
    }

    fn current(self: &Rc<Self>, ticket: u64) -> bool {
        if ticket == self.ticket() && self.active() {
            return true;
        }
        // Unmap retired this request, including a possibly completed save.
        // If remapped during the job, perform only a fresh read.
        self.sensitive(true);
        if self.active() {
            self.load();
        }
        false
    }

    fn load(self: &Rc<Self>) {
        let Some(ticket) = self.start(tr(self.loc, "正在核对规则…", "Checking rules…"))
        else {
            return;
        };
        self.loading.set(true);
        let manager = self.runtime.config_mgr.clone();
        let editor = self.clone();
        self.coord.spawn_scoped(&self.runtime,
            async move { Snapshot::open(&manager).await },
            move |result| {
                if !editor.current(ticket) { return; }
                let loc = editor.loc;
                match result {
                    Ok(source) => {
                        let same = editor.matches_edit(&source);
                        editor.source.replace(Some(Arc::new(source)));
                        if same {
                            editor.finish(tr(loc,
                                "按文件顺序显示受管规则。其他手写规则也可能影响窗口。",
                                "Managed rules appear in file order. Other rules may also affect windows."), false);
                        } else {
                            editor.stale_form();
                        }
                    }
                    Err(issue) => {
                        editor.source.take();
                        editor.finish(review::issue(loc, issue), true);
                    }
                }
            });
    }

    fn stale_form(self: &Rc<Self>) {
        self.finish(tr(self.loc, "原规则已变化。草稿已保留，请重新选择规则或取消编辑。",
            "The original rule changed. Your draft was kept. Select the rule again or cancel editing."), true);
    }

    fn submit(self: &Rc<Self>) {
        if !self.ready(self.ticket()) {
            return;
        }
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        if !self.matches_edit(&source) {
            self.stale_form();
            return;
        }
        let Some(form) = self.form.upgrade() else {
            return;
        };
        let editing = self.editing.borrow().clone();
        let Some(row) = build_validated_candidate(
            &form,
            source.rows(),
            editing.as_deref(),
            &self.coord,
            self.loc,
        ) else {
            return;
        };
        self.mutate(if editing.is_some() {
            Mutation::Update(row)
        } else {
            Mutation::Add(row)
        });
    }

    pub(in super::super) fn mutate(self: &Rc<Self>, mutation: Mutation) {
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        let Some(ticket) = self.start(tr(self.loc, "正在校验规则…", "Validating rule…"))
        else {
            return;
        };
        let request = Request {
            ticket,
            draft: self.draft.get(),
            submit_form: matches!(mutation, Mutation::Add(_) | Mutation::Update(_)),
        };
        if !self.eligible(request) {
            return;
        }
        let editor = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { source.prepare(mutation).await },
            move |result| {
                if !editor.eligible(request) {
                    return;
                }
                match result {
                    Ok(change) => editor.confirm(request, change, false),
                    Err(issue) => {
                        if matches!(issue, Issue::Changed | Issue::Unverified | Issue::Protected) {
                            editor.source.take();
                        }
                        editor.finish(review::issue(editor.loc, issue), issue != Issue::NoChange);
                    }
                }
            },
        );
    }

    fn eligible(self: &Rc<Self>, request: Request) -> bool {
        if !self.current(request.ticket) {
            return false;
        }
        if self.coord.editor_dirty.get() {
            self.finish(
                tr(
                    self.loc,
                    "请先处理配置编辑器中尚未保存的更改。",
                    "Finish the unsaved changes in the config editor first.",
                ),
                true,
            );
            return false;
        }
        if self.draft.get() != request.draft {
            self.finish(
                tr(
                    self.loc,
                    "草稿已变化，请重新检查。",
                    "The draft changed. Review again.",
                ),
                true,
            );
            return false;
        }
        true
    }

    fn confirm(self: &Rc<Self>, request: Request, change: Change, privacy: bool) {
        let Some(window) = self
            .status
            .upgrade()
            .and_then(|w| w.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.finish(review::issue(self.loc, Issue::Unverified), true);
            return;
        };
        let dialog = review::dialog(self.loc, &change, privacy);
        self.dialog.set(Some(&dialog));
        let editor = self.clone();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |choice| {
            editor.dialog.set(None);
            if !editor.eligible(request) {
                return;
            }
            if choice != "apply" {
                editor.finish(
                    tr(
                        editor.loc,
                        "已取消，文件未更改。",
                        "Cancelled. The file is unchanged.",
                    ),
                    false,
                );
            } else if change.reduces_privacy() && !privacy {
                editor.confirm(request, change, true);
            } else {
                editor.commit(request, change, privacy);
            }
        });
    }

    fn commit(self: &Rc<Self>, request: Request, change: Change, privacy: bool) {
        self.message(
            tr(
                self.loc,
                "正在保存并核对文件…",
                "Saving and verifying the file…",
            ),
            false,
        );
        let client = self.runtime.niri.clone();
        let editor = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { change.apply(client.as_ref(), privacy).await },
            move |result| {
                editor.source.take();
                if !editor.current(request.ticket) {
                    return;
                }
                match result {
                    Ok((source, observed)) => {
                        if request.submit_form && editor.draft.get() == request.draft {
                            (editor.reset)();
                            editor.original.take();
                        }
                        let same = editor.matches_edit(&source);
                        editor.source.replace(Some(Arc::new(source)));
                        let summary = review::saved(editor.loc, observed);
                        editor.coord.toast(summary);
                        if same {
                            editor.finish(summary, false);
                        } else {
                            editor.stale_form();
                        }
                    }
                    Err(issue) => editor.finish(review::issue(editor.loc, issue), true),
                }
            },
        );
    }
}
