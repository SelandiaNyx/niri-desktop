//! Shared file controls for the two existing audio cards. Every control
//! holds its own revision and generation. Widget captures are weak and
//! no file read, probe or command is performed on the GTK thread.

mod dialog;
#[cfg(test)]
mod tests;

use super::{build_icon_pill, set_switch_pointer};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    EchoCancelOptions, SystemOpsError,
    audio_guard::{AudioDocument, AudioEdit, AudioSetting, AudioTarget},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Card-specific optional controls. Loading a document updates the fields.
/// Closing a review, or refusing a write, never replaces a draft.
pub(super) trait Extras {
    fn load(&self, _file: Option<&AudioDocument>) {}
    fn sensitive(&self, _editable: bool) {}
    fn options(&self) -> Option<EchoCancelOptions> {
        None
    }
    fn inspect(&self, _manual: bool) {}
}

impl Extras for () {}

pub(super) struct Controls {
    pub switch: gtk4::Switch,
    pub refresh: gtk4::Button,
    pub undo: gtk4::Button,
    pub badge: gtk4::Label,
}

impl Controls {
    pub fn new(target: AudioTarget, loc: UiLocale) -> Self {
        let label = match target {
            AudioTarget::Usb => tr(loc, "USB 音频缓冲规则", "USB audio headroom"),
            AudioTarget::Pulse => tr(loc, "PulseAudio 缓冲下限", "PulseAudio minimum buffer"),
            AudioTarget::Echo => tr(
                loc,
                "降噪与回声消除",
                "Noise suppression and echo cancellation",
            ),
        };
        let switch = gtk4::Switch::new();
        set_switch_pointer(&switch);
        switch.set_valign(gtk4::Align::Center);
        switch.update_property(&[gtk4::accessible::Property::Label(label)]);
        let refresh = build_icon_pill(
            "view-refresh-symbolic",
            "view-refresh-symbolic",
            tr(
                loc,
                "重新读取设置并检查设备",
                "Reload the settings and check devices",
            ),
        );
        let undo = build_icon_pill(
            "edit-undo-symbolic",
            "edit-undo-symbolic",
            tr(loc, "查看并撤销上次更改", "Review and undo the last change"),
        );
        let badge = gtk4::Label::new(None);
        badge.add_css_class("nd-badge");
        Self {
            switch,
            refresh,
            undo,
            badge,
        }
    }

    pub fn append(&self, row: &gtk4::Box) {
        row.append(&self.badge);
        row.append(&self.refresh);
        row.append(&self.undo);
        row.append(&self.switch);
    }

    pub fn bind(
        &self,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
        target: AudioTarget,
        extras: impl Extras + 'static,
        save: Option<&gtk4::Button>,
    ) {
        let session = Rc::new(Session {
            target,
            loc,
            coord: coord.clone(),
            runtime: runtime.clone(),
            switch: self.switch.downgrade(),
            badge: self.badge.downgrade(),
            refresh: self.refresh.downgrade(),
            undo: self.undo.downgrade(),
            save: save.map(ObjectExt::downgrade),
            extras: Box::new(extras),
            file: RefCell::new(None),
            busy: Cell::new(false),
            rendering: Cell::new(false),
            generation: Cell::new(0),
        });
        if runtime.read_only_mode {
            session.sensitive();
            set_badge_state(&self.badge, BadgeKind::Neutral, tr(loc, "预览", "Preview"));
            return;
        }
        let context = Rc::clone(&session);
        self.refresh.connect_clicked(move |_| context.reload(true));
        let context = Rc::clone(&session);
        self.undo
            .connect_clicked(move |_| context.review(AudioEdit::Undo));
        if let Some(save) = save {
            let context = Rc::clone(&session);
            save.connect_clicked(move |_| {
                if let Some(opts) = context.extras.options() {
                    context.review(AudioEdit::Echo(opts));
                }
            });
        }
        let context = Rc::clone(&session);
        self.switch.connect_state_set(move |_, active| {
            if context.rendering.get() {
                return glib::Propagation::Proceed;
            }
            let edit = if !active {
                Some(AudioEdit::Disable)
            } else {
                match target {
                    AudioTarget::Usb => Some(AudioEdit::EnableUsb),
                    AudioTarget::Pulse => Some(AudioEdit::EnablePulse),
                    AudioTarget::Echo => context.extras.options().map(AudioEdit::Echo),
                }
            };
            if let Some(edit) = edit {
                context.review(edit);
            }
            glib::Propagation::Stop
        });
        session.reload(false);
    }
}

struct Session {
    target: AudioTarget,
    loc: UiLocale,
    coord: DomainCoordinator,
    runtime: StudioRuntime,
    switch: glib::WeakRef<gtk4::Switch>,
    badge: glib::WeakRef<gtk4::Label>,
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    save: Option<glib::WeakRef<gtk4::Button>>,
    extras: Box<dyn Extras>,
    file: RefCell<Option<AudioDocument>>,
    busy: Cell<bool>,
    rendering: Cell<bool>,
    generation: Cell<u64>,
}

fn badge(state: Option<AudioSetting>, loc: UiLocale) -> (BadgeKind, &'static str) {
    match state {
        None => (BadgeKind::Warn, tr(loc, "不可用", "Unavailable")),
        Some(AudioSetting::Custom) => (BadgeKind::Warn, tr(loc, "自定义", "Custom")),
        Some(AudioSetting::Absent) => (BadgeKind::Neutral, tr(loc, "未配置", "Unset")),
        Some(AudioSetting::Disabled) => (BadgeKind::Neutral, tr(loc, "已停用", "Off")),
        Some(_) => (BadgeKind::Accent, tr(loc, "已配置", "Configured")),
    }
}

