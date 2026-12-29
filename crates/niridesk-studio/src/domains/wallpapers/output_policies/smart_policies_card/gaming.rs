//! The two game-only wallpaper flags share performance.json, but do
//! not own the active power profile or any other wallpaper preference.
//! Keep only the latest reviewed document and hide cross-panel undo.

use crate::{
    domains::{DomainCoordinator, make_pill_button},
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::PerformanceWallpaper;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

enum Action {
    Read,
    Set(PerformanceWallpaper, bool, bool),
    Undo(PerformanceWallpaper),
}

impl Action {
    async fn run(self, socket: std::path::PathBuf) -> (Option<PerformanceWallpaper>, bool) {
        let read = matches!(self, Self::Read);
        let result = tokio::task::spawn_blocking(move || match self {
            Self::Read => PerformanceWallpaper::inspect(),
            Self::Set(doc, pause, mute) => doc.set(pause, mute),
            Self::Undo(doc) => doc.undo(),
        })
        .await
        .ok()
        .and_then(Result::ok);
        // A reload reply confirms the daemon read preferences, not
        // that a particular wallpaper is currently playing.
        let live = result.is_some()
            && !read
            && matches!(
                IpcClient::send_oneshot_with_timeout(
                    &socket, DaemonRequest::ReloadPerformancePolicy, Duration::from_secs(4),
                ).await,
                Ok(DaemonResponse::Ack { message }) if message == "performance_reloaded"
            );
        (result, live)
    }
}

struct Editor {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    row: glib::WeakRef<gtk4::Box>,
    pause: glib::WeakRef<gtk4::Switch>,
    mute: glib::WeakRef<gtk4::Switch>,
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    reviewed: RefCell<Option<PerformanceWallpaper>>,
    busy: Cell<bool>,
    updating: Cell<bool>,
    generation: Cell<u64>,
}

pub(super) fn wire(
    body: &gtk4::Box,
    pause: &gtk4::Switch,
    mute: &gtk4::Switch,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    pause.set_sensitive(false);
    mute.set_sensitive(false);
    if runtime.read_only_mode {
        return;
    }
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let refresh = make_pill_button(tr(loc, "刷新游戏偏好", "Refresh game settings"), false);
    let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo.set_visible(false);
    let status = gtk4::Label::new(None);
    status.add_css_class("nd-caption");
    status.set_wrap(true);
    status.set_xalign(0.0);
    status.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    status.set_visible(false);
    row.append(&refresh);
    row.append(&undo);
    body.append(&row);
    body.append(&status);
    let editor = Rc::new(Editor {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        row: row.downgrade(),
        pause: pause.downgrade(),
        mute: mute.downgrade(),
        refresh: refresh.downgrade(),
        undo: undo.downgrade(),
        status,
        reviewed: RefCell::new(None),
        busy: Cell::new(false),
        updating: Cell::new(false),
        generation: Cell::new(0),
    });
    let owner = editor.clone();
    row.connect_map(move |_| owner.start(Action::Read));
    let weak = Rc::downgrade(&editor);
    row.connect_unmap(move |_| {
        if let Some(editor) = weak.upgrade() {
            editor.protect();
        }
    });
    let weak = Rc::downgrade(&editor);
    refresh.connect_clicked(move |_| {
        if let Some(editor) = weak.upgrade() {
            editor.start(Action::Read);
        }
    });
    let weak = Rc::downgrade(&editor);
    undo.connect_clicked(move |_| {
        let Some(editor) = weak.upgrade() else {
            return;
        };
        let prior = editor.reviewed.borrow().clone();
        if let Some(doc) = prior
            && doc.undo_flags().is_some()
        {
            editor.start(Action::Undo(doc));
        }
    });
    for (switch, is_pause) in [(pause, true), (mute, false)] {
        let weak = Rc::downgrade(&editor);
        switch.connect_state_set(move |_, value| {
            let Some(editor) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            if editor.updating.get() {
                return glib::Propagation::Proceed;
            }
            let prior = editor.reviewed.borrow().clone();
            if let Some(doc) = prior {
                let (pause, mute) = doc.flags();
                editor.mark(pause, mute);
                let next = if is_pause {
                    (value, mute)
                } else {
                    (pause, value)
                };
                if next != (pause, mute) {
                    editor.start(Action::Set(doc, next.0, next.1));
                }
            }
            glib::Propagation::Stop
        });
    }
}

impl Editor {
    fn protect(&self) {
        self.reviewed.borrow_mut().take();
        self.generation.set(self.generation.get().wrapping_add(1));
        for weak in [&self.pause, &self.mute] {
            if let Some(sw) = weak.upgrade() {
                sw.set_sensitive(false);
            }
        }
        if let Some(button) = self.undo.upgrade() {
            button.set_visible(false);
        }
    }

    fn mark(&self, pause: bool, mute: bool) {
        self.updating.set(true);
        for (weak, value) in [(&self.pause, pause), (&self.mute, mute)] {
            if let Some(sw) = weak.upgrade() {
                sw.set_active(value);
                sw.set_state(value);
            }
        }
        self.updating.set(false);
    }

    fn show(&self, review: PerformanceWallpaper) {
        let (pause, mute) = review.flags();
        self.mark(pause, mute);
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(review.undo_flags().is_some());
            undo.set_tooltip_text(
                review
                    .undo_flags()
                    .map(|(pause, mute)| {
                        let on = tr(self.loc, "开启", "on");
                        let off = tr(self.loc, "关闭", "off");
                        let pause = if pause { on } else { off };
                        let mute = if mute { on } else { off };
                        match self.loc {
                            UiLocale::ZhCn => format!("恢复游戏暂停{pause}，静音{mute}"),
                            UiLocale::EnUs => format!("Restore gaming pause {pause}, mute {mute}"),
                        }
                    })
                    .as_deref(),
            );
        }
        self.reviewed.replace(Some(review));
        for weak in [&self.pause, &self.mute] {
            if let Some(sw) = weak.upgrade() {
                sw.set_sensitive(true);
            }
        }
    }

    fn visible(&self) -> bool {
        self.row.upgrade().is_some_and(|r| r.is_mapped())
    }

    fn start(self: &Rc<Self>, action: Action) {
        if !self.visible() || self.runtime.read_only_mode || self.busy.replace(true) {
            return;
        }
        self.protect();
        let generation = self.generation.get();
        let ui = self.coord.generation();
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(false);
        }
        self.status.set_visible(false);
        let socket = self.runtime.socket_path.clone();
        let weak = Rc::downgrade(self);
        let read = matches!(action, Action::Read);
        self.runtime.spawn_on_main(action.run(socket), move |(review, live)| {
            let Some(editor) = weak.upgrade() else { return; };
            editor.busy.set(false);
            if let Some(refresh) = editor.refresh.upgrade() { refresh.set_sensitive(true); }
            if editor.coord.generation() != ui || !editor.visible() { return; }
            if editor.generation.get() != generation {
                editor.start(Action::Read);
                return;
            }
            let message = if let Some(review) = review {
                editor.show(review);
                if read { return; }
                if live {
                    tr(editor.loc,
                        "游戏壁纸偏好已保存并重新读取。",
                        "Gaming wallpaper settings saved and reloaded.",
                    )
                } else {
                    tr(editor.loc,
                        "已保存偏好，尚未确认桌面服务重新读取。",
                        "Preferences saved. The desktop service has not confirmed reloading.",
                    )
                }
            } else {
                tr(editor.loc,
                    "游戏偏好已改变或无法安全访问，请刷新后核对。",
                    "Gaming settings changed or could not be accessed safely. Refresh to review.",
                )
            };
            editor.status.set_text(message);
            editor.status.set_visible(true);
        });
    }
}
