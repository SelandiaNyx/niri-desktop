//! Window-owned wallpaper edit state. A locale rebuild can replace the
//! widgets while a save is under way. Only the current view sees completion.
//! Each new view receives a separate draft so detached controls cannot write
//! through a stale shared pointer. The Shell owns all renderer operations.

mod bar;
mod transaction;
mod workspace;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod mapped_tests;

use super::{WallpaperDomainShared, selection};
use niridesk_design::tr;
use niridesk_ipc::{WallpaperResult, protocol::WallpaperIntent};
use niridesk_sys::wallpaper_engine::{WallpaperDocument, WallpaperStateFile};
use std::{cell::{Cell,RefCell},rc::{Rc, Weak},time::Duration};

pub(super) use transaction::Change;
pub(super) use workspace::mount;
use transaction::{Feedback, Outcome, Task};
use workspace::Workspace;

pub(crate) struct Editor {
    document: RefCell<Option<WallpaperDocument>>,
    draft: RefCell<Rc<RefCell<WallpaperStateFile>>>,
    current: RefCell<Weak<Workspace>>,
    outputs: RefCell<Vec<String>>,
    dirty: Cell<Option<Change>>,
    status: Cell<Feedback>,
    submitting: Cell<bool>,
    debounce: RefCell<Option<glib::SourceId>>,
    generation: Cell<u64>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        if let Some(timer) = self.debounce.get_mut().take() {
            timer.remove();
        }
    }
}

impl Editor {
    pub(crate) fn new(document: Option<WallpaperDocument>, state: &WallpaperStateFile) -> Self {
        let status = if document.is_some() { Feedback::Ready } else { Feedback::Unreadable };
        Self {
            document: RefCell::new(document),
            draft: RefCell::new(Rc::new(RefCell::new(state.clone()))),
            current: RefCell::new(Weak::new()),
            outputs: RefCell::new(Vec::new()),
            dirty: Cell::new(None), status: Cell::new(status),
            submitting: Cell::new(false), debounce: RefCell::new(None),
            generation: Cell::new(0),
        }
    }

    fn view(&self) -> Option<Rc<Workspace>> {
        self.current.borrow().upgrade().filter(|view| view.attached())
    }

    fn cancel_debounce(&self) {
        if let Some(timer) = super::shared::take_slot(&self.debounce) {
            timer.remove();
        }
    }

    fn next(&self) -> u64 {
        let value = self.generation.get().wrapping_add(1);
        self.generation.set(value);
        value
    }

    fn queue(self: &Rc<Self>, change: Change) {
        let Some(view) = self.view() else { return };
        if view.runtime.read_only_mode || self.submitting.get() || self.document.borrow().is_none() {
            return;
        }
        if matches!(self.status.get(), Feedback::MissingSources(_)) {
            self.status.set(Feedback::Ready);
        }
        let version = self.next();
        self.cancel_debounce();
        let change = change.max(self.dirty.get().unwrap_or(Change::Catalog));
        let no_change = self.document.borrow().as_ref()
            .is_some_and(|doc| doc.values() == &*self.draft.borrow().borrow());
        self.dirty.set((!no_change).then_some(change));
        view.refresh_bar();
        // Changing several monitors is a single explicit operation. Never
        // install a partially edited layout when the first row changes.
        if no_change || change == Change::Layout || matches!(self.status.get(), Feedback::Conflict | Feedback::Unreadable) {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(260), move || {
            if let Some(editor) = weak.upgrade()
                && editor.generation.get() == version
            {
                editor.debounce.borrow_mut().take();
                editor.save();
            }
        });
        *self.debounce.borrow_mut() = Some(id);
    }

    fn save(self: &Rc<Self>) {
        let task = match self.dirty.get() {
            Some(impact) => Task::Save(Box::new(self.draft.borrow().borrow().clone()), impact),
            None => Task::Apply,
        };
        self.start(task, None);
    }

    fn start(self: &Rc<Self>, task: Task, done: Option<Completion>) {
        let Some(view) = self.view() else { return };
        let runtime = &view.runtime;
        if runtime.read_only_mode || runtime.gallery || self.submitting.replace(true) { return; }
        self.cancel_debounce();
        let generation = self.next();
        view.refresh_bar();
        let socket = runtime.socket_path.clone();
        let source = self.document.borrow().clone();
        let weak = Rc::downgrade(self);
        // This is a window-scoped transaction. A view-scoped callback could
        // disappear between disk commit and receipt during cold hydration.
        let outputs = transaction::Topology::new(runtime.niri.clone(), self.outputs.borrow().clone());
        runtime.spawn_on_main(transaction::run(socket, source, task, outputs), move |outcome| {
            let Some(editor) = weak.upgrade() else { return };
            if editor.generation.get() != generation { return; }
            editor.finish(outcome, done);
        });
    }

    fn finish(&self, outcome: Outcome, done: Option<Completion>) {
        let status = outcome.feedback;
        if let Some(document) = outcome.document {
            *self.draft.borrow().borrow_mut() = document.values().clone();
            *self.document.borrow_mut() = Some(document);
            self.dirty.set(None);
        }
        self.status.set(status);
        self.submitting.set(false);
        if let Some(view) = self.view() {
            if outcome.rebuild {
                view.rebuild();
            } else if matches!(status, Feedback::Applied(_)) {
                view.presented();
            }
            view.refresh_bar();
        }
        if let Some(done) = done {
            let result = match status {
                Feedback::Applied(_) => WallpaperResult::Accepted,
                Feedback::Rejected(error) | Feedback::Pending(error) => error,
                Feedback::Unreadable | Feedback::Conflict => WallpaperResult::Preferences,
                _ => WallpaperResult::Unconfirmed,
            };
            done(result);
        }
    }
}

type Completion = Box<dyn FnOnce(WallpaperResult)>;

impl WallpaperDomainShared {
    pub(super) fn current_editor(&self) -> bool {
        Rc::ptr_eq(&self.wp_state, &self.editor.draft.borrow())
    }

    pub(super) fn observe_outputs(&self, displays: &[niridesk_sys::NiriOutput]) {
        if !self.current_editor() { return; }
        let mut names = displays.iter().map(|out| out.name.clone()).collect::<Vec<_>>();
        names.sort_unstable();
        *self.editor.outputs.borrow_mut() = names;
    }

    pub(super) fn changed(&self, change: Change) {
        if self.current_editor() {
            self.editor.queue(change);
        }
    }

    pub(super) fn choose(&self, intent: WallpaperIntent, done: Completion) {
        if !self.current_editor() { return; }
        let Some(view) = self.editor.view() else { return; };
        let loc = view.loc;
        if self.editor.dirty.get().is_some() {
            view.coord.toast(tr(loc,
                "请先保存当前修改，或重新载入已保存的设置。",
                "Save your edits or reload the saved settings first."));
        } else if self.editor.submitting.get() {
            view.coord.toast(tr(loc, "请稍候，正在应用设置。", "Please wait while settings are applied."));
        } else if self.editor.document.borrow().is_none() {
            view.coord.toast(selection::label(WallpaperResult::Preferences, loc));
        } else {
            self.editor.start(Task::Select(intent), Some(done));
        }
    }
}
