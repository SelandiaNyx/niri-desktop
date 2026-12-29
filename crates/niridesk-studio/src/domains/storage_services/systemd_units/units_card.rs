//! Existing services/timers cards and the embedded application details list.
//! All three views use the same controller, confirmations and readback. Scope
//! changes invalidate pending reads immediately. Search and pagination are local.
//! Only the map handler owns a controller. It holds weak widget references.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ServicePlan;

use super::super::{LogJumpFn, timers_panel};
use super::catalog::{self, Inventory, PAGE_SIZE, Source};
use super::copy::error_text;
use super::inspector_and_badges::format_unit_count_badge;
use super::unit_rows::populate;
use crate::domains::{
    DomainCoordinator, build_section_card, clear_box_children, make_pill_button, set_pill_active,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::storage_services) fn build_systemd_units_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "systemd 服务与自启控制中心",
            "Systemd Service & Unit Control Center",
        ),
        Some(tr(
            loc,
            "按名称或用途查找服务。启停只影响当前运行，自启设置可单独撤销。",
            "Find services by name or purpose. Control activity and automatic startup separately.",
        )),
    );
    attach(
        runtime,
        coord,
        loc,
        Source::Services,
        Some(logs.clone()),
        &actions,
        &body,
    );
    card
}

pub(in crate::domains::storage_services) fn attach_timers(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    logs: &LogJumpFn,
    actions: &gtk4::Box,
    body: &gtk4::Box,
) {
    attach(
        runtime,
        coord,
        loc,
        Source::Timers,
        Some(logs.clone()),
        actions,
        body,
    );
}

/// Exact package file matches only. The backend verifies the current fragment
/// and owner on click, after confirmation and again when reading back the result.
pub(crate) fn build_package_services(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
    scope: niridesk_sys::DesktopServiceScope,
) -> gtk4::Box {
    package_panel(runtime, coord, locale, Source::Package(scope))
}

pub(super) fn package_panel(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
    source: Source,
) -> gtk4::Box {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    if !source.has_scope(true) && !source.has_scope(false) {
        return body;
    }
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    body.append(&actions);
    attach(runtime, coord, locale, source, None, &actions, &body);
    body
}

pub(super) struct View {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
    pub logs: Option<LogJumpFn>,
    pub source: Source,
    pub host: glib::WeakRef<gtk4::Box>,
    actions: glib::WeakRef<gtk4::Box>,
    list: glib::WeakRef<gtk4::Box>,
    scroll: glib::WeakRef<gtk4::ScrolledWindow>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    user_button: glib::WeakRef<gtk4::Button>,
    system_button: glib::WeakRef<gtk4::Button>,
    refresh: glib::WeakRef<gtk4::Button>,
    count: glib::WeakRef<gtk4::Label>,
    previous: glib::WeakRef<gtk4::Button>,
    next: glib::WeakRef<gtk4::Button>,
    pager: glib::WeakRef<gtk4::Box>,
    page_label: glib::WeakRef<gtk4::Label>,
    info: glib::WeakRef<gtk4::Label>,
    note: glib::WeakRef<gtk4::Label>,
    undo_button: glib::WeakRef<gtk4::Button>,
    pub undo: RefCell<Option<ServicePlan>>,
    pub inventory: RefCell<Inventory>,
    pub user: Cell<bool>,
    pub busy: Cell<bool>,
    pub epoch: Cell<u64>,
    loading: Cell<bool>,
    page: Cell<usize>,
}

fn caption() -> gtk4::Label {
    let label = gtk4::Label::new(None);
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_hexpand(true);
    label.set_visible(false);
    label
}

