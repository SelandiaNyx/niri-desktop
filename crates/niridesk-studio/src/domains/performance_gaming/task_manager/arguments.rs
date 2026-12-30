//! Private, opt-in launch arguments. No argument is placed in a process row,
//! tooltip, search field, clipboard or global state. Hiding the view, taking
//! an action or losing the process retires both pending and visible text.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ProcessTarget, TargetError,
    process_ctrl::{ArgumentPreview, inspect_argument_preview},
};
use tokio::sync::oneshot::error::TryRecvError;

use super::requests::{Completion, Requests};
use crate::domains::{DomainCoordinator, process_actions::target_issue, set_pointer};
use crate::runtime::StudioRuntime;

/// Weak control for action and reload closures. The toggle alone owns
/// State, which in turn has only weak references to all of its widgets.
#[derive(Clone, Default)]
pub(super) struct Preview(Weak<State>);

impl Preview {
    pub(super) fn on_reload(&self, reload: Rc<dyn Fn()>) -> Rc<dyn Fn()> {
        let preview = self.clone();
        Rc::new(move || {
            preview.hide();
            reload();
        })
    }

    pub(super) fn hide(&self) {
        if let Some(state) = self.0.upgrade() {
            state.hide();
        }
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        if let Some(state) = self.0.upgrade() {
            state.hide();
            if let Some(button) = state.toggle.upgrade() {
                button.set_sensitive(enabled);
            }
        }
    }
}

struct State {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    target: ProcessTarget,
    locale: UiLocale,
    toggle: glib::WeakRef<gtk4::ToggleButton>,
    preview: glib::WeakRef<gtk4::Label>,
    status: glib::WeakRef<gtk4::Label>,
    scroller: glib::WeakRef<gtk4::ScrolledWindow>,
    requests: Requests,
    permit: RefCell<Option<Arc<()>>>,
    exit: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(watch) = self.exit.take() {
            watch.abort();
        }
    }
}

impl State {
    fn wanted(&self) -> bool {
        self.coord.generation() == self.generation
            && !self.rt.read_only_mode
            && !self.rt.gallery
            && self.toggle.upgrade().is_some_and(|button| {
                button.is_mapped() && button.is_sensitive() && button.is_active()
            })
    }

    fn message(&self, text: &str) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    fn clear(&self) {
        self.requests.retire();
        self.permit.take();
        if let Some(watch) = self.exit.take() {
            // Aborting the GLib future drops its exit receiver. The Tokio
            // watcher then releases the pidfd even if the task stays alive.
            watch.abort();
        }
        if let Some(view) = self.scroller.upgrade() {
            view.set_visible(false);
        }
        if let Some(label) = self.preview.upgrade() {
            label.set_text("");
        }
        self.message("");
    }

    fn hide(&self) {
        if let Some(button) = self.toggle.upgrade()
            && button.is_active()
        {
            button.set_active(false);
        } else {
            self.clear();
        }
    }

    fn request(self: &Rc<Self>) {
        self.clear();
        let Some(button) = self.toggle.upgrade() else {
            return;
        };
        let loc = self.locale;
        if !self.wanted() {
            button.set_label(tr(loc, "查看启动参数", "Show launch arguments"));
            button.set_active(false);
            return;
        }
        button.set_label(tr(loc, "隐藏启动参数", "Hide launch arguments"));
        self.message(tr(loc, "读取中…", "Loading…"));
        let Some(serial) = self.requests.begin() else {
            return;
        };
        let permit = Arc::new(());
        let active = Arc::downgrade(&permit);
        self.permit.replace(Some(permit));
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            inspect_argument_preview(self.target, move || active.strong_count() != 0),
            move |result| {
                if let Some(state) = weak.upgrade() {
                    state.finish(serial, result);
                }
            },
        );
    }

    fn finish(self: &Rc<Self>, serial: u64, result: Result<ArgumentPreview, TargetError>) {
        self.permit.take();
        let completion = self.requests.finish(serial);
        if !self.wanted() {
            return;
        }
        match completion {
            Completion::Retry => return self.request(),
            Completion::Ignore => return,
            Completion::Apply => (),
        }
        let loc = self.locale;
        let ArgumentPreview {
            text,
            truncated,
            mut exited,
        } = match result {
            Err(issue) => return self.message(target_issue(loc, &issue)),
            Ok(preview) => preview,
        };
        if !matches!(exited.try_recv(), Err(TryRecvError::Empty)) {
            return self.hide();
        }
        let (Some(label), Some(view)) = (self.preview.upgrade(), self.scroller.upgrade()) else {
            return;
        };
        self.message(if truncated {
            tr(
                loc,
                "参数较长，仅预览前 4096 字节。",
                "Long arguments. Showing only the first 4,096 bytes.",
            )
        } else if text.is_empty() {
            tr(
                loc,
                "没有可显示的启动参数。",
                "No launch arguments to display.",
            )
        } else {
            ""
        });
        label.set_text(&text);
        view.set_visible(!text.is_empty());

        // Only the exit notification crosses this await. Never retain the
        // text or the whole popover in the source waiting for process exit.
        let weak = Rc::downgrade(self);
        let watch = glib::spawn_future_local(async move {
            let _ = exited.await;
            if let Some(state) = weak.upgrade()
                && state.requests.current(serial)
            {
                state.exit.take();
                state.hide();
            }
        });
        self.exit.replace(Some(watch));
    }
}

pub(super) fn append_preview(
    card: &gtk4::Box,
    target: ProcessTarget,
    runtime: &StudioRuntime,
    coordinator: &DomainCoordinator,
    locale: UiLocale,
) -> Preview {
    if runtime.read_only_mode || runtime.gallery {
        return Preview::default();
    }

    let toggle =
        gtk4::ToggleButton::with_label(tr(locale, "查看启动参数", "Show launch arguments"));
    toggle.add_css_class("nd-pill-btn");
    toggle.set_halign(gtk4::Align::Start);
    set_pointer(&toggle);

    let warning = gtk4::Label::new(Some(tr(
        locale,
        "参数可能含密码或令牌。共享屏幕时请勿展开。",
        "Arguments may contain passwords or tokens. Keep hidden while sharing your screen.",
    )));
    let status = gtk4::Label::new(None);
    for caption in [&warning, &status] {
        caption.add_css_class("nd-caption");
        caption.set_xalign(0.0);
        caption.set_wrap(true);
        caption.set_max_width_chars(40);
    }
    status.set_visible(false);

    let preview = gtk4::Label::new(None);
    preview.add_css_class("nd-user-content");
    preview.set_xalign(0.0);
    preview.set_wrap(true);
    preview.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    preview.set_max_width_chars(40);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(144)
        .child(&preview)
        .visible(false)
        .build();
    card.append(&warning);
    card.append(&toggle);
    card.append(&status);
    card.append(&scroller);

    let state = Rc::new(State {
        rt: runtime.clone(),
        coord: coordinator.clone(),
        generation: coordinator.generation(),
        target,
        locale,
        toggle: toggle.downgrade(),
        preview: preview.downgrade(),
        status: status.downgrade(),
        scroller: scroller.downgrade(),
        requests: Requests::default(),
        permit: RefCell::default(),
        exit: RefCell::default(),
    });
    let weak = Preview(Rc::downgrade(&state));
    toggle.connect_toggled(move |_| state.request());
    toggle.connect_unmap(|button| button.set_active(false));
    weak
}
