//! Confirmation overlay only. The independent preview process owns both
//! the deadline and all mutations. Escape, unmapping, closing the application
//! or dropping this dialog resolve as cancel. Never default focus to Keep.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::niri::display::CONFIRM_TIME;
use tokio::sync::oneshot;

use crate::domains::set_pointer;

struct Vote {
    choice: RefCell<Option<oneshot::Sender<bool>>>,
    timer: RefCell<Option<glib::SourceId>>,
    row: glib::WeakRef<gtk4::Box>,
    label: glib::WeakRef<gtk4::Label>,
    bar: glib::WeakRef<gtk4::ProgressBar>,
    started: Instant,
    loc: UiLocale,
}

impl Vote {
    fn resolve(&self, keep: bool) {
        let Some(sender) = self.choice.borrow_mut().take() else {
            return;
        };
        let keep = keep && self.started.elapsed() < CONFIRM_TIME;
        let _ = sender.send(keep);
        let timer = self.timer.borrow_mut().take();
        if let Some(id) = timer {
            id.remove();
        }
        if let Some(row) = self.row.upgrade() {
            row.set_sensitive(false);
        }
        if let Some(label) = self.label.upgrade() {
            label.set_label(if keep {
                tr(
                    self.loc,
                    "正在复核显示状态并保存…",
                    "Checking the display and saving…",
                )
            } else {
                tr(
                    self.loc,
                    "正在还原先前的布局…",
                    "Restoring the previous layout…",
                )
            });
        }
    }

    fn tick(&self) -> glib::ControlFlow {
        let remaining = CONFIRM_TIME.saturating_sub(self.started.elapsed());
        if remaining.is_zero() || self.choice.borrow().is_none() {
            // Returning Break already removes the current source. Never
            // call SourceId::remove on a recycled numeric source ID.
            self.timer.borrow_mut().take();
            self.resolve(false);
            return glib::ControlFlow::Break;
        }
        if let Some(bar) = self.bar.upgrade() {
            bar.set_fraction(remaining.as_secs_f64() / CONFIRM_TIME.as_secs_f64());
        }
        if let Some(label) = self.label.upgrade() {
            let seconds = remaining.as_secs_f64().ceil() as u64;
            let text = tr(
                self.loc,
                "画面正常请点击保留，{n} 秒后自动还原。",
                "Keep changes if the display looks right. Reverting in {n} s.",
            )
            .replace("{n}", &seconds.to_string());
            if label.label().as_str() != text {
                label.set_label(&text);
            }
        }
        glib::ControlFlow::Continue
    }
}

/// Owned by the one in-flight preview. Signal handlers capture weak handles
/// only. The original sensitivity is restored even when a worker goes away.
pub(super) struct Dialog {
    vote: Rc<Vote>,
    overlay: glib::WeakRef<gtk4::Overlay>,
    scrim: glib::WeakRef<gtk4::Box>,
    child: Option<glib::WeakRef<gtk4::Widget>>,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.vote.resolve(false);
        if let (Some(overlay), Some(scrim)) = (self.overlay.upgrade(), self.scrim.upgrade())
            && scrim.parent().as_ref() == Some(overlay.upcast_ref::<gtk4::Widget>())
        {
            overlay.remove_overlay(&scrim);
        }
        if let Some(widget) = self.child.as_ref().and_then(glib::WeakRef::upgrade) {
            widget.set_sensitive(true);
        }
    }
}

pub(super) fn present(
    overlay: &gtk4::Overlay,
    loc: UiLocale,
    started: Instant,
    choice: oneshot::Sender<bool>,
    undo: bool,
) -> Option<Dialog> {
    if started.elapsed() >= CONFIRM_TIME || !overlay.is_mapped() {
        return None;
    }
    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-revert-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    dialog.add_css_class("nd-revert-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(440, -1);

    let title = gtk4::Label::new(Some(if undo {
        tr(
            loc,
            "恢复上次保存前的布局？",
            "Restore the previous layout?",
        )
    } else {
        tr(loc, "保留当前显示设置？", "Keep these display settings?")
    }));
    title.add_css_class("nd-section-title");
    title.set_halign(gtk4::Align::Start);

    let countdown_lbl = gtk4::Label::new(None);
    countdown_lbl.add_css_class("nd-caption");
    countdown_lbl.add_css_class("nd-tabular");
    countdown_lbl.set_halign(gtk4::Align::Start);
    countdown_lbl.set_wrap(true);
    countdown_lbl.set_xalign(0.0);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("nd-meter");
    bar.add_css_class("warn");
    bar.set_fraction(1.0);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    btn_row.set_halign(gtk4::Align::End);

    let revert_btn = gtk4::Button::with_label(tr(loc, "立即还原", "Revert Now"));
    revert_btn.add_css_class("nd-pill-btn");
    set_pointer(&revert_btn);

    let keep_btn = gtk4::Button::with_label(tr(loc, "保留当前配置", "Keep Changes"));
    keep_btn.add_css_class("nd-action-primary");
    set_pointer(&keep_btn);

    btn_row.append(&revert_btn);
    btn_row.append(&keep_btn);

    dialog.append(&title);
    dialog.append(&countdown_lbl);
    dialog.append(&bar);
    dialog.append(&btn_row);

    let center_wrap = gtk4::CenterBox::new();
    center_wrap.set_hexpand(true);
    center_wrap.set_vexpand(true);
    center_wrap.set_center_widget(Some(&dialog));
    scrim.append(&center_wrap);

    let vote = Rc::new(Vote {
        choice: RefCell::new(Some(choice)),
        timer: RefCell::new(None),
        row: btn_row.downgrade(),
        label: countdown_lbl.downgrade(),
        bar: bar.downgrade(),
        started,
        loc,
    });
    for (button, keep) in [(&revert_btn, false), (&keep_btn, true)] {
        let weak = Rc::downgrade(&vote);
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.resolve(keep);
            }
        });
    }

    let weak = Rc::downgrade(&vote);
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    key_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gtk4::gdk::Key::Escape {
            if let Some(v) = weak.upgrade() {
                v.resolve(false);
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    scrim.add_controller(key_ctrl);
    let weak = Rc::downgrade(&vote);
    scrim.connect_unmap(move |_| {
        if let Some(v) = weak.upgrade() {
            v.resolve(false);
        }
    });

    let child = overlay.child().filter(|c| c.is_sensitive()).map(|c| {
        c.set_sensitive(false);
        c.downgrade()
    });
    let handle = Dialog {
        vote: vote.clone(),
        overlay: overlay.downgrade(),
        scrim: scrim.downgrade(),
        child,
    };
    overlay.add_overlay(&scrim);
    if scrim.root().is_none() || vote.tick().is_break() {
        return None;
    }
    let _ = revert_btn.grab_focus();

    let weak = Rc::downgrade(&vote);
    *vote.timer.borrow_mut() = Some(glib::timeout_add_local(
        Duration::from_millis(200),
        move || {
            weak.upgrade()
                .map_or(glib::ControlFlow::Break, |v| v.tick())
        },
    ));
    Some(handle)
}
