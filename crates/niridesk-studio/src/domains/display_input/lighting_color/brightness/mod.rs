//! Passive inventory for the Studio brightness card. A map or explicit
//! rescan can inspect sysfs metadata, but only a user action can contact an
//! external display. Duplicate adapters are reported without a write path.
//! All references back to widgets are weak, including the rescan button.

mod row;
#[cfg(test)]
mod tests;
mod text;

use super::helpers::format_brightness_backend_badge;
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, clear_box_children,
    sanitize::sanitize_single_line, set_pointer,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BrightnessError, BrightnessInventory, BrightnessKey, BrightnessReading};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

struct Undo {
    before: BrightnessReading,
    after: BrightnessReading,
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    list: glib::WeakRef<gtk4::Box>,
    refresh: glib::WeakRef<gtk4::Button>,
    shortcut: glib::WeakRef<gtk4::Label>,
    epoch: Cell<u64>,
    active: Cell<usize>,
    selecting: Cell<bool>,
    undo: RefCell<HashMap<BrightnessKey, Undo>>,
}

pub(super) fn attach(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    actions: &gtk4::Box,
    body: &gtk4::Box,
) {
    let list = build_list();
    body.append(&list);
    if rt.read_only_mode {
        list.append(
            &build_list_row(
                Some("display-brightness-symbolic"),
                tr(loc, "屏幕亮度", "Brightness"),
                Some(tr(
                    loc,
                    "只读预览不访问显示器",
                    "Read-only preview does not access displays",
                )),
                false,
            )
            .root,
        );
        return;
    }
    let refresh = button(tr(loc, "重新检测", "Rescan"));
    actions.append(&refresh);
    let shortcut = gtk4::Label::new(None);
    shortcut.set_ellipsize(pango::EllipsizeMode::End);
    shortcut.set_width_chars(1);
    shortcut.set_xalign(0.0);
    shortcut.add_css_class("nd-caption");
    shortcut.add_css_class("nd-user-content");
    shortcut.set_visible(false);
    body.append(&shortcut);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        list: list.downgrade(),
        refresh: refresh.downgrade(),
        shortcut: shortcut.downgrade(),
        epoch: Cell::new(0),
        active: Cell::new(0),
        selecting: Cell::new(false),
        undo: RefCell::default(),
    });
    let view = panel.clone();
    list.connect_map(move |_| view.scan());
    refresh.connect_clicked(move |_| panel.scan());
}

fn button(text: &str) -> gtk4::Button {
    let btn = gtk4::Button::with_label(text);
    btn.add_css_class("nd-pill-btn");
    btn.set_valign(gtk4::Align::Center);
    set_pointer(&btn);
    btn
}

impl Panel {
    // Per-row jobs are independent. Defer replacing the list during a
    // confirmation so the matching undo receipt always has an owner.
    fn busy(&self, start: bool) {
        let n = self.active.get();
        let n = if start { n + 1 } else { n.saturating_sub(1) };
        self.active.set(n);
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(n == 0);
        }
    }

    fn scan(self: &Rc<Self>) {
        let Some(list) = self.list.upgrade() else {
            return;
        };
        if self.active.get() != 0 || !list.is_mapped() || self.rt.read_only_mode {
            return;
        }
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.busy(true);
        clear_box_children(&list);
        list.append(
            &build_list_row(
                Some("display-brightness-symbolic"),
                tr(self.loc, "正在检测屏幕…", "Checking displays…"),
                None,
                false,
            )
            .root,
        );
        let panel = self.clone();
        self.coord
            .spawn_scoped(&self.rt, BrightnessInventory::discover(), move |result| {
                if epoch != panel.epoch.get() {
                    return;
                }
                if let Some(list) = panel.list.upgrade() {
                    panel.populate(&list, result);
                }
                panel.busy(false);
            });
    }

    fn populate(
        self: &Rc<Self>,
        list: &gtk4::Box,
        result: Result<BrightnessInventory, BrightnessError>,
    ) {
        clear_box_children(list);
        if let Some(label) = self.shortcut.upgrade() {
            label.set_visible(false);
        }
        let inventory = match result {
            Ok(inventory) => inventory,
            Err(issue) => {
                self.unavailable(list, "", issue);
                return;
            }
        };
        if inventory.devices.is_empty() && inventory.problems.is_empty() {
            self.unavailable(list, "", BrightnessError::NoDisplayAvailable);
        }
        self.undo
            .borrow_mut()
            .retain(|key, _| inventory.find(*key).is_ok());
        let automatic = inventory
            .single()
            .ok()
            .filter(|d| !d.is_external())
            .map(|d| d.key());
        for device in inventory.devices {
            let (_, name) = format_brightness_backend_badge(device.backend(), self.loc);
            let auto_read = Some(device.key()) == automatic;
            row::attach(
                self,
                list,
                device,
                &sanitize_single_line(&name, 96),
                auto_read,
            );
        }
        for problem in inventory.problems {
            self.unavailable(list, &problem.name, problem.reason);
        }
    }

    fn unavailable(self: &Rc<Self>, list: &gtk4::Box, name: &str, issue: BrightnessError) {
        let clean = sanitize_single_line(name, 96);
        let title = if clean.is_empty() {
            tr(self.loc, "屏幕亮度", "Brightness")
        } else {
            &clean
        };
        let row = build_list_row(
            Some("display-brightness-symbolic"),
            title,
            Some(text::issue(self.loc, issue)),
            false,
        );
        if !clean.is_empty() {
            row.title.add_css_class("nd-user-content");
        }
        if issue == BrightnessError::MissingTool {
            let name = gtk4::Label::new(Some("ddcutil"));
            name.add_css_class("nd-user-content");
            name.add_css_class("nd-caption");
            row.trailing.append(&name);
            let install = button(tr(self.loc, "审阅安装", "Review install"));
            install.set_sensitive(!self.rt.read_only_mode);
            let epoch = self.epoch.get();
            let panel = self.clone();
            install.connect_clicked(move |b| {
                if panel.epoch.get() != epoch || !b.is_mapped() || panel.rt.read_only_mode {
                    return;
                }
                let current = panel.clone();
                let refresh = panel.clone();
                // Follow local repository priority. Only the standard package
                // transaction may install a reviewed and revalidated plan.
                crate::domains::packages_security::review_install(
                    b,
                    &panel.rt,
                    &panel.coord,
                    panel.loc,
                    async { niridesk_sys::preview_package_install(&["ddcutil".to_owned()]).await },
                    move || {
                        current.epoch.get() == epoch
                            && current.list.upgrade().is_some_and(|v| v.is_mapped())
                    },
                    move || refresh.scan(),
                );
            });
            row.trailing.append(&install);
        }
        list.append(&row.root);
    }

    fn shortcut_result(&self, name: &str, confirmed: bool) {
        if let Some(label) = self.shortcut.upgrade() {
            let msg = if confirmed {
                format!(
                    "{} · {name}",
                    tr(
                        self.loc,
                        "本次会话的亮度快捷键",
                        "Brightness shortcuts this session"
                    )
                )
            } else {
                tr(
                    self.loc,
                    "无法确认快捷键目标，仍可在这里调节亮度。",
                    "Shortcut target not confirmed. You can still adjust brightness here.",
                )
                .to_owned()
            };
            label.set_text(&msg);
            label.set_tooltip_text(Some(&msg));
            label.set_visible(true);
        }
    }
}
