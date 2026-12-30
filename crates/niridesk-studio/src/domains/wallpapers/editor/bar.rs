//! Compact status and recovery controls shared by the four wallpaper tabs.
//! A saved-but-unconfirmed change offers a playback retry. Undo and discard
//! are bound to the draft and window generation that opened the prompt.

use super::{Change, Feedback, Task, Workspace};
use crate::domains::{DomainFrame, confirm_action, make_pill_button};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{UiLocale, WallpaperResult, protocol::WallpaperPresentation as Mode};
use std::rc::Rc;

pub(super) struct Bar {
    message: glib::WeakRef<gtk4::Label>,
    apply: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    reload: glib::WeakRef<gtk4::Button>,
}

impl Bar {
    pub(super) fn new(frame: &DomainFrame, loc: UiLocale) -> Self {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row.add_css_class("nd-context-bar");
        let message = gtk4::Label::new(None);
        message.set_xalign(0.0);
        message.set_hexpand(true);
        message.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        message.set_width_chars(1);
        message.set_widget_name("wp-review-status");
        let apply = make_pill_button(tr(loc, "应用", "Apply"), true);
        let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
        let reload = make_pill_button(tr(loc, "重新载入", "Reload"), false);
        for (button, name) in [(&apply,"wp-apply"),(&reload,"wp-reload"),(&undo,"wp-undo")] {
            button.set_widget_name(name);
        }
        row.append(&message);
        row.append(&reload);
        row.append(&undo);
        row.append(&apply);
        let container = &frame.pane.container;
        container.insert_child_after(&row, container.first_child().as_ref());
        Self {
            message: message.downgrade(), apply: apply.downgrade(),
            undo: undo.downgrade(), reload: reload.downgrade(),
        }
    }
}

fn label(feedback: Feedback, loc: UiLocale) -> String {
    use Feedback::*;
    match feedback {
        Ready => tr(loc,"修改后自动保存，分屏布局需确认","Edits save automatically. Apply display layouts when ready."),
        Unreadable => tr(loc,"无法安全读取壁纸设置，请重新载入","Cannot safely read wallpaper settings. Reload to try again."),
        Conflict => tr(loc,"未保存，请重新载入并核对更改","Not saved. Reload and review your changes."),
        MissingSources(n) => return if loc.is_zh() {
            format!("还有 {n} 块屏幕需要选择壁纸，修改尚未保存")
        } else {
            format!("Choose a wallpaper for {n} more displays before saving.")
        },
        DisplaysChanged => tr(loc,"屏幕连接有变化或无法核对，请刷新屏幕列表后重试","Display check failed. Refresh the display list and retry."),
        RestoredLibrary => tr(loc,"已撤销壁纸库更改","Library changes undone"),
        Saved => tr(loc,"壁纸库设置已保存","Library settings saved"),
        Restored => tr(loc,"已撤销并应用上次更改前的设置","Previous settings restored and applied"),
        Applied(Mode::Preferences) => tr(loc,"已恢复默认背景","Default background restored"),
        Applied(Mode::Global) => tr(loc,"已应用到整个桌面","Applied across the desktop"),
        Applied(Mode::Display) => tr(loc,"桌面已接收显示设置","Desktop accepted the display settings"),
        Applied(Mode::Independent { active, offline }) => {
            return if loc.is_zh() {
                format!("已应用到 {active} 块屏幕，保留 {offline} 块离线屏幕设置")
            } else {
                format!("Applied to {active} displays. Offline settings kept for {offline}.")
            };
        }
        Pending(reason) => {
            let saved = tr(loc,"已保存。","Saved. ");
            return format!("{saved}{}", super::selection::label(reason, loc));
        }
        Rejected(WallpaperResult::Preferences) => tr(loc,"设置已改变或无法读取，请重新载入","Settings changed or cannot be read. Reload first."),
        Rejected(reason) => super::selection::label(reason, loc),
    }.to_owned()
}