impl Session {
    fn sensitive(&self) {
        let file = self.file.borrow();
        let ready = !self.runtime.read_only_mode && !self.busy.get();
        let editable = ready && file.as_ref().is_some_and(AudioDocument::editable);
        if let Some(w) = self.switch.upgrade() {
            w.set_sensitive(editable);
        }
        if let Some(w) = self.refresh.upgrade() {
            w.set_sensitive(ready);
        }
        if let Some(w) = self.undo.upgrade() {
            w.set_sensitive(ready && file.as_ref().is_some_and(AudioDocument::can_undo));
        }
        if let Some(w) = self.save.as_ref().and_then(glib::WeakRef::upgrade) {
            w.set_sensitive(editable);
        }
        self.extras.sensitive(editable);
    }

    fn render(&self) {
        self.busy.set(false);
        let file = self.file.borrow();
        let state = file.as_ref().map(AudioDocument::state);
        if let Some(switch) = self.switch.upgrade() {
            self.rendering.set(true);
            switch.set_active(state.is_some_and(AudioSetting::enabled));
            switch.set_state(state.is_some_and(AudioSetting::enabled));
            self.rendering.set(false);
        }
        if let Some(label) = self.badge.upgrade() {
            let (kind, text) = badge(state, self.loc);
            set_badge_state(&label, kind, text);
            label.set_tooltip_text(match state {
                Some(AudioSetting::Custom) => Some(tr(
                    self.loc,
                    "文件含有自定义内容，已保留并设为只读。",
                    "The file contains custom settings and is read-only here.",
                )),
                _ => Some(tr(
                    self.loc,
                    "此处显示文件配置。服务下次启动时读取。",
                    "Shows the saved settings. The service reads them when it starts.",
                )),
            });
        }
        self.sensitive();
    }

    fn begin(&self) -> Option<u64> {
        if self.runtime.read_only_mode || self.busy.replace(true) {
            return None;
        }
        self.sensitive();
        let ticket = self.generation.get().wrapping_add(1);
        self.generation.set(ticket);
        Some(ticket)
    }

    fn reload(self: &Rc<Self>, manual: bool) {
        let Some(ticket) = self.begin() else {
            return;
        };
        if let Some(w) = self.badge.upgrade() {
            set_badge_state(&w, BadgeKind::Neutral, tr(self.loc, "读取中", "Loading"));
        }
        self.extras.inspect(manual);
        let session = Rc::clone(self);
        self.coord.spawn_scoped(
            &self.runtime,
            AudioDocument::open(self.target),
            move |result| {
                if ticket != session.generation.get() || session.switch.upgrade().is_none() {
                    return;
                }
                if manual && let Err(e) = &result {
                    session.coord.toast(dialog::message(session.loc, e));
                }
                let loaded = result.ok();
                session.extras.load(loaded.as_ref());
                session.file.replace(loaded);
                session.render();
            },
        );
    }

    fn review(self: &Rc<Self>, edit: AudioEdit) {
        let Some(file) = self.file.borrow().clone() else {
            return;
        };
        let Some(ticket) = self.begin() else {
            return;
        };
        let session = Rc::clone(self);
        self.coord
            .spawn_scoped(&self.runtime, file.prepare(edit), move |result| {
                if ticket != session.generation.get() {
                    return;
                }
                let Some(anchor) = session.switch.upgrade() else {
                    return;
                };
                match result {
                    Err(error) => session.finish(Some(Err(error))),
                    Ok(review) => {
                        let done = Rc::clone(&session);
                        dialog::present(
                            &session.runtime,
                            &session.coord,
                            &anchor,
                            session.loc,
                            review,
                            move |result| {
                                if ticket == done.generation.get() {
                                    done.finish(result);
                                }
                            },
                        );
                    }
                }
            });
    }

    fn finish(self: &Rc<Self>, result: Option<Result<(), SystemOpsError>>) {
        if self.switch.upgrade().is_none() {
            return;
        }
        match result {
            Some(Ok(())) => {
                self.coord.toast(dialog::saved(self.loc));
                self.busy.set(false);
                self.reload(false);
            }
            Some(Err(error)) => {
                self.coord.toast(dialog::message(self.loc, &error));
                self.render();
            }
            None => self.render(),
        }
    }
}

/// Home uses the exact same review. A limited or disconnected USB device
/// cannot trigger unrelated changes to the Pulse floor or global quantum.
pub(in crate::domains) fn review_home_usb(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    anchor: &gtk4::Button,
    loc: UiLocale,
    saved: impl FnOnce() + 'static,
) {
    if runtime.read_only_mode || !anchor.is_sensitive() {
        return;
    }
    anchor.set_sensitive(false);
    let weak = anchor.downgrade();
    let rt = runtime.clone();
    let context = coord.clone();
    coord.spawn_scoped(
        runtime,
        async {
            AudioDocument::open(AudioTarget::Usb)
                .await?
                .prepare(AudioEdit::EnableUsb)
                .await
        },
        move |result| {
            let Some(anchor) = weak.upgrade() else {
                return;
            };
            let coord = context.clone();
            let finish = move |outcome| {
                let Some(button) = weak.upgrade() else {
                    return;
                };
                button.set_sensitive(true);
                match outcome {
                    Some(Ok(())) => {
                        coord.toast(dialog::saved(loc));
                        saved();
                    }
                    Some(Err(e)) => coord.toast(dialog::message(loc, &e)),
                    None => {}
                }
            };
            match result {
                Ok(review) => dialog::present(&rt, &context, &anchor, loc, review, finish),
                Err(e) => finish(Some(Err(e))),
            }
        },
    );
}