pub(super) fn attach(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    source: Source,
    logs: Option<LogJumpFn>,
    actions: &gtk4::Box,
    body: &gtk4::Box,
) -> Rc<View> {
    let timer = matches!(source, Source::Timers);
    let user = !timer && source.has_scope(true);
    let count = gtk4::Label::new(None);
    count.add_css_class("nd-badge");
    count.add_css_class("nd-tabular");
    let user_button = make_pill_button(tr(loc, "用户会话", "User"), user);
    let system_button = make_pill_button(tr(loc, "系统级", "System"), !user);
    user_button.set_visible(source.has_scope(true));
    system_button.set_visible(source.has_scope(false));
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&count);
    actions.append(&user_button);
    actions.append(&system_button);
    actions.append(&refresh);

    let hint = if timer {
        tr(
            loc,
            "搜索定时器或关联服务",
            "Search timers or activated services",
        )
    } else {
        tr(
            loc,
            "搜索服务名称、用途或完整实例名",
            "Search by name, description or full instance name",
        )
    };
    let search = gtk4::SearchEntry::builder()
        .placeholder_text(hint)
        .hexpand(true)
        .search_delay(150)
        .build();
    search.update_property(&[gtk4::accessible::Property::Label(hint)]);
    body.append(&search);
    let info = caption();
    body.append(&info);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(if source.package().is_some() { 118 } else { 220 })
        .max_content_height(320)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-code-scroll");
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);
    scroll.set_child(Some(&list));
    body.append(&scroll);

    let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    pager.set_halign(gtk4::Align::Center);
    let previous = make_pill_button(tr(loc, "上一页", "Previous"), false);
    let page_label = gtk4::Label::new(None);
    page_label.add_css_class("nd-tabular");
    let next = make_pill_button(tr(loc, "下一页", "Next"), false);
    pager.append(&previous);
    pager.append(&page_label);
    pager.append(&next);
    pager.set_visible(false);
    body.append(&pager);

    let feedback = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let note = caption();
    note.add_css_class("nd-user-content");
    let undo_button = make_pill_button(tr(loc, "撤销更改", "Undo"), false);
    undo_button.set_visible(false);
    feedback.append(&note);
    feedback.append(&undo_button);
    body.append(&feedback);

    let view = Rc::new(View {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        logs,
        source,
        host: body.downgrade(),
        actions: actions.downgrade(),
        list: list.downgrade(),
        search: search.downgrade(),
        scroll: scroll.downgrade(),
        count: count.downgrade(),
        user_button: user_button.downgrade(),
        system_button: system_button.downgrade(),
        refresh: refresh.downgrade(),
        pager: pager.downgrade(),
        previous: previous.downgrade(),
        next: next.downgrade(),
        page_label: page_label.downgrade(),
        info: info.downgrade(),
        note: note.downgrade(),
        undo_button: undo_button.downgrade(),
        undo: RefCell::default(),
        inventory: RefCell::default(),
        user: Cell::new(user),
        busy: Cell::new(false),
        loading: Cell::new(false),
        epoch: Cell::new(0),
        page: Cell::new(0),
    });
    for (button, scope) in [(&user_button, true), (&system_button, false)] {
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade()
                && !view.busy.get()
                && view.user.get() != scope
            {
                view.user.set(scope);
                view.page.set(0);
                view.undo.borrow_mut().take();
                view.message("");
                view.reload();
            }
        });
    }
    let weak = Rc::downgrade(&view);
    refresh.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.reload();
        }
    });
    let weak = Rc::downgrade(&view);
    undo_button.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.undo_last();
        }
    });
    for (button, forward) in [(&previous, false), (&next, true)] {
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                let page = view.page.get();
                view.page.set(if forward {
                    page.saturating_add(1)
                } else {
                    page.saturating_sub(1)
                });
                view.render();
            }
        });
    }
    let weak = Rc::downgrade(&view);
    search.connect_search_changed(move |_| {
        if let Some(view) = weak.upgrade() {
            view.page.set(0);
            view.render();
        }
    });
    // A freshly mapped panel is the only initial load path. A newly opened app
    // detail therefore cannot show data hydrated for another scope or application.
    let mapped = view.clone();
    body.connect_map(move |_| {
        // The renderer card asks only for a filtered review. It never
        // selects an action or bypasses the usual unit identity checks.
        let review = matches!(mapped.source, Source::Services)
            && mapped.runtime.appearance.take_service_review(&mapped.coord);
        if review && !mapped.busy.get() {
            if !mapped.user.replace(true) {
                mapped.undo.borrow_mut().take();
            }
            mapped.page.set(0);
            if let Some(search) = mapped.search.upgrade() {
                search.set_text("niridesk-shell.service");
            }
        }
        if review || !mapped.loading.get() {
            mapped.reload();
        }
    });
    view
}

fn show_text(weak: &glib::WeakRef<gtk4::Label>, text: &str) {
    if let Some(label) = weak.upgrade() {
        label.set_text(text);
        label.set_visible(!text.is_empty());
    }
}

impl View {
    pub fn message(&self, text: &str) {
        show_text(&self.note, text);
    }

