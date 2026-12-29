//! One screen, one pending gesture, one checked receipt. A manual read is
//! the only way to start using a DDC row. Writes use the reviewed level and
//! never fall back to an unqualified IPC write or a different display.
//! Timers are removed on unmap, replacement and teardown.

use super::super::{DEBOUNCE_MS, cancel_timer_slot, helpers::clamp_brightness_pct};
use super::{Panel, Undo, button, text};
use crate::domains::{build_list_row, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use niridesk_sys::{BrightnessDevice, BrightnessError, BrightnessReading};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Copy)]
enum Action {
    Read,
    Set(u8),
    Restore,
}

struct Row {
    panel: Rc<Panel>,
    epoch: u64,
    device: BrightnessDevice,
    name: String,
    status: glib::WeakRef<gtk4::Label>,
    level: glib::WeakRef<gtk4::Label>,
    scale: glib::WeakRef<gtk4::Scale>,
    read: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    shortcut: glib::WeakRef<gtk4::Button>,
    reading: RefCell<Option<BrightnessReading>>,
    busy: Cell<bool>,
    syncing: Cell<bool>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
    generation: Cell<u64>,
}

pub(super) fn attach(
    panel: &Rc<Panel>,
    list: &gtk4::Box,
    device: BrightnessDevice,
    name: &str,
    auto_read: bool,
) {
    let loc = panel.loc;
    let controls = build_list_row(
        Some("display-brightness-symbolic"),
        name,
        Some(text::issue(loc, BrightnessError::NotRead)),
        false,
    );
    controls.title.add_css_class("nd-user-content");
    let Some(status) = controls.subtitle.as_ref() else {
        return;
    };
    let read = button(tr(loc, "读取亮度", "Read brightness"));
    let shortcut = button(tr(loc, "用于快捷键", "Use for shortcuts"));
    shortcut.set_tooltip_text(Some(tr(
        loc,
        "同时用于快捷面板和侧栏滚轮",
        "Also use in Quick Deck and for rail scrolling",
    )));
    controls.trailing.append(&read);
    controls.trailing.append(&shortcut);
    list.append(&controls.root);

    let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    line.add_css_class("nd-row");
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 5.0, 100.0, 1.0);
    scale.add_css_class("nd-tactile-slider");
    scale.set_hexpand(true);
    scale.set_draw_value(false);
    set_pointer(&scale);
    scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "屏幕亮度",
        "Screen brightness",
    ))]);
    scale.update_relation(&[gtk4::accessible::Relation::DescribedBy(&[controls
        .title
        .upcast_ref()])]);
    let level = gtk4::Label::new(Some("—"));
    level.add_css_class("nd-metric-sm");
    level.add_css_class("nd-tabular");
    level.set_width_chars(5);
    let undo = button(tr(loc, "撤销", "Undo"));
    undo.set_tooltip_text(Some(tr(
        loc,
        "还原上一次调节前的精确值",
        "Restore the exact previous setting",
    )));
    line.append(&scale);
    line.append(&level);
    line.append(&undo);
    list.append(&line);

    let row = Rc::new(Row {
        panel: panel.clone(),
        epoch: panel.epoch.get(),
        device,
        name: name.into(),
        status: status.downgrade(),
        level: level.downgrade(),
        scale: scale.downgrade(),
        read: read.downgrade(),
        undo: undo.downgrade(),
        shortcut: shortcut.downgrade(),
        reading: RefCell::default(),
        busy: Cell::new(false),
        syncing: Cell::new(false),
        timer: Rc::default(),
        generation: Cell::new(0),
    });
    row.render();
    let view = row.clone();
    read.connect_clicked(move |_| view.run(Action::Read));
    let view = row.clone();
    shortcut.connect_clicked(move |_| view.choose());
    let view = row.clone();
    undo.connect_clicked(move |_| view.run(Action::Restore));
    let view = row.clone();
    scale.connect_value_changed(move |s| view.queue(s));
    let view = row.clone();
    scale.connect_unmap(move |_| view.cancel());
    let timer = row.timer.clone();
    scale.connect_destroy(move |_| cancel_timer_slot(&timer));
    if auto_read && !row.device.is_external() {
        row.run(Action::Read);
    }
}

impl Row {
    fn live(&self) -> bool {
        !self.panel.rt.read_only_mode
            && self.panel.epoch.get() == self.epoch
            && self.scale.upgrade().is_some()
    }

