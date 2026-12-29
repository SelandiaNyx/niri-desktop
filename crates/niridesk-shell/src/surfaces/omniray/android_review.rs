//! In-window Android launch review for Omni-Ray. No dialog surface, event
//! polling, hardware discovery or process execution here. Closing the launcher
//! drops the single-use response and invalidates outstanding session checks.
//! The fixed identity comes from the exported desktop entry, never its display
//! label. It is checked again against the session by the launch worker.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, WaydroidAppInfo, WaydroidMode};
use tokio::sync::oneshot;

use super::sanitize::sanitize_single_line;

pub(crate) struct Review {
    stack: gtk4::Stack,
    original: gtk4::Box,
    entry: gtk4::Entry,
    current: RefCell<Option<Rc<Page>>>,
}

struct Page {
    token: u64,
    loc: UiLocale,
    view: gtk4::Box,
    text: gtk4::Label,
    accept: gtk4::Button,
    cancel: gtk4::Button,
    ready: Cell<bool>,
    response: Cell<Option<oneshot::Sender<()>>>,
}

fn warning(mode: WaydroidMode, loc: UiLocale) -> Option<&'static str> {
    Some(match mode {
        WaydroidMode::Idle => tr(
            loc,
            "这会为你启动安卓会话。关闭应用后，会话可能继续运行。",
            "A new Android session may keep running after you close the app.",
        ),
        WaydroidMode::Frozen => tr(
            loc,
            "这会唤醒已暂停的安卓会话，其他安卓应用也会恢复运行。",
            "Resuming this Android session also resumes the other Android apps.",
        ),
        WaydroidMode::Running => tr(
            loc,
            "将请求当前安卓会话打开此应用。会话发生变化时会取消请求。",
            "The app will open in this Android session. A session change cancels the request.",
        ),
        _ => return None,
    })
}

fn details(text: &str, user_content: bool) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(48);
    label.set_justify(gtk4::Justification::Center);
    if user_content {
        label.add_css_class("nd-user-content");
    } else {
        label.add_css_class("nd-caption");
    }
    label
}

impl Page {
    fn new(
        loc: UiLocale,
        token: u64,
        app: &DesktopAppEntry,
        response: oneshot::Sender<()>,
    ) -> Rc<Self> {
        let view = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        view.add_css_class("nd-omniray");
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        body.set_halign(gtk4::Align::Center);
        body.set_valign(gtk4::Align::Center);
        body.set_vexpand(true);
        let title = gtk4::Label::new(Some(tr(loc, "启动安卓应用？", "Launch Android app?")));
        let name = sanitize_single_line(app.localized_name(loc.as_code()));
        let id = WaydroidAppInfo::from_desktop(app, loc.as_code())
            .map_or_else(|| "Waydroid".to_string(), |a| a.package_name);
        let identity = details(&name.chars().take(80).collect::<String>(), true);
        identity.set_lines(2);
        identity.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let package = details(&id, true);
        let text = details(
            tr(loc, "正在核对安卓会话…", "Checking the Android session…"),
            false,
        );
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        actions.set_halign(gtk4::Align::Center);
        let cancel = gtk4::Button::with_label(tr(loc, "取消", "Cancel"));
        let accept = gtk4::Button::with_label(tr(loc, "启动", "Launch"));
        for button in [&cancel, &accept] {
            button.add_css_class("nd-action-btn");
            actions.append(button);
        }
        accept.set_sensitive(false);
        for label in [&title, &identity, &package, &text] {
            body.append(label);
        }
        body.append(&actions);
        view.append(&body);
        Rc::new(Self {
            token,
            loc,
            view,
            text,
            accept,
            cancel,
            ready: Cell::new(false),
            response: Cell::new(Some(response)),
        })
    }
}

impl Review {
    pub(super) fn attach(
        window: &gtk4::ApplicationWindow,
        revealer: &gtk4::Revealer,
        card: &gtk4::Box,
        entry: &gtk4::Entry,
    ) -> Rc<Self> {
        let stack = gtk4::Stack::new();
        stack.add_child(card);
        revealer.set_child(Some(&stack));
        let state = Rc::new(Self {
            stack,
            original: card.clone(),
            entry: entry.clone(),
            current: RefCell::new(None),
        });
        let weak = Rc::downgrade(&state);
        window.connect_unmap(move |_| {
            if let Some(state) = weak.upgrade() {
                state.dismiss(false);
            }
        });
        state
    }

    pub(crate) fn pending(&self) -> bool {
        self.current.borrow().is_some()
    }

    pub(crate) fn begin(
        self: &Rc<Self>,
        token: u64,
        loc: UiLocale,
        app: &DesktopAppEntry,
    ) -> Option<oneshot::Receiver<()>> {
        if self.pending() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        let page = Page::new(loc, token, app, tx);
        let weak = Rc::downgrade(self);
        page.cancel.connect_clicked(move |_| {
            if let Some(review) = weak.upgrade() {
                review.dismiss_if(token, true);
            }
        });
        let weak = Rc::downgrade(self);
        page.accept.connect_clicked(move |_| {
            if let Some(review) = weak.upgrade() {
                review.accept(token);
            }
        });
        let esc = gtk4::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        esc.connect_key_pressed(move |_, key, _, _| {
            if key == gdk4::Key::Escape
                && let Some(review) = weak.upgrade()
            {
                review.dismiss_if(token, true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        page.view.add_controller(esc);
        *self.current.borrow_mut() = Some(page.clone());
        self.stack.add_child(&page.view);
        self.original.set_sensitive(false);
        self.stack.set_visible_child(&page.view);
        let _ = page.cancel.grab_focus();
        Some(rx)
    }

    fn page(&self, token: u64) -> Option<Rc<Page>> {
        self.current
            .borrow()
            .as_ref()
            .filter(|p| p.token == token)
            .cloned()
    }

    pub(crate) fn ready(&self, token: u64, mode: WaydroidMode) -> bool {
        let Some(page) = self.page(token) else {
            return false;
        };
        let Some(text) = warning(mode, page.loc) else {
            return false;
        };
        page.text.set_text(text);
        page.ready.set(true);
        page.accept.set_sensitive(true);
        true
    }

    fn accept(&self, token: u64) {
        if let Some(page) = self.page(token)
            && page.ready.replace(false)
            && let Some(response) = page.response.take()
        {
            page.accept.set_sensitive(false);
            let _ = response.send(());
        }
    }

    pub(crate) fn dismiss_if(&self, token: u64, focus: bool) -> bool {
        if self.page(token).is_none() {
            return false;
        }
        self.dismiss(focus);
        true
    }

    pub(crate) fn dismiss(&self, focus: bool) {
        // Release the borrow before GTK emits synchronous visibility signals.
        let old = self.current.borrow_mut().take();
        if let Some(page) = old {
            page.response.take();
            self.original.set_sensitive(true);
            self.stack.set_visible_child(&self.original);
            self.stack.remove(&page.view);
            if focus {
                let _ = self.entry.grab_focus();
            }
        }
    }
}
#[cfg(test)]
mod tests;