    pub fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        for weak in [&self.actions, &self.list, &self.pager] {
            if let Some(widget) = weak.upgrade() {
                widget.set_sensitive(!busy);
            }
        }
        if let Some(search) = self.search.upgrade() {
            search.set_sensitive(!busy);
        }
        if let Some(button) = self.undo_button.upgrade() {
            button.set_sensitive(!busy);
        }
    }

    fn show_undo(&self) {
        let Some(button) = self.undo_button.upgrade() else {
            return;
        };
        let undo = self.undo.borrow();
        let inventory = self.inventory.borrow();
        let unit = undo
            .as_ref()
            .map(ServicePlan::unit)
            .or(inventory.last_change.as_deref());
        button.set_visible(!self.runtime.read_only_mode && unit.is_some());
        button.set_tooltip_text(unit);
        button.set_label(if undo.is_some() {
            tr(self.loc, "撤销更改", "Undo")
        } else {
            tr(self.loc, "撤销上次自启更改", "Undo startup change")
        });
    }

    pub fn reload(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let user = self.user.get();
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.loading.set(true);
        *self.inventory.borrow_mut() = Inventory::default();
        if let Some(btn) = self.user_button.upgrade() {
            set_pill_active(&btn, user);
        }
        if let Some(btn) = self.system_button.upgrade() {
            set_pill_active(&btn, !user);
        }
        if let Some(btn) = self.refresh.upgrade() {
            btn.set_sensitive(false);
        }
        if let Some(label) = self.count.upgrade() {
            label.set_text("…");
        }
        if let Some(list) = self.list.upgrade() {
            clear_box_children(&list);
        }
        if let Some(pager) = self.pager.upgrade() {
            pager.set_visible(false);
        }
        if let Some(btn) = self.undo_button.upgrade() {
            btn.set_visible(false);
        }
        show_text(
            &self.info,
            tr(self.loc, "正在读取服务状态…", "Loading service states…"),
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            catalog::load(self.source.clone(), user, self.loc),
            move |result| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.epoch.get() == epoch && v.user.get() == user)
                else {
                    return;
                };
                view.loading.set(false);
                if let Some(btn) = view.refresh.upgrade() {
                    btn.set_sensitive(true);
                }
                match result {
                    Ok(data) => {
                        show_text(&view.info, data.warning.unwrap_or_default());
                        *view.inventory.borrow_mut() = data;
                        view.render();
                    }
                    Err(error) => {
                        if let Some(count) = view.count.upgrade() {
                            count.set_text("—");
                        }
                        show_text(&view.info, &error_text(&error, view.loc));
                    }
                }
                view.show_undo();
            },
        );
    }

    pub(super) fn render(self: &Rc<Self>) {
        if self.loading.get() {
            return;
        }
        let Some(list) = self.list.upgrade() else {
            return;
        };
        let query = self
            .search
            .upgrade()
            .map(|input| input.text())
            .unwrap_or_default();
        let inventory = self.inventory.borrow();
        let mut rows = inventory.filter(&query);
        if matches!(self.source, Source::Services) && query == "niridesk-shell.service" {
            rows.retain(|row| row.item.service.unit == query.as_str());
        }
        let candidate = inventory.instance(&query, self.loc);
        if let Some(row) = &candidate {
            rows.insert(0, row);
        }
        let (page, pages) = catalog::page_bounds(rows.len(), self.page.get());
        self.page.set(page);
        if let Some(btn) = self.previous.upgrade() {
            btn.set_sensitive(page > 0);
        }
        if let Some(btn) = self.next.upgrade() {
            btn.set_sensitive(page + 1 < pages);
        }
        if let Some(pager) = self.pager.upgrade() {
            pager.set_visible(pages > 1);
        }
        if let Some(label) = self.page_label.upgrade() {
            label.set_text(&format!("{} / {pages}", page + 1));
        }
        if let Some(count) = self.count.upgrade() {
            let text = if matches!(self.source, Source::Timers) {
                timers_panel::format_timer_count_badge(rows.len(), self.loc)
            } else {
                format_unit_count_badge(rows.len(), self.loc)
            };
            count.set_text(&text);
        }
        let start = page * PAGE_SIZE;
        populate(self, &list, &rows[start..rows.len().min(start + PAGE_SIZE)]);
        if let Some(scroll) = self.scroll.upgrade() {
            scroll.vadjustment().set_value(0.0);
        }
    }
}
