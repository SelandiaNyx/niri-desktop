//! Existing storage-snapper card. A local boot probe can explain a missing
//! tool; only the user's load action asks snapperd for configuration details.
//! Policy editing stays available independently of snapshot-list access.
//! Creation requires a selected, readable volume and confirmed description.
//! A missing or mismatched readback disarms creation until a fresh load.

mod layout;
mod policy;
mod schedule;

use layout::layout;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gtk4::glib::WeakRef;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    SnapperConfig, SnapperInventory, SnapshotIssue, probe_snapper_inventory,
};
use niridesk_sys::{BootKernelStatus, create_snapper_snapshot_via_polkit};

use super::super::snapper_coredump_ui::{Gate, caption, config_choice, populate, snapshot_error};
use super::{
    BootStatusCallback, MAX_SNAPSHOT_DESC_CHARS, localize_snapper_type,
    sanitize_snapper_display_field, sanitize_snapshot_description,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

struct View {
    loc: UiLocale,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    gate: Gate,
    clock: schedule::Panel,
    selecting: Cell<bool>,
    requested: Cell<bool>,
    configs: RefCell<Vec<SnapperConfig>>,
    selected: RefCell<Option<SnapperConfig>>,
    badge: WeakRef<gtk4::Label>,
    dropdown: WeakRef<gtk4::DropDown>,
    scope: WeakRef<gtk4::Label>,
    refresh: WeakRef<gtk4::Button>,
    entry: WeakRef<gtk4::Entry>,
    create: WeakRef<gtk4::Button>,
    message: WeakRef<gtk4::Label>,
    policy_slot: WeakRef<gtk4::Box>,
    policy_epoch: Cell<u64>,
    list: WeakRef<gtk4::Box>,
}

pub(in super::super) fn build_snapper_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, BootStatusCallback) {
    let ui = layout(loc);
    let view = Rc::new(View {
        loc,
        runtime: runtime.clone(),
        coord: coord.clone(),
        gate: Gate::default(),
        clock: schedule::Panel::new(&ui.schedule),
        selecting: Cell::new(false),
        requested: Cell::new(false),
        configs: RefCell::new(Vec::new()),
        selected: RefCell::new(None),
        badge: ui.badge.downgrade(),
        dropdown: ui.dropdown.downgrade(),
        scope: ui.scope.downgrade(),
        refresh: ui.refresh.downgrade(),
        entry: ui.entry.downgrade(),
        create: ui.create.downgrade(),
        message: ui.message.downgrade(),
        policy_slot: ui.policy.downgrade(),
        policy_epoch: Cell::new(0),
        list: ui.list.downgrade(),
    });
    let weak = Rc::downgrade(&view);
    let on_boot = Rc::new(move |boot: &BootKernelStatus| {
        if let Some(view) = weak.upgrade()
            && !view.requested.get()
            && !boot.snapper_available
        {
            view.message(
                tr(
                    loc,
                    "未找到可信的快照工具。安装后可以重新读取。",
                    "No trusted snapshot tool was found. Reload after installation.",
                ),
                false,
            );
        }
    });
    let weak = Rc::downgrade(&view);
    ui.dropdown.connect_selected_item_notify(move |_| {
        if let Some(view) = weak.upgrade().filter(|v| !v.selecting.get())
            && let Some(selected) = view.choice()
        {
            view.load(Some(selected));
        }
    });
    let weak = Rc::downgrade(&view);
    ui.create.connect_clicked(move |button| {
        if let Some(view) = weak.upgrade() {
            view.confirm(button);
        }
    });
    let weak = Rc::downgrade(&view);
    ui.schedule.read.connect_clicked(move |button| {
        if let Some(view) = weak.upgrade() {
            view.load_clock(button);
        }
    });
    ui.refresh
        .connect_clicked(move |_| view.load(view.choice()));
    (ui.card, on_boot)
}

