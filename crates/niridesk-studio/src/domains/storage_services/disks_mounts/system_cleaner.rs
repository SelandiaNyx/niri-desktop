//! "storage-system-cleaner" is deliberately independent of the personal trash.
//! Measure on request only. Never hold a window alive while a worker is waiting
//! for authorization, or accept consent after switching tabs or changing policy.

use crate::{
    domains::{DomainCoordinator, build_section_card, make_pill_button},
    i18n_helpers::format_bytes_compact,
    runtime::StudioRuntime,
};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::storage_and_packages::system_cleanup::{Issue, Policy, Review};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

mod copy;
mod dialog;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
enum Kind {
    Packages,
    Journals,
}

impl Kind {
    fn title(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Packages => tr(loc, "旧软件包缓存", "Old package archives"),
            Self::Journals => tr(loc, "归档日志", "Archived journals"),
        }
    }
    fn policy(self, index: u32) -> Option<Policy> {
        let i = index as usize;
        match self {
            Self::Packages => [2, 3, 5].get(i).copied().map(Policy::Packages),
            Self::Journals => [7, 30, 90].get(i).copied().map(Policy::Journals),
        }
    }
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(38);
    label.add_css_class("nd-caption");
    label
}

struct Space {
    text: glib::WeakRef<gtk4::Label>,
    bar: glib::WeakRef<gtk4::ProgressBar>,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    serial: Cell<u64>,
}

impl Space {
    fn update(self: &Rc<Self>) {
        if self.rt.read_only_mode {
            return;
        }
        let ticket = self.serial.get().wrapping_add(1);
        self.serial.set(ticket);
        let meter = self.clone();
        if let Some(label) = self.text.upgrade() {
            label.set_text(tr(self.loc, "正在检查可用空间…", "Checking free space…"));
        }
        self.coord.spawn_scoped(
            &self.rt,
            async {
                tokio::task::spawn_blocking(|| niridesk_sys::hardware::sample_disk_statvfs("/"))
                    .await
                    .ok()?
                    .ok()
            },
            move |result| {
                if meter.serial.get() != ticket {
                    return;
                }
                let (Some(label), Some(bar)) = (meter.text.upgrade(), meter.bar.upgrade()) else {
                    return;
                };
                bar.set_visible(result.is_some());
                if let Some(disk) = result {
                    let text = tr(
                        meter.loc,
                        "可用 {free}，共 {total}",
                        "{free} free of {total}",
                    )
                    .replace("{free}", &format_bytes_compact(disk.available_bytes))
                    .replace("{total}", &format_bytes_compact(disk.total_bytes));
                    label.set_text(&text);
                    bar.set_fraction(f64::from(disk.usage_percent / 100.).clamp(0., 1.));
                } else {
                    label.set_text(tr(
                        meter.loc,
                        "暂时无法读取可用空间。",
                        "Free space is unavailable.",
                    ));
                }
            },
        );
    }
}

pub(in crate::domains::storage_services) fn build_system_cleaner_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统盘清理", "System Disk Cleanup"),
        Some(tr(
            loc,
            "按需检查旧安装包和日志。每项单独确认并授权，保留已安装的软件和个人文件。",
            "Review and authorize one cleanup at a time. Installed software and personal files are kept.",
        )),
    );
    let refresh = make_pill_button(tr(loc, "检查空间", "Check space"), false);
    refresh.set_sensitive(!runtime.read_only_mode);
    actions.append(&refresh);
    let space = caption(if runtime.read_only_mode {
        tr(loc, "只读预览", "Read-only preview")
    } else {
        tr(
            loc,
            "检查用量或预览清理范围可能唤醒磁盘。",
            "Checking usage or previewing cleanup may wake a drive.",
        )
    });
    let bar = gtk4::ProgressBar::new();
    bar.set_visible(false);
    body.append(&space);
    body.append(&bar);
    let state = Rc::new(Space {
        text: space.downgrade(),
        bar: bar.downgrade(),
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        serial: Cell::new(0),
    });
    for kind in [Kind::Packages, Kind::Journals] {
        body.append(&row(&state, kind));
    }
    refresh.connect_clicked(move |btn| {
        if btn.is_mapped() && btn.is_sensitive() {
            state.update();
        }
    });
    card
}