    fn hint(&self, label: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(label);
            status.set_tooltip_text(Some(label));
        }
    }

    fn previous(&self) -> Option<BrightnessReading> {
        let reading = self.reading.borrow();
        let now = reading.as_ref()?;
        let ledger = self.panel.undo.borrow();
        let saved = ledger.get(&self.device.key())?;
        (now == &saved.after && now.can_restore(&saved.before)).then(|| saved.before.clone())
    }

    fn render(&self) {
        let loc = self.panel.loc;
        let idle = !self.busy.get();
        let pct = self
            .reading
            .borrow()
            .as_ref()
            .map(BrightnessReading::percent);
        self.syncing.set(true);
        if let Some(scale) = self.scale.upgrade() {
            scale.set_sensitive(idle && pct.is_some());
            scale.set_value(f64::from(pct.unwrap_or(5).max(5)));
        }
        self.syncing.set(false);
        if let Some(level) = self.level.upgrade() {
            let text = pct.map(|v| format!("{v}%")).unwrap_or_else(|| "—".into());
            level.set_text(&text);
        }
        if let Some(b) = self.read.upgrade() {
            b.set_sensitive(idle);
            b.set_label(if pct.is_some() {
                tr(loc, "重新读取", "Refresh")
            } else {
                tr(loc, "读取亮度", "Read brightness")
            });
        }
        if let Some(b) = self.undo.upgrade() {
            b.set_sensitive(idle && self.previous().is_some());
        }
        if let Some(b) = self.shortcut.upgrade() {
            b.set_sensitive(idle && pct.is_some());
        }
    }

    fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        cancel_timer_slot(&self.timer);
    }

    fn queue(self: &Rc<Self>, scale: &gtk4::Scale) {
        if self.syncing.get()
            || self.busy.get()
            || !self.live()
            || !scale.is_mapped()
            || !scale.is_sensitive()
            || !scale.value().is_finite()
        {
            return;
        }
        self.cancel();
        let pct = clamp_brightness_pct(scale.value());
        self.hint(&format!(
            "{} {pct}%",
            tr(self.panel.loc, "准备调至", "Requested")
        ));
        let weak = Rc::downgrade(self);
        let ticket = self.generation.get();
        let id = glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MS), move || {
            if let Some(row) = weak.upgrade()
                && row.generation.get() == ticket
            {
                row.timer.borrow_mut().take();
                if row.live() && row.scale.upgrade().is_some_and(|s| s.is_mapped()) {
                    row.run(Action::Set(pct));
                }
            }
        });
        *self.timer.borrow_mut() = Some(id);
    }

    fn begin(&self) {
        self.cancel();
        self.busy.set(true);
        self.panel.busy(true);
        self.render();
    }

    fn end(&self) {
        self.busy.set(false);
        self.panel.busy(false);
        self.render();
    }

    fn run(self: &Rc<Self>, action: Action) {
        if !self.live() || self.busy.get() {
            return;
        }
        let current = self.reading.borrow().clone();
        let previous = self.previous();
        if (!matches!(action, Action::Read) && current.is_none())
            || (matches!(action, Action::Restore) && previous.is_none())
        {
            return;
        }
        self.begin();
        let loc = self.panel.loc;
        self.hint(match action {
            Action::Read => tr(loc, "正在读取…", "Reading…"),
            Action::Set(_) => tr(loc, "正在确认亮度…", "Checking brightness…"),
            Action::Restore => tr(loc, "正在还原…", "Restoring…"),
        });
        let device = self.device.clone();
        let row = self.clone();
        let path = self.panel.rt.socket_path.clone();
        self.panel.coord.spawn_scoped(
            &self.panel.rt,
            async move {
                // Never replay an unsuccessful or unacknowledged write.
                let result = match (action, current.as_ref(), previous.as_ref()) {
                    (Action::Read, _, _) => device.read().await,
                    (Action::Set(pct), Some(now), _) => now.set(pct).await,
                    (Action::Restore, Some(now), Some(prior)) => now.restore(prior).await,
                    _ => Err(BrightnessError::Changed),
                };
                // A read-only invalidation cannot redirect the shortcut target.
                // Do not block this row waiting for another DDC round trip.
                if !matches!(action, Action::Read) {
                    tokio::spawn(notify(path, device, false));
                }
                result
            },
            move |result| row.complete(action, result),
        );
    }

    fn complete(&self, action: Action, result: Result<BrightnessReading, BrightnessError>) {
        if !self.live() {
            return;
        }
        let loc = self.panel.loc;
        let key = self.device.key();
        match result {
            Ok(value) => {
                let prior = self.reading.replace(Some(value.clone()));
                let mut ledger = self.panel.undo.borrow_mut();
                // Preserve undo across re-reads only when the same display
                // still reports precisely the value of the reviewed write.
                if ledger.get(&key).is_some_and(|u| u.after != value) {
                    ledger.remove(&key);
                }
                if matches!(action, Action::Set(_))
                    && let Some(before) = prior
                    && value.can_restore(&before)
                {
                    ledger.insert(
                        key,
                        Undo {
                            before,
                            after: value.clone(),
                        },
                    );
                }
                drop(ledger);
                let (raw, max) = value.raw();
                let label = if matches!(action, Action::Restore) {
                    tr(loc, "已还原", "Restored")
                } else {
                    tr(loc, "已读取", "Read back")
                };
                self.hint(&format!("{label} · {raw} / {max}"));
            }
            Err(issue) => {
                self.reading.replace(None);
                self.hint(text::issue(loc, issue));
            }
        }
        self.end();
    }

    fn choose(self: &Rc<Self>) {
        if !self.live() || self.busy.get() || self.reading.borrow().is_none() {
            return;
        }
        let loc = self.panel.loc;
        if self.panel.selecting.replace(true) {
            self.hint(tr(
                loc,
                "正在确认另一台屏幕，请稍后重试",
                "Another selection is pending. Try again shortly.",
            ));
            return;
        }
        self.begin();
        let row = self.clone();
        let rt = &self.panel.rt;
        self.panel.coord.spawn_scoped(
            rt,
            notify(rt.socket_path.clone(), self.device.clone(), true),
            move |confirmed| {
                row.panel.selecting.set(false);
                if row.live() {
                    row.panel.shortcut_result(&row.name, confirmed);
                    row.end();
                }
            },
        );
    }
}

async fn notify(path: PathBuf, device: BrightnessDevice, select: bool) -> bool {
    let req = DaemonRequest::BrightnessTarget {
        key: device.key(),
        select,
    };
    matches!(IpcClient::send_oneshot(path,req).await,
        Ok(DaemonResponse::Ack{message}) if message==if select {"brightness_target_selected"}else{"brightness_refreshed"})
}