impl View {
    fn choice(&self) -> Option<SnapperConfig> {
        let dd = self.dropdown.upgrade()?;
        self.configs.borrow().get(dd.selected() as usize).cloned()
    }
    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.message.upgrade() {
            label.set_text(text);
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
        }
    }
    fn busy(&self, busy: bool) {
        self.clock.busy(busy);
        let can_create = !busy
            && !self.runtime.read_only_mode
            && self
                .selected
                .borrow()
                .as_ref()
                .is_some_and(SnapperConfig::can_create);
        if let Some(drop) = self.dropdown.upgrade() {
            drop.set_sensitive(!busy);
        }
        if let Some(load) = self.refresh.upgrade() {
            load.set_sensitive(!busy);
        }
        if let Some(policy) = self.policy_slot.upgrade() {
            policy.set_sensitive(!busy);
        }
        if let Some(entry) = self.entry.upgrade() {
            entry.set_sensitive(can_create);
        }
        if let Some(create) = self.create.upgrade() {
            create.set_sensitive(can_create);
        }
    }
    fn clear(&self) {
        self.clear_policy();
        self.selected.borrow_mut().take();
        if let Some(scope) = self.scope.upgrade() {
            scope.set_visible(false);
        }
        if let Some(badge) = self.badge.upgrade() {
            set_badge_state(&badge, BadgeKind::Neutral, "—");
        }
        if let Some(list) = self.list.upgrade() {
            clear_box_children(&list);
            list.set_visible(false);
        }
    }
    fn load(self: &Rc<Self>, requested: Option<SnapperConfig>) {
        let Some(id) = self.gate.start() else {
            return;
        };
        self.requested.set(true);
        self.clear();
        self.busy(true);
        self.message(tr(self.loc, "正在读取快照…", "Loading snapshots…"), false);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { probe_snapper_inventory(requested.as_ref()).await },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                match result {
                    Ok(report) => view.render(report),
                    Err(error) => view.failed(error),
                }
                view.busy(false);
            },
        );
    }

    fn failed(&self, error: SnapshotIssue) {
        if !matches!(
            error,
            SnapshotIssue::Cancelled
                | SnapshotIssue::AuthFailed
                | SnapshotIssue::InvalidDescription
        ) {
            self.clear();
            self.configs.borrow_mut().clear();
            if let Some(dd) = self.dropdown.upgrade() {
                dd.set_visible(false);
            }
        }
        self.message(
            snapshot_error(self.loc, &error),
            !matches!(error, SnapshotIssue::Cancelled),
        );
    }

    fn render(self: &Rc<Self>, report: SnapperInventory) {
        let loc = self.loc;
        let (Some(dd), Some(scope), Some(badge), Some(list)) = (
            self.dropdown.upgrade(),
            self.scope.upgrade(),
            self.badge.upgrade(),
            self.list.upgrade(),
        ) else {
            return;
        };
        let Some(cfg) = report.selected else {
            self.configs.borrow_mut().clear();
            dd.set_visible(false);
            self.message(
                tr(
                    loc,
                    "没有可读取的快照配置。",
                    "No accessible snapshot configuration was found.",
                ),
                false,
            );
            return;
        };
        let Some(index) = report.configs.iter().position(|c| c == &cfg) else {
            self.failed(SnapshotIssue::Changed);
            return;
        };
        self.selecting.set(true);
        let names = report
            .configs
            .iter()
            .enumerate()
            .map(|(i, c)| config_choice(i, c.name()))
            .collect::<Vec<_>>();
        let labels = names.iter().map(String::as_str).collect::<Vec<_>>();
        dd.set_model(Some(&gtk4::StringList::new(&labels)));
        dd.set_selected(index as u32);
        dd.set_visible(names.len() > 1);
        *self.configs.borrow_mut() = report.configs;
        self.selecting.set(false);
        scope.set_text(&format!("{} · {}", cfg.name(), cfg.subvolume()));
        scope.set_visible(true);
        self.load_policy(cfg.clone());
        if let Some(error) = report.issue {
            self.message(snapshot_error(loc, &error), true);
            return;
        }
        let text = if self.runtime.read_only_mode || !cfg.can_create() {
            tr(
                loc,
                "此处只能浏览已有快照。",
                "Existing snapshots can only be viewed here.",
            )
        } else if report.snapshots.is_empty() {
            tr(
                loc,
                "此配置尚无快照。创建快照需要管理员授权。",
                "No snapshots yet. Creation requires administrator authorization.",
            )
        } else {
            tr(
                loc,
                "创建快照需要管理员授权。请勿在说明中填写私密信息。",
                "Creation requires administrator authorization. Keep private information out of the description.",
            )
        };
        self.message(text, false);
        *self.selected.borrow_mut() = Some(cfg);
        set_badge_state(&badge, BadgeKind::Ok, &report.snapshots.len().to_string());
        populate(&list, report.snapshots, 12, loc, move |snap, parent| {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.set_css_classes(&["nd-row", "compact"]);
            let id = gtk4::Label::new(Some(&format!("#{}", snap.id())));
            id.set_css_classes(&[
                "nd-badge",
                "nd-badge-accent",
                "nd-tabular",
                "nd-user-content",
            ]);
            let kind = gtk4::Label::new(Some(localize_snapper_type(snap.kind(), loc)));
            kind.add_css_class("nd-badge");
            let text = sanitize_snapper_display_field(snap.description(), MAX_SNAPSHOT_DESC_CHARS);
            let desc = gtk4::Label::new(Some(&text));
            desc.set_css_classes(&["nd-row-title", "nd-user-content"]);
            desc.set_hexpand(true);
            desc.set_xalign(0.);
            desc.set_tooltip_text(Some(&text));
            configure_ellipsize(&desc, 44);
            let date = gtk4::Label::new(Some(snap.date()));
            date.set_css_classes(&["nd-metric-sm", "nd-user-content"]);
            configure_ellipsize(&date, 24);
            date.set_tooltip_text(Some(snap.date()));
            for child in [&id, &kind, &desc, &date] {
                row.append(child);
            }
            parent.append(&row);
        });
    }

    fn confirm(self: &Rc<Self>, anchor: &gtk4::Button) {
        let loc = self.loc;
        if self.runtime.read_only_mode || !anchor.is_mapped() {
            return;
        }
        let (Some(cfg), Some(entry)) = (self.selected.borrow().clone(), self.entry.upgrade())
        else {
            return;
        };
        if self.choice().as_ref() != Some(&cfg) || !cfg.can_create() {
            return;
        }
        let description = sanitize_snapshot_description(&entry.text(), loc);
        if !cfg.accepts_description(&description) {
            self.failed(SnapshotIssue::InvalidDescription);
            return;
        }
        let Some(id) = self.gate.start() else {
            return;
        };
        self.busy(true);
        let selection = caption(&format!(
            "{} · {}\n{}",
            cfg.name(),
            cfg.subvolume(),
            description
        ));
        selection.set_max_width_chars(40);
        selection.add_css_class("nd-user-content");
        let dialog=libadwaita::AlertDialog::builder()
            .heading(tr(loc,"为这个子卷创建快照？","Create a snapshot of this subvolume?"))
            .body(tr(loc,"快照会占用磁盘空间。说明将与快照一起保存，请勿包含私密信息。","The snapshot will use disk space. Its description is stored with it. Do not include private information."))
            .extra_child(&selection).build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response("create", tr(loc, "授权创建", "Authorize creation"));
        dialog.set_response_appearance("create", libadwaita::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));
        let generation = self.coord.generation();
        let weak = Rc::downgrade(self);
        let once = RefCell::new(Some((cfg, description)));
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            let Some((config, description)) = once.take() else {
                return;
            };
            if response == "create"
                && !view.runtime.read_only_mode
                && generation == view.coord.generation()
                && view.choice().as_ref() == Some(&config)
                && view.create.upgrade().is_some_and(|btn| btn.is_mapped())
            {
                view.create(id, config, description);
            } else if view.gate.finish(id) {
                view.busy(false);
            }
        });
        dialog.present(Some(anchor));
    }

    fn create(self: &Rc<Self>, id: u64, cfg: SnapperConfig, description: String) {
        let loc = self.loc;
        self.message(
            tr(
                loc,
                "正在请求授权并核对新快照…",
                "Requesting authorization and verifying the snapshot…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { create_snapper_snapshot_via_polkit(&cfg, &description).await },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                match result {
                    Ok((number, report)) => {
                        if let Some(entry) = view.entry.upgrade() {
                            entry.set_text("");
                        }
                        view.render(report);
                        let text = match loc {
                            UiLocale::ZhCn => format!("已创建并核实快照 #{number}。"),
                            UiLocale::EnUs => format!("Snapshot #{number} created and verified."),
                        };
                        view.message(&text, false);
                        view.coord.toast(&text);
                    }
                    Err(error) => view.failed(error),
                }
                view.busy(false);
            },
        );
    }
}

#[cfg(test)]
mod tests;