impl Workspace {
    pub(super) fn refresh_bar(&self) {
        let (Some(status),Some(save),Some(undo),Some(reload)) =
            (self.bar.message.upgrade(),self.bar.apply.upgrade(),self.bar.undo.upgrade(),self.bar.reload.upgrade()) else { return; };
        let editor = &self.runtime.wallpapers;
        let busy = editor.submitting.get();
        let dirty = editor.dirty.get();
        let feedback = editor.status.get();
        let loc = self.loc;
        let retry = matches!(feedback, Feedback::Pending(_) | Feedback::Rejected(_));
        let valid = editor.document.borrow().is_some() && !matches!(feedback,
            Feedback::Conflict | Feedback::Unreadable | Feedback::Rejected(WallpaperResult::Preferences | WallpaperResult::Unsaved));
        let text = if self.runtime.read_only_mode {
            tr(loc,"预览模式，不会更改桌面","Preview only. The desktop will remain unchanged.").to_owned()
        } else if busy {
            tr(loc,"正在核对壁纸设置…","Checking wallpaper settings…").to_owned()
        } else if matches!(feedback, Feedback::DisplaysChanged | Feedback::MissingSources(_)) {
            label(feedback,loc)
        } else if valid && let Some(change) = dirty {
            match change {
                Change::Layout => tr(loc, "分屏布局尚未保存，请确认后应用", "Review the display layout before applying."),
                _ => tr(loc,"修改尚未保存","Unsaved changes"),
            }.to_owned()
        } else {
            label(feedback,loc)
        };
        status.set_text(&text);
        status.set_tooltip_text(Some(&text));
        save.set_label(if dirty.is_some() {
            tr(loc, "保存并应用", "Save and apply")
        } else if retry {
            tr(loc, "重试应用", "Retry apply")
        } else {
            tr(loc, "应用", "Apply")
        });
        let writable = !busy && !self.runtime.read_only_mode;
        save.set_sensitive(writable && valid);
        reload.set_sensitive(writable);
        undo.set_sensitive(writable && valid && dirty.is_none()
            && editor.document.borrow().as_ref().is_some_and(|doc| doc.can_undo()));
        if let Some(stack) = self.stack.upgrade() {
            stack.set_sensitive(!busy);
        }
    }

    pub(super) fn bind_bar(self: &Rc<Self>) {
        if let Some(button) = self.bar.apply.upgrade() {
            let view = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(view) = view.upgrade() && view.active() && button.is_sensitive() {
                    view.runtime.wallpapers.save();
                }
            });
        }
        for (button, undo) in [(&self.bar.reload,false),(&self.bar.undo,true)] {
            if let Some(button) = button.upgrade() {
                let view = Rc::downgrade(self);
                button.connect_clicked(move |button| {
                    if let Some(view) = view.upgrade() && view.active() && button.is_sensitive() {
                        view.confirm(button,undo);
                    }
                });
            }
        }
    }

    fn active(self: &Rc<Self>) -> bool {
        self.runtime.wallpapers.view().is_some_and(|view| Rc::ptr_eq(&view,self))
    }

    fn confirm(self: &Rc<Self>, button: &gtk4::Button, undo: bool) {
        let editor = &self.runtime.wallpapers;
        let loc = self.loc;
        if !undo && editor.dirty.get().is_none() {
            editor.start(Task::Reload, None);
            return;
        }
        let (heading,body,accept) = if undo {
            let Some(previous) = editor.document.borrow().as_ref()
                .and_then(|doc| doc.undo_preview().ok()) else {return;};
            let catalog = editor.document.borrow().as_ref()
                .is_some_and(|doc| super::transaction::catalog_only(doc.values(), &previous));
            let count = previous.outputs.values().filter(|out| !out.is_empty()).count();
            let sound = if previous.audio.muted || previous.audio.volume == 0 {
                tr(loc, "静音", "muted").to_string()
            } else {
                format!("{}%",previous.audio.clamped_volume())
            };
            let text = if loc.is_zh() {
                format!("恢复上次保存前的壁纸设置并立即应用。分屏设置 {count} 项，音量{sound}。")
            } else {
                format!("Restore and apply the previous settings. Display overrides: {count}. Volume: {sound}.")
            };
            if catalog {
                (tr(loc,"撤销壁纸库更改？","Undo library changes?"),
                tr(loc,"恢复之前的收藏和筛选设置，当前播放保持不变。","Restore favorites and filters without interrupting playback.").to_owned(),
                tr(loc,"撤销","Undo"))
            } else {
            (tr(loc,"撤销上次壁纸更改？","Undo the last wallpaper change?"),text,tr(loc,"撤销并应用","Undo and apply"))
            }
        } else {
            (tr(loc,"放弃当前修改？","Discard your edits?"),
                tr(loc,"重新载入已保存的壁纸设置。","Reload the saved wallpaper settings.").to_owned(),
                tr(loc,"放弃并载入","Discard and reload"))
        };
        let generation = editor.generation.get();
        let view = Rc::downgrade(self);
        confirm_action(Some(button),heading,&body,accept,move || {
            if let Some(view) = view.upgrade() && view.active()
                && view.runtime.wallpapers.generation.get() == generation
            {
                view.runtime.wallpapers.start(if undo {Task::Undo} else {Task::Reload},None);
            }
        });
    }
}