fn row(meter: &Rc<Space>, kind: Kind) -> gtk4::Box {
    let loc = meter.loc;
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-tile");
    let info = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    info.set_hexpand(true);
    let title = gtk4::Label::new(Some(kind.title(loc)));
    title.set_xalign(0.);
    title.add_css_class("nd-row-title");
    let hint = match kind {
        Kind::Packages => tr(
            loc,
            "按软件包保留最近几个版本。",
            "Keep recent versions of each package.",
        ),
        Kind::Journals => tr(
            loc,
            "保留近期日志和所有活动日志。",
            "Keep recent logs and all active files.",
        ),
    };
    let note = caption(hint);
    info.append(&title);
    info.append(&note);
    row.append(&info);
    let options = match kind {
        Kind::Packages => [
            tr(loc, "保留 2 版", "Keep 2 versions"),
            tr(loc, "保留 3 版", "Keep 3 versions"),
            tr(loc, "保留 5 版", "Keep 5 versions"),
        ],
        Kind::Journals => [
            tr(loc, "保留 7 天", "Keep 7 days"),
            tr(loc, "保留 30 天", "Keep 30 days"),
            tr(loc, "保留 90 天", "Keep 90 days"),
        ],
    };
    let choice = gtk4::DropDown::from_strings(&options);
    choice.set_valign(gtk4::Align::Center);
    choice.set_selected(1);
    choice.update_property(&[gtk4::accessible::Property::Label(kind.title(loc))]);
    let preview = make_pill_button(tr(loc, "预览清理", "Preview"), false);
    preview.set_tooltip_text(Some(kind.title(loc)));
    preview.set_valign(gtk4::Align::Center);
    choice.set_sensitive(!meter.rt.read_only_mode);
    preview.set_sensitive(!meter.rt.read_only_mode);
    row.append(&choice);
    row.append(&preview);
    if meter.rt.read_only_mode {
        return row;
    }
    let run = Rc::new(Row {
        meter: meter.clone(),
        generation: meter.coord.generation(),
        button: preview.downgrade(),
        choice: choice.downgrade(),
        note: note.downgrade(),
        revision: Cell::new(0),
        dialog: RefCell::new(None),
        kind,
    });
    let state = run.clone();
    preview.connect_unmap(move |_| {
        state.invalidate();
    });
    let state = run.clone();
    choice.connect_selected_notify(move |_| {
        state.invalidate();
        state.note(hint);
    });
    preview.connect_clicked(move |btn| {
        if !btn.is_sensitive() || !btn.is_mapped() {
            return;
        }
        let Some(policy) = run.selection() else {
            return;
        };
        run.enable(false);
        run.meter.update();
        run.note(tr(
            loc,
            "正在核对清理范围…",
            "Checking what can be removed…",
        ));
        let request = Request {
            revision: run.revision.get(),
            row: run.clone(),
            policy,
        };
        run.meter
            .coord
            .spawn_scoped(&run.meter.rt, policy.review(), move |result| {
                request.present(result)
            });
    });
    row
}

struct Row {
    meter: Rc<Space>,
    generation: u64,
    button: glib::WeakRef<gtk4::Button>,
    choice: glib::WeakRef<gtk4::DropDown>,
    note: glib::WeakRef<gtk4::Label>,
    revision: Cell<u64>,
    dialog: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    kind: Kind,
}
impl Row {
    fn selection(&self) -> Option<Policy> {
        self.kind.policy(self.choice.upgrade()?.selected())
    }
    fn note(&self, text: &str) {
        if let Some(label) = self.note.upgrade() {
            label.set_text(text);
        }
    }
    fn enable(&self, enable: bool) {
        if let Some(c) = self.choice.upgrade() {
            c.set_sensitive(enable);
        }
        if let Some(b) = self.button.upgrade() {
            b.set_sensitive(enable);
        }
    }
    fn invalidate(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        let old = self.dialog.borrow_mut().take();
        if let Some(dialog) = old.and_then(|d| d.upgrade()) {
            dialog.force_close();
        }
    }
}

struct Request {
    row: Rc<Row>,
    revision: u64,
    policy: Policy,
}

impl Drop for Request {
    fn drop(&mut self) {
        if self.row.meter.coord.generation() == self.row.generation {
            self.row.enable(true);
        }
    }
}

impl Request {
    fn window(&self) -> Option<gtk4::Window> {
        let row = &self.row;
        if row.meter.rt.read_only_mode
            || row.generation != row.meter.coord.generation()
            || self.revision != row.revision.get()
            || row.selection() != Some(self.policy)
        {
            return None;
        }
        let button = row.button.upgrade()?;
        if !button.is_mapped() {
            return None;
        }
        button.root()?.downcast().ok()
    }
    fn present(self, result: Result<Review, Issue>) {
        let loc = self.row.meter.loc;
        let Some(parent) = self.window() else {
            self.row.note(copy::issue(loc, Issue::Stale));
            return;
        };
        match result {
            Ok(plan) if plan.policy() == self.policy => {
                let summary = copy::summary(loc, &plan);
                self.row.note(&summary);
                dialog::choose(&parent, self, plan, &summary);
            }
            Ok(_) => self.row.note(copy::issue(loc, Issue::Stale)),
            Err(e) => self.row.note(copy::issue(loc, e)),
        }
    }
    fn apply(self, plan: Review) {
        let meter = self.row.meter.clone();
        let loc = meter.loc;
        if self.window().is_none() || plan.policy() != self.policy {
            self.row.note(copy::issue(loc, Issue::Stale));
            return;
        }
        self.row.note(tr(
            loc,
            "正在复核并请求授权…",
            "Rechecking and requesting authorization…",
        ));
        meter
            .coord
            .spawn_scoped(&meter.rt, plan.apply(), move |outcome| {
                // A user may leave the page while the authorization agent is open.
                // Only a result for the same form may be displayed as current.
                if self.window().is_none() {
                    self.row.note(tr(
                        loc,
                        "请重新检查当前用量。",
                        "Check usage again for the latest result.",
                    ));
                    return;
                }
                self.row.meter.update();
                match outcome {
                    Ok(result) => self.row.note(&copy::outcome(loc, result)),
                    Err(e) => self.row.note(copy::issue(loc, e)),
                }
            });
    }
}
